//! Monotonic `(epoch, seq)` structured event bus and per-session subscription
//! management (`specs/protocol.md` §2.7 & §3).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};

use dazzdrop_core::TimestampMs;
use dazzdrop_protocol::{EventCursor, EventEnvelope, EventKind};
use serde_json::Value;
use tokio::sync::mpsc;
use uuid::Uuid;

/// Maximum number of recent non-snapshot events retained in memory for
/// same-epoch cursor replay (`events.subscribe(epoch, last_seq)`).
const REPLAY_BUFFER_CAPACITY: usize = 256;

#[derive(Debug)]
struct SessionChannel {
    tx: mpsc::UnboundedSender<EventEnvelope>,
    rx: Option<mpsc::UnboundedReceiver<EventEnvelope>>,
    subscriptions: HashSet<String>,
}

/// Outcome of registering a subscription via [`EventBus::subscribe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionRegistration {
    pub subscription_id: String,
    pub epoch: String,
    pub baseline_seq: u64,
    pub sent_snapshot: bool,
}

/// Monotonic `(epoch, seq)` event bus multiplexing live `EventEnvelope`s to
/// subscribed attached client sessions.
#[derive(Debug)]
pub struct EventBus {
    epoch: u64,
    seq: AtomicU64,
    sessions: HashMap<String, SessionChannel>,
    subscription_owner: HashMap<String, String>,
    replay: VecDeque<EventEnvelope>,
}

impl EventBus {
    /// Creates a new [`EventBus`] bound to `epoch`, with sequences starting at `1`.
    pub fn new(epoch: u64) -> Self {
        Self {
            epoch,
            seq: AtomicU64::new(0),
            sessions: HashMap::new(),
            subscription_owner: HashMap::new(),
            replay: VecDeque::with_capacity(REPLAY_BUFFER_CAPACITY),
        }
    }

    /// Returns the active numeric runtime epoch.
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Returns the active string runtime epoch (`LocalIdentity.runtime_epoch`).
    pub fn epoch_string(&self) -> String {
        self.epoch.to_string()
    }

    /// Returns the most recently allocated sequence number (`0` if none yet).
    pub fn current_seq(&self) -> u64 {
        self.seq.load(Ordering::SeqCst)
    }

    /// Allocates and returns the next strictly monotonic `(epoch, seq)` cursor.
    pub fn next_cursor(&self) -> EventCursor {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        EventCursor::new(self.epoch, seq)
    }

    /// Registers a per-session outbound event pipe when a client attaches.
    pub fn register_session(&mut self, client_session_id: &str) {
        if self.sessions.contains_key(client_session_id) {
            return;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        self.sessions.insert(
            client_session_id.to_string(),
            SessionChannel {
                tx,
                rx: Some(rx),
                subscriptions: HashSet::new(),
            },
        );
    }

    /// Takes the outbound receiver for `client_session_id` so the local IPC
    /// server connection can forward `EventEnvelope` frames to the client.
    pub fn take_session_receiver(
        &mut self,
        client_session_id: &str,
    ) -> Option<mpsc::UnboundedReceiver<EventEnvelope>> {
        self.sessions
            .get_mut(client_session_id)
            .and_then(|slot| slot.rx.take())
    }

    /// Removes a session and all of its active subscriptions on detach/disconnect.
    pub fn remove_session(&mut self, client_session_id: &str) {
        if let Some(slot) = self.sessions.remove(client_session_id) {
            for sub_id in slot.subscriptions {
                self.subscription_owner.remove(&sub_id);
            }
        }
    }

    /// Returns the number of currently active event subscriptions across all sessions.
    pub fn active_subscription_count(&self) -> usize {
        self.subscription_owner.len()
    }

    /// Subscribes `client_session_id` to the event stream (`events.subscribe`).
    ///
    /// If `requested_epoch` is omitted or differs from the active epoch, or if
    /// `last_seq` is omitted or outside the replay window, immediately pushes a
    /// `runtime.snapshot` event (built via `build_snapshot(snapshot_seq)`) as
    /// the first event delivered to this session.
    pub fn subscribe<F>(
        &mut self,
        client_session_id: &str,
        requested_epoch: Option<&str>,
        last_seq: Option<u64>,
        now_ms: TimestampMs,
        build_snapshot: F,
    ) -> SubscriptionRegistration
    where
        F: FnOnce(u64) -> Value,
    {
        self.register_session(client_session_id);

        let subscription_id = Uuid::new_v4().to_string();
        if let Some(slot) = self.sessions.get_mut(client_session_id) {
            slot.subscriptions.insert(subscription_id.clone());
        }
        self.subscription_owner
            .insert(subscription_id.clone(), client_session_id.to_string());

        let epoch_str = self.epoch_string();
        let current_seq = self.current_seq();

        let can_replay = match (requested_epoch, last_seq) {
            (Some(req_ep), Some(prev_seq)) if req_ep == epoch_str && prev_seq <= current_seq => {
                if prev_seq == current_seq {
                    true
                } else if let Some(oldest) = self.replay.front() {
                    prev_seq + 1 >= oldest.seq
                } else {
                    false
                }
            }
            _ => false,
        };

        if can_replay {
            let prev_seq = last_seq.unwrap_or(0);
            if let Some(slot) = self.sessions.get(client_session_id) {
                for ev in self.replay.iter().filter(|ev| ev.seq > prev_seq) {
                    let _ = slot.tx.send(ev.clone());
                }
            }
            SubscriptionRegistration {
                subscription_id,
                epoch: epoch_str,
                baseline_seq: current_seq,
                sent_snapshot: false,
            }
        } else {
            let cursor = self.next_cursor();
            let snapshot_seq = cursor.seq;
            let payload = build_snapshot(snapshot_seq);
            let envelope =
                EventEnvelope::from_cursor(cursor, now_ms, EventKind::RuntimeSnapshot, payload);
            if let Some(slot) = self.sessions.get(client_session_id) {
                let _ = slot.tx.send(envelope);
            }
            SubscriptionRegistration {
                subscription_id,
                epoch: epoch_str,
                baseline_seq: snapshot_seq,
                sent_snapshot: true,
            }
        }
    }

    /// Unsubscribes `subscription_id` (`events.unsubscribe`, idempotent).
    pub fn unsubscribe(&mut self, subscription_id: &str) -> bool {
        if let Some(owner_sid) = self.subscription_owner.remove(subscription_id) {
            if let Some(slot) = self.sessions.get_mut(&owner_sid) {
                slot.subscriptions.remove(subscription_id);
            }
            true
        } else {
            false
        }
    }

    /// Allocates the next monotonic cursor, records the event in the replay
    /// window, and pushes it to every session with at least one active
    /// subscription.
    pub fn broadcast(
        &mut self,
        now_ms: TimestampMs,
        kind: EventKind,
        payload: Value,
    ) -> EventEnvelope {
        let cursor = self.next_cursor();
        let envelope = EventEnvelope::from_cursor(cursor, now_ms, kind, payload);

        if kind != EventKind::RuntimeSnapshot {
            if self.replay.len() >= REPLAY_BUFFER_CAPACITY {
                self.replay.pop_front();
            }
            self.replay.push_back(envelope.clone());
        }

        for slot in self.sessions.values() {
            if !slot.subscriptions.is_empty() {
                let _ = slot.tx.send(envelope.clone());
            }
        }

        envelope
    }
}
