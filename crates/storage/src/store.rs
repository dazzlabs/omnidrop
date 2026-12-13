//! Persistent runtime state storage contract (`docs/architecture.md` §6.3).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

use async_trait::async_trait;
use omnidrop_core::{
    CoreError, CoreResult, DeviceKind, ErrorCode, LocalIdentity, ProtocolKind, ReceiveSettings,
    Transfer, TrustLevel, TrustRecord,
};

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

/// Persistent storage abstraction owned exclusively by the `runtime.lock` holder.
#[async_trait]
pub trait StateStore: Send + Sync {
    /// Loads the singleton [`LocalIdentity`], if initialized.
    async fn load_identity(&self) -> CoreResult<Option<LocalIdentity>>;

    /// Persists the singleton [`LocalIdentity`].
    async fn save_identity(&self, identity: &LocalIdentity) -> CoreResult<()>;

    /// Loads the singleton [`ReceiveSettings`], if initialized.
    async fn load_settings(&self) -> CoreResult<Option<ReceiveSettings>>;

    /// Persists the singleton [`ReceiveSettings`].
    async fn save_settings(&self, settings: &ReceiveSettings) -> CoreResult<()>;

    /// Lists persisted `omnidrop` [`TrustRecord`] entries, optionally filtered by [`TrustLevel`].
    async fn list_trust_records(&self, filter: Option<TrustLevel>) -> CoreResult<Vec<TrustRecord>>;

    /// Looks up a persisted `omnidrop` [`TrustRecord`] by `device_id`.
    async fn get_trust_record(&self, device_id: &str) -> CoreResult<Option<TrustRecord>>;

    /// Inserts or updates a [`TrustRecord`]. Rejects any non-`omnidrop` protocol
    /// or `DeviceKind::WebGuest`.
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

    /// Deletes a terminal [`Transfer`] history entry; rejects non-terminal transfers.
    async fn delete_transfer_history(&self, transfer_id: &str) -> CoreResult<bool>;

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
        validate_trust_record_scope(protocol, record.device_kind)?;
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
            return Ok(true);
        }
        Ok(false)
    }

    async fn next_runtime_epoch(&self) -> CoreResult<u64> {
        Ok(self.runtime_epoch.fetch_add(1, Ordering::SeqCst) + 1)
    }
}
