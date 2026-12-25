//! Canonical structured event stream definitions (`specs/protocol.md` §3).

use std::fmt;

use dazzdrop_core::TimestampMs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Complete catalog of all 16 canonical runtime events (`specs/protocol.md` §3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    #[serde(rename = "runtime.snapshot")]
    RuntimeSnapshot,
    #[serde(rename = "adapter.state_changed")]
    AdapterStateChanged,
    #[serde(rename = "device.discovered")]
    DeviceDiscovered,
    #[serde(rename = "device.updated")]
    DeviceUpdated,
    #[serde(rename = "device.lost")]
    DeviceLost,
    #[serde(rename = "pairing.requested")]
    PairingRequested,
    #[serde(rename = "pairing.completed")]
    PairingCompleted,
    #[serde(rename = "pairing.failed")]
    PairingFailed,
    #[serde(rename = "trust.key_mismatch")]
    TrustKeyMismatch,
    #[serde(rename = "transfer.offer_received")]
    TransferOfferReceived,
    #[serde(rename = "transfer.state_changed")]
    TransferStateChanged,
    #[serde(rename = "transfer.progress")]
    TransferProgress,
    #[serde(rename = "transfer.completed")]
    TransferCompleted,
    #[serde(rename = "web_session.updated")]
    WebSessionUpdated,
    #[serde(rename = "runtime.warning")]
    RuntimeWarning,
    #[serde(rename = "runtime.error")]
    RuntimeError,
}

impl EventKind {
    /// Complete ordered list of all 16 canonical events.
    pub const ALL: [Self; 16] = [
        Self::RuntimeSnapshot,
        Self::AdapterStateChanged,
        Self::DeviceDiscovered,
        Self::DeviceUpdated,
        Self::DeviceLost,
        Self::PairingRequested,
        Self::PairingCompleted,
        Self::PairingFailed,
        Self::TrustKeyMismatch,
        Self::TransferOfferReceived,
        Self::TransferStateChanged,
        Self::TransferProgress,
        Self::TransferCompleted,
        Self::WebSessionUpdated,
        Self::RuntimeWarning,
        Self::RuntimeError,
    ];

    /// Returns the exact canonical `<domain>.<event>` string identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RuntimeSnapshot => "runtime.snapshot",
            Self::AdapterStateChanged => "adapter.state_changed",
            Self::DeviceDiscovered => "device.discovered",
            Self::DeviceUpdated => "device.updated",
            Self::DeviceLost => "device.lost",
            Self::PairingRequested => "pairing.requested",
            Self::PairingCompleted => "pairing.completed",
            Self::PairingFailed => "pairing.failed",
            Self::TrustKeyMismatch => "trust.key_mismatch",
            Self::TransferOfferReceived => "transfer.offer_received",
            Self::TransferStateChanged => "transfer.state_changed",
            Self::TransferProgress => "transfer.progress",
            Self::TransferCompleted => "transfer.completed",
            Self::WebSessionUpdated => "web_session.updated",
            Self::RuntimeWarning => "runtime.warning",
            Self::RuntimeError => "runtime.error",
        }
    }

    /// Returns `true` only for high-frequency progress snapshots that may be
    /// coalesced in place per `transfer_id` (`specs/protocol.md` §3.3).
    pub const fn is_coalesceable(self) -> bool {
        matches!(self, Self::TransferProgress)
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Strictly monotonic `(epoch, seq)` cursor identifying an event position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EventCursor {
    pub epoch: u64,
    pub seq: u64,
}

impl EventCursor {
    /// Creates a new [`EventCursor`].
    pub const fn new(epoch: u64, seq: u64) -> Self {
        Self { epoch, seq }
    }
}

/// Structured event envelope pushed over the local runtime event stream
/// (`specs/protocol.md` §3.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub epoch: String,
    pub seq: u64,
    pub timestamp: TimestampMs,
    pub event: EventKind,
    pub payload: Value,
}

impl EventEnvelope {
    /// Builds an [`EventEnvelope`] from a monotonic [`EventCursor`].
    pub fn from_cursor(
        cursor: EventCursor,
        timestamp: TimestampMs,
        event: EventKind,
        payload: Value,
    ) -> Self {
        Self {
            epoch: cursor.epoch.to_string(),
            seq: cursor.seq,
            timestamp,
            event,
            payload,
        }
    }
}
