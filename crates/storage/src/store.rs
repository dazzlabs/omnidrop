//! Persistent runtime state storage contract (`docs/architecture.md` §6.3).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

use async_trait::async_trait;
use omnidrop_core::{
    ChannelKind, CoreError, CoreResult, DeviceKind, ErrorCode, LocalIdentity, ProtocolKind,
    ReceiveSettings, TimestampMs, Transfer, TransferItem, TransferState, TrustLevel, TrustRecord,
    WebSession, WebSessionMode, WebSessionState,
};
use serde::{Deserialize, Serialize};

/// Canonical SQLite WAL database filename stored in the per-user private data directory.
pub const DB_FILE_NAME: &str = "db.sqlite3";

/// Summary returned by startup crash recovery (`specs/core.md` §2.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryReport {
    /// New monotonically incremented `runtime_epoch` committed atomically with recovery.
    pub new_epoch: u64,
    /// `transfer_id`s of non-terminal transfers converged to `failed` (`RUNTIME_INTERRUPTED`).
    pub interrupted_transfer_ids: Vec<String>,
    /// `session_id`s of open `web_session_audit` rows converged to `expired`.
    pub expired_web_sessions: Vec<String>,
}

/// Non-secret lifecycle audit record persisted for `WebSession`s (`docs/architecture.md` §6.3).
///
/// Live secrets (`session_secret_ref`, `qr_payload`, `pairing_code`, `access_url`)
/// remain strictly memory-only and are never stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSessionAuditRecord {
    pub session_id: String,
    pub mode: WebSessionMode,
    pub channel: ChannelKind,
    pub state: WebSessionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_guest_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_guest_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset_transfer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_transfers: Option<u32>,
    pub created_at: TimestampMs,
    pub expires_at: TimestampMs,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<TimestampMs>,
}

impl WebSessionAuditRecord {
    /// Projects a live [`WebSession`] into its non-secret audit record,
    /// stripping `session_secret_ref`, `qr_payload`, `pairing_code`, and `access_url`.
    pub fn from_session(session: &WebSession) -> Self {
        Self {
            session_id: session.session_id.clone(),
            mode: session.mode,
            channel: session.channel,
            state: session.state,
            paired_guest_id: session.paired_guest_id.clone(),
            paired_guest_label: session.paired_guest_label.clone(),
            preset_transfer_id: session.preset_transfer_id.clone(),
            max_transfers: session.max_transfers,
            created_at: session.created_at,
            expires_at: session.expires_at,
            closed_at: session.closed_at,
        }
    }
}

/// Enforces the hard security invariant that `TrustRecord` persistence is
/// strictly scoped to native `omnidrop` identities (never third-party protocols
/// and never ephemeral `web_guest` devices).
pub fn validate_trust_record_scope(
    protocol: ProtocolKind,
    device_kind: DeviceKind,
) -> CoreResult<()> {
    if protocol != ProtocolKind::Omnidrop {
        return Err(CoreError::new(
            ErrorCode::AdapterCapabilityUnsupported,
            format!("trust records are strictly scoped to omnidrop (got '{protocol}')"),
        ));
    }
    if device_kind == DeviceKind::WebGuest {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "ephemeral web_guest devices cannot be stored in TrustRecord",
        ));
    }
    Ok(())
}

/// Validates both protocol/device scope and required fields of a [`TrustRecord`]
/// (`specs/core.md` §4.2).
pub fn validate_trust_record(protocol: ProtocolKind, record: &TrustRecord) -> CoreResult<()> {
    validate_trust_record_scope(protocol, record.device_kind)?;
    if record.device_id.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "TrustRecord.device_id must not be empty",
        ));
    }
    if record.display_name_snapshot.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "TrustRecord.display_name_snapshot must not be empty",
        ));
    }
    if record.trust_level == TrustLevel::Trusted
        && record
            .pinned_public_key
            .as_deref()
            .is_none_or(|key| key.trim().is_empty())
    {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "TrustRecord with trust_level=trusted requires a non-empty pinned_public_key",
        ));
    }
    Ok(())
}

