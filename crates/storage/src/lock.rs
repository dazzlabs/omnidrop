//! Single-instance `runtime.lock` ownership abstraction enforcing the Crash
//! Recovery Lock Invariant (`specs/core.md` §1.1 & §2.3, `docs/architecture.md` §6.1).

use std::sync::RwLock;

use omnidrop_core::{CoreError, CoreResult, ErrorCode, RuntimeOwnerKind, TimestampMs};
use serde::{Deserialize, Serialize};

/// Metadata describing the active exclusive holder of `runtime.lock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeLockOwner {
    pub owner_kind: RuntimeOwnerKind,
    pub pid: u32,
    pub epoch: u64,
    pub acquired_at: TimestampMs,
}

/// Exclusive single-instance runtime ownership lock.
///
/// Crash Recovery Lock Invariant: only the caller that successfully acquired
/// `runtime.lock` for the active `epoch` may mutate `state.db`, touch staging
/// directories, or run `RUNTIME_INTERRUPTED` startup recovery.
pub trait RuntimeLock: Send + Sync {
    /// Attempts to acquire exclusive ownership for `owner`.
    ///
    /// Returns [`ErrorCode::RuntimeLockBusy`] if another active owner already holds the lock.
    fn acquire(&self, owner: RuntimeLockOwner) -> CoreResult<()>;

    /// Releases exclusive ownership held by `epoch`.
    ///
    /// Returns [`ErrorCode::StaleOperationRejected`] if `epoch` does not match
    /// the current lock owner.
    fn release(&self, epoch: u64) -> CoreResult<()>;

    /// Returns the active [`RuntimeLockOwner`], if the lock is currently held.
    fn current_owner(&self) -> CoreResult<Option<RuntimeLockOwner>>;

    /// Verifies that `epoch` currently holds exclusive ownership, returning
    /// [`ErrorCode::RuntimeLockBusy`] otherwise.
    fn ensure_owned_by(&self, epoch: u64) -> CoreResult<()> {
        match self.current_owner()? {
            Some(owner) if owner.epoch == epoch => Ok(()),
            _ => Err(CoreError::new(
                ErrorCode::RuntimeLockBusy,
                format!("runtime.lock is not held by epoch {epoch}"),
            )),
        }
    }
}

/// In-memory [`RuntimeLock`] implementation for deterministic unit tests.
#[derive(Debug, Default)]
pub struct MemoryRuntimeLock {
    owner: RwLock<Option<RuntimeLockOwner>>,
}

impl MemoryRuntimeLock {
    /// Creates a new unlocked [`MemoryRuntimeLock`].
    pub fn new() -> Self {
        Self::default()
    }
}

impl RuntimeLock for MemoryRuntimeLock {
    fn acquire(&self, owner: RuntimeLockOwner) -> CoreResult<()> {
        let mut guard = self
            .owner
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "runtime lock poisoned"))?;
        if let Some(existing) = guard.as_ref() {
            return Err(CoreError::new(
                ErrorCode::RuntimeLockBusy,
                format!(
                    "runtime.lock already held by {} (pid {}, epoch {})",
                    existing.owner_kind, existing.pid, existing.epoch
                ),
            ));
        }
        *guard = Some(owner);
        Ok(())
    }

    fn release(&self, epoch: u64) -> CoreResult<()> {
        let mut guard = self
            .owner
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "runtime lock poisoned"))?;
        match guard.as_ref() {
            Some(existing) if existing.epoch == epoch => {
                *guard = None;
                Ok(())
            }
            Some(existing) => Err(CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!(
                    "cannot release runtime.lock for epoch {epoch}: currently owned by epoch {}",
                    existing.epoch
                ),
            )),
            None => Ok(()),
        }
    }

    fn current_owner(&self) -> CoreResult<Option<RuntimeLockOwner>> {
        let guard = self
            .owner
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "runtime lock poisoned"))?;
        Ok(guard.clone())
    }
}