/// Persistent storage abstraction owned exclusively by the `runtime.lock` holder.
#[async_trait]
pub trait StateStore: Send + Sync {
    /// Loads the singleton [`LocalIdentity`], if initialized.
    async fn load_identity(&self) -> CoreResult<Option<LocalIdentity>>;

    /// Persists the singleton [`LocalIdentity`].
    async fn save_identity(&self, identity: &LocalIdentity) -> CoreResult<()>;

    /// Loads the singleton [`ReceiveSettings`], if initialized.
    async fn load_settings(&self) -> CoreResult<Option<ReceiveSettings>>;

    /// Persists the singleton [`ReceiveSettings`] (including `protocol_configs`).
    async fn save_settings(&self, settings: &ReceiveSettings) -> CoreResult<()>;

    /// Lists persisted `omnidrop` [`TrustRecord`] entries, optionally filtered by [`TrustLevel`].
    async fn list_trust_records(&self, filter: Option<TrustLevel>) -> CoreResult<Vec<TrustRecord>>;

    /// Looks up a persisted `omnidrop` [`TrustRecord`] by `device_id`.
    async fn get_trust_record(&self, device_id: &str) -> CoreResult<Option<TrustRecord>>;

    /// Inserts or updates a [`TrustRecord`]. Rejects any non-`omnidrop` protocol,
    /// `DeviceKind::WebGuest`, or invalid record.
    async fn upsert_trust_record(
        &self,
        protocol: ProtocolKind,
        record: &TrustRecord,
    ) -> CoreResult<()>;

    /// Removes a persisted `omnidrop` [`TrustRecord`], returning `true` if it existed.
    async fn remove_trust_record(&self, device_id: &str) -> CoreResult<bool>;

    /// Inserts or updates a [`Transfer`] record (never persisting volatile `verification_code`).
    async fn save_transfer(&self, transfer: &Transfer) -> CoreResult<()>;

    /// Fetches a persisted [`Transfer`] by `transfer_id`.
    async fn get_transfer(&self, transfer_id: &str) -> CoreResult<Option<Transfer>>;

    /// Lists persisted [`Transfer`] records ordered newest-first, optionally capped to `limit`.
    async fn list_transfers(&self, limit: Option<usize>) -> CoreResult<Vec<Transfer>>;

    /// Replaces the complete [`TransferItem`] set belonging to `transfer_id`.
    async fn save_transfer_items(
        &self,
        transfer_id: &str,
        items: &[TransferItem],
    ) -> CoreResult<()>;

    /// Inserts or updates a single [`TransferItem`].
    async fn upsert_transfer_item(&self, item: &TransferItem) -> CoreResult<()>;

    /// Lists all persisted [`TransferItem`] rows belonging to `transfer_id`.
    async fn list_transfer_items(&self, transfer_id: &str) -> CoreResult<Vec<TransferItem>>;

    /// Deletes a terminal [`Transfer`] history entry; rejects non-terminal transfers.
    async fn delete_transfer_history(&self, transfer_id: &str) -> CoreResult<bool>;

    /// Deletes all terminal [`Transfer`] history entries (leaving non-terminal transfers intact),
    /// returning the count of removed transfers.
    async fn clear_transfer_history(&self) -> CoreResult<usize>;

    /// Prunes oldest terminal [`Transfer`] entries beyond `keep_limit`, never removing
    /// non-terminal transfers or files on disk.
    async fn prune_transfer_history(&self, keep_limit: usize) -> CoreResult<usize>;

    /// Inserts or updates a non-secret [`WebSessionAuditRecord`].
    async fn save_web_session_audit(&self, record: &WebSessionAuditRecord) -> CoreResult<()>;

    /// Fetches a persisted [`WebSessionAuditRecord`] by `session_id`.
    async fn get_web_session_audit(
        &self,
        session_id: &str,
    ) -> CoreResult<Option<WebSessionAuditRecord>>;

    /// Lists persisted [`WebSessionAuditRecord`] rows, optionally filtered by state.
    async fn list_web_session_audits(
        &self,
        state_filter: Option<WebSessionState>,
    ) -> CoreResult<Vec<WebSessionAuditRecord>>;

    /// Atomically runs startup crash recovery: transitions non-terminal transfers to
    /// `failed` (`RUNTIME_INTERRUPTED`), marks open web session audits `expired`,
    /// and increments `runtime_epoch`.
    async fn recover_interrupted(&self, now_ms: TimestampMs) -> CoreResult<RecoveryReport>;

    /// Atomically increments and returns the next strictly monotonic `runtime_epoch`.
    async fn next_runtime_epoch(&self) -> CoreResult<u64>;
}

/// In-memory [`StateStore`] implementation for tests and ephemeral execution.
#[derive(Debug, Default)]
pub struct MemoryStateStore {
    identity: RwLock<Option<LocalIdentity>>,
    settings: RwLock<Option<ReceiveSettings>>,
    trust_records: RwLock<HashMap<String, TrustRecord>>,
    transfers: RwLock<HashMap<String, Transfer>>,
    transfer_items: RwLock<HashMap<String, Vec<TransferItem>>>,
    web_sessions: RwLock<HashMap<String, WebSessionAuditRecord>>,
    runtime_epoch: AtomicU64,
}

impl MemoryStateStore {
    /// Creates an empty in-memory state store with initial epoch counter `0`.
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl StateStore for MemoryStateStore {
    async fn load_identity(&self) -> CoreResult<Option<LocalIdentity>> {
        let guard = self
            .identity
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "identity lock poisoned"))?;
        Ok(guard.clone())
    }

    async fn save_identity(&self, identity: &LocalIdentity) -> CoreResult<()> {
        if identity.device_kind == DeviceKind::WebGuest {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "LocalIdentity.device_kind must be desktop or mobile",
            ));
        }
        let mut guard = self
            .identity
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "identity lock poisoned"))?;
        *guard = Some(identity.clone());
        Ok(())
    }

    async fn load_settings(&self) -> CoreResult<Option<ReceiveSettings>> {
        let guard = self
            .settings
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "settings lock poisoned"))?;
        Ok(guard.clone())
    }

    async fn save_settings(&self, settings: &ReceiveSettings) -> CoreResult<()> {
        let mut guard = self
            .settings
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "settings lock poisoned"))?;
        *guard = Some(settings.clone());
        Ok(())
    }

    async fn list_trust_records(&self, filter: Option<TrustLevel>) -> CoreResult<Vec<TrustRecord>> {
        let guard = self
            .trust_records
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "trust lock poisoned"))?;
        let mut items: Vec<TrustRecord> = guard
            .values()
            .filter(|rec| filter.is_none_or(|lvl| rec.trust_level == lvl))
            .cloned()
            .collect();
        items.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        Ok(items)
    }

    async fn get_trust_record(&self, device_id: &str) -> CoreResult<Option<TrustRecord>> {
        let guard = self
            .trust_records
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "trust lock poisoned"))?;
        Ok(guard.get(device_id).cloned())
    }

    async fn upsert_trust_record(
        &self,
        protocol: ProtocolKind,
        record: &TrustRecord,
    ) -> CoreResult<()> {
        validate_trust_record(protocol, record)?;
        let mut guard = self
            .trust_records
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "trust lock poisoned"))?;
        guard.insert(record.device_id.clone(), record.clone());
        Ok(())
    }

    async fn remove_trust_record(&self, device_id: &str) -> CoreResult<bool> {
        let mut guard = self
            .trust_records
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "trust lock poisoned"))?;
        Ok(guard.remove(device_id).is_some())
    }

    async fn save_transfer(&self, transfer: &Transfer) -> CoreResult<()> {
        let mut sanitized = transfer.clone();
        // Volatile verification_code must never be persisted (`docs/architecture.md` §6.3).
        sanitized.verification_code = None;
        let mut guard = self
            .transfers
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        guard.insert(sanitized.transfer_id.clone(), sanitized);
        Ok(())
    }

    async fn get_transfer(&self, transfer_id: &str) -> CoreResult<Option<Transfer>> {
        let guard = self
            .transfers
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        Ok(guard.get(transfer_id).cloned())
    }

    async fn list_transfers(&self, limit: Option<usize>) -> CoreResult<Vec<Transfer>> {
        let guard = self
            .transfers
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        let mut items: Vec<Transfer> = guard.values().cloned().collect();
        items.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.transfer_id.cmp(&b.transfer_id))
        });
        if let Some(max) = limit {
            items.truncate(max);
        }
        Ok(items)
    }

    async fn save_transfer_items(
        &self,
        transfer_id: &str,
        items: &[TransferItem],
    ) -> CoreResult<()> {
        for item in items {
            if item.transfer_id != transfer_id {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "TransferItem '{}' transfer_id '{}' does not match '{}'",
                        item.item_id, item.transfer_id, transfer_id
                    ),
                ));
            }
        }
        let transfers = self
            .transfers
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        if !transfers.contains_key(transfer_id) {
            return Err(CoreError::new(
                ErrorCode::TransferNotFound,
                format!("transfer '{transfer_id}' not found"),
            ));
        }
        drop(transfers);

        let mut guard = self.transfer_items.write().map_err(|_| {
            CoreError::new(ErrorCode::InternalError, "transfer_items lock poisoned")
        })?;
        guard.insert(transfer_id.to_string(), items.to_vec());
        Ok(())
    }

    async fn upsert_transfer_item(&self, item: &TransferItem) -> CoreResult<()> {
        let transfers = self
            .transfers
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        if !transfers.contains_key(&item.transfer_id) {
            return Err(CoreError::new(
                ErrorCode::TransferNotFound,
                format!("transfer '{}' not found", item.transfer_id),
            ));
        }
        drop(transfers);

        let mut guard = self.transfer_items.write().map_err(|_| {
            CoreError::new(ErrorCode::InternalError, "transfer_items lock poisoned")
        })?;
        let list = guard.entry(item.transfer_id.clone()).or_default();
        if let Some(existing) = list.iter_mut().find(|it| it.item_id == item.item_id) {
            *existing = item.clone();
        } else {
            list.push(item.clone());
        }
        Ok(())
    }

    async fn list_transfer_items(&self, transfer_id: &str) -> CoreResult<Vec<TransferItem>> {
        let guard = self.transfer_items.read().map_err(|_| {
            CoreError::new(ErrorCode::InternalError, "transfer_items lock poisoned")
        })?;
        Ok(guard.get(transfer_id).cloned().unwrap_or_default())
    }

    async fn delete_transfer_history(&self, transfer_id: &str) -> CoreResult<bool> {
        let mut guard = self
            .transfers
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        if let Some(existing) = guard.get(transfer_id) {
            if !existing.state.is_terminal() {
                return Err(CoreError::new(
                    ErrorCode::InvalidStateTransition,
                    format!(
                        "cannot delete non-terminal transfer '{}' in state {}",
                        transfer_id, existing.state
                    ),
                ));
            }
            guard.remove(transfer_id);
            drop(guard);
            if let Ok(mut items) = self.transfer_items.write() {
                items.remove(transfer_id);
            }
            return Ok(true);
        }
        Ok(false)
    }

    async fn clear_transfer_history(&self) -> CoreResult<usize> {
        let mut guard = self
            .transfers
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        let to_remove: Vec<String> = guard
            .iter()
            .filter(|(_, tr)| tr.state.is_terminal())
            .map(|(id, _)| id.clone())
            .collect();
        for id in &to_remove {
            guard.remove(id);
        }
        drop(guard);
        if let Ok(mut items) = self.transfer_items.write() {
            for id in &to_remove {
                items.remove(id);
            }
        }
        Ok(to_remove.len())
    }

    async fn prune_transfer_history(&self, keep_limit: usize) -> CoreResult<usize> {
        let mut guard = self
            .transfers
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        let mut terminal: Vec<(String, TimestampMs, TimestampMs)> = guard
            .values()
            .filter(|tr| tr.state.is_terminal())
            .map(|tr| {
                (
                    tr.transfer_id.clone(),
                    tr.finished_at.unwrap_or(tr.created_at),
                    tr.created_at,
                )
            })
            .collect();
        terminal.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
        });

        let to_remove: Vec<String> = terminal
            .into_iter()
            .skip(keep_limit)
            .map(|(id, _, _)| id)
            .collect();
        for id in &to_remove {
            guard.remove(id);
        }
        drop(guard);
        if let Ok(mut items) = self.transfer_items.write() {
            for id in &to_remove {
                items.remove(id);
            }
        }
        Ok(to_remove.len())
    }

    async fn save_web_session_audit(&self, record: &WebSessionAuditRecord) -> CoreResult<()> {
        let mut guard = self
            .web_sessions
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "web_sessions lock poisoned"))?;
        guard.insert(record.session_id.clone(), record.clone());
        Ok(())
    }

    async fn get_web_session_audit(
        &self,
        session_id: &str,
    ) -> CoreResult<Option<WebSessionAuditRecord>> {
        let guard = self
            .web_sessions
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "web_sessions lock poisoned"))?;
        Ok(guard.get(session_id).cloned())
    }

    async fn list_web_session_audits(
        &self,
        state_filter: Option<WebSessionState>,
    ) -> CoreResult<Vec<WebSessionAuditRecord>> {
        let guard = self
            .web_sessions
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "web_sessions lock poisoned"))?;
        let mut list: Vec<WebSessionAuditRecord> = guard
            .values()
            .filter(|rec| state_filter.is_none_or(|st| rec.state == st))
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        Ok(list)
    }

    async fn recover_interrupted(&self, now_ms: TimestampMs) -> CoreResult<RecoveryReport> {
        let mut transfers = self
            .transfers
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "transfers lock poisoned"))?;
        let mut interrupted: Vec<(TimestampMs, String)> = Vec::new();
        for transfer in transfers.values_mut() {
            if !transfer.state.is_terminal() {
                transfer.state = TransferState::Failed;
                transfer.error_code = Some(ErrorCode::RuntimeInterrupted);
                if transfer.error_message.is_none() {
                    transfer.error_message =
                        Some("runtime interrupted before transfer completed".to_string());
                }
                transfer.finished_at = Some(now_ms);
                transfer.verification_code = None;
                interrupted.push((transfer.created_at, transfer.transfer_id.clone()));
            }
        }
        interrupted.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let interrupted_transfer_ids: Vec<String> =
            interrupted.into_iter().map(|(_, id)| id).collect();
        drop(transfers);

        let mut sessions = self
            .web_sessions
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "web_sessions lock poisoned"))?;
        let mut expired: Vec<(TimestampMs, String)> = Vec::new();
        for session in sessions.values_mut() {
            if matches!(
                session.state,
                WebSessionState::Active | WebSessionState::Paired
            ) {
                session.state = WebSessionState::Expired;
                session.closed_at = Some(now_ms);
                expired.push((session.created_at, session.session_id.clone()));
            }
        }
        expired.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let expired_web_sessions: Vec<String> = expired.into_iter().map(|(_, id)| id).collect();
        drop(sessions);

        let new_epoch = self.runtime_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(RecoveryReport {
            new_epoch,
            interrupted_transfer_ids,
            expired_web_sessions,
        })
    }

    async fn next_runtime_epoch(&self) -> CoreResult<u64> {
        Ok(self.runtime_epoch.fetch_add(1, Ordering::SeqCst) + 1)
    }
}
