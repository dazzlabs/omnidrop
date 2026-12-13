//! Single-instance `runtime.lock` ownership abstraction enforcing the Crash
//! Recovery Lock Invariant (`specs/core.md` §1.1 & §2.3, `docs/architecture.md` §6.1).

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::thread;
use std::time::Duration;

use fs2::FileExt;
use omnidrop_core::{CoreError, CoreResult, ErrorCode, RuntimeOwnerKind, TimestampMs};
use serde::{Deserialize, Serialize};

use crate::paths::{ensure_private_dir_at, set_file_permissions_0600};

/// Metadata describing the active exclusive holder of `runtime.lock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeLockOwner {
    pub owner_kind: RuntimeOwnerKind,
    pub pid: u32,
    pub epoch: u64,
    pub acquired_at: TimestampMs,
}

/// Persisted metadata describing the active exclusive OS file-lock owner
/// stored in `runtime.lock` (or its companion metadata file on Windows).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockMetadata {
    pub owner_kind: RuntimeOwnerKind,
    pub pid: u32,
    pub epoch: u64,
    pub started_at: TimestampMs,
    pub ipc_endpoint: String,
}

impl LockMetadata {
    /// Converts this lock metadata into a [`RuntimeLockOwner`] summary.
    pub fn to_owner(&self) -> RuntimeLockOwner {
        RuntimeLockOwner {
            owner_kind: self.owner_kind,
            pid: self.pid,
            epoch: self.epoch,
            acquired_at: self.started_at,
        }
    }
}

/// Exclusive single-instance runtime ownership lock.
///
/// Crash Recovery Lock Invariant: only the caller that successfully acquired
/// `runtime.lock` for the active `epoch` may mutate `db.sqlite3`, touch staging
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

/// RAII handle holding an exclusive OS advisory file lock on `runtime.lock`.
///
/// Dropping the guard clears lock metadata and releases the OS advisory lock
/// without unlinking `runtime.lock` (preventing Unix inode replacement races).
#[derive(Debug)]
pub struct FileRuntimeLockGuard {
    file: Option<File>,
    lock_path: PathBuf,
    metadata: LockMetadata,
}

/// Alias for [`FileRuntimeLockGuard`].
pub type LockHandle = FileRuntimeLockGuard;

impl FileRuntimeLockGuard {
    /// Returns the active [`LockMetadata`] written under this lock.
    pub fn metadata(&self) -> &LockMetadata {
        &self.metadata
    }

    /// Returns the filesystem path of the held `runtime.lock` file.
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Updates the persisted [`LockMetadata`] while continuing to hold the
    /// exclusive OS lock (for example after finalizing `epoch` or `ipc_endpoint`).
    pub fn update_metadata(&mut self, metadata: LockMetadata) -> CoreResult<()> {
        let file = self.file.as_mut().ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidStateTransition,
                "runtime.lock handle has already been released",
            )
        })?;
        write_lock_metadata(file, &self.lock_path, &metadata)?;
        self.metadata = metadata;
        Ok(())
    }

    /// Explicitly clears lock metadata and releases the exclusive OS lock.
    pub fn release(mut self) -> CoreResult<()> {
        self.release_inner()
    }

    fn release_inner(&mut self) -> CoreResult<()> {
        if let Some(mut file) = self.file.take() {
            clear_lock_metadata(&mut file, &self.lock_path);
            FileExt::unlock(&file).map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed to unlock '{}': {err}", self.lock_path.display()),
                )
            })?;
        }
        Ok(())
    }
}

impl Drop for FileRuntimeLockGuard {
    fn drop(&mut self) {
        let _ = self.release_inner();
    }
}

/// OS advisory file lock backed by `fs2::FileExt::try_lock_exclusive` on
/// `runtime.lock` (`0600` on Unix).
#[derive(Debug)]
pub struct FileRuntimeLock {
    lock_path: PathBuf,
    held_guard: Mutex<Option<FileRuntimeLockGuard>>,
}

impl FileRuntimeLock {
    /// Creates a [`FileRuntimeLock`] targeting `lock_path` (typically `<data_dir>/runtime.lock`).
    pub fn new(lock_path: impl Into<PathBuf>) -> Self {
        Self {
            lock_path: lock_path.into(),
            held_guard: Mutex::new(None),
        }
    }

    /// Returns the path of the underlying `runtime.lock` file.
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Attempts to acquire the exclusive OS advisory lock and write `metadata`,
    /// returning a RAII [`FileRuntimeLockGuard`] ([`LockHandle`]).
    ///
    /// Returns [`ErrorCode::RuntimeLockBusy`] immediately if another live owner
    /// currently holds the lock.
    pub fn try_acquire(&self, metadata: LockMetadata) -> CoreResult<FileRuntimeLockGuard> {
        acquire_file_lock(&self.lock_path, metadata)
    }

    /// Non-destructively inspects whether `runtime.lock` is currently held by
    /// a live owner and returns its [`LockMetadata`], without stealing the lock.
    pub fn inspect(&self) -> CoreResult<Option<LockMetadata>> {
        inspect_lock(&self.lock_path)
    }
}

impl RuntimeLock for FileRuntimeLock {
    fn acquire(&self, owner: RuntimeLockOwner) -> CoreResult<()> {
        let mut slot = self
            .held_guard
            .lock()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "runtime lock poisoned"))?;
        if let Some(existing) = slot.as_ref() {
            return Err(CoreError::new(
                ErrorCode::RuntimeLockBusy,
                format!(
                    "runtime.lock already held by {} (pid {}, epoch {})",
                    existing.metadata.owner_kind, existing.metadata.pid, existing.metadata.epoch
                ),
            ));
        }

        let metadata = LockMetadata {
            owner_kind: owner.owner_kind,
            pid: owner.pid,
            epoch: owner.epoch,
            started_at: owner.acquired_at,
            ipc_endpoint: String::new(),
        };
        let guard = acquire_file_lock(&self.lock_path, metadata)?;
        *slot = Some(guard);
        Ok(())
    }

    fn release(&self, epoch: u64) -> CoreResult<()> {
        let mut slot = self
            .held_guard
            .lock()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "runtime lock poisoned"))?;
        match slot.as_ref() {
            Some(existing) if existing.metadata.epoch == epoch => {
                if let Some(guard) = slot.take() {
                    guard.release()?;
                }
                Ok(())
            }
            Some(existing) => Err(CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!(
                    "cannot release runtime.lock for epoch {epoch}: currently owned by epoch {}",
                    existing.metadata.epoch
                ),
            )),
            None => Ok(()),
        }
    }

    fn current_owner(&self) -> CoreResult<Option<RuntimeLockOwner>> {
        let slot = self
            .held_guard
            .lock()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "runtime lock poisoned"))?;
        if let Some(guard) = slot.as_ref() {
            return Ok(Some(guard.metadata.to_owner()));
        }
        drop(slot);
        Ok(inspect_lock(&self.lock_path)?.map(|meta| meta.to_owner()))
    }
}

/// Non-destructively inspects `lock_path` to determine whether a live process
/// holds the exclusive OS advisory lock and returns its [`LockMetadata`].
///
/// Returns `Ok(None)` if the lock file does not exist or is not currently locked
/// (including stale metadata left behind after a crash).
pub fn inspect_lock(lock_path: impl AsRef<Path>) -> CoreResult<Option<LockMetadata>> {
    let lock_path = lock_path.as_ref();
    let mut file = match OpenOptions::new().read(true).open(lock_path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to open runtime lock '{}' for inspection: {err}",
                    lock_path.display()
                ),
            ));
        }
    };

    match FileExt::try_lock_shared(&file) {
        Ok(()) => {
            // Shared lock succeeded => no live exclusive lock owner.
            let _ = FileExt::unlock(&file);
            Ok(None)
        }
        Err(err) if is_lock_contended(&err) => {
            // Exclusive lock is actively held; read metadata without touching the lock.
            read_lock_metadata_while_locked(&mut file, lock_path)
        }
        Err(err) => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!(
                "failed to probe runtime lock '{}': {err}",
                lock_path.display()
            ),
        )),
    }
}

fn acquire_file_lock(lock_path: &Path, metadata: LockMetadata) -> CoreResult<FileRuntimeLockGuard> {
    if let Some(parent) = lock_path.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_private_dir_at(parent)?;
        }
    }

    let mut open_opts = OpenOptions::new();
    open_opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }

    let mut file = open_opts.open(lock_path).map_err(|err| {
        CoreError::new(
            ErrorCode::StoragePathNotWritable,
            format!(
                "failed to open runtime lock '{}': {err}",
                lock_path.display()
            ),
        )
    })?;
    set_file_permissions_0600(lock_path)?;

    match FileExt::try_lock_exclusive(&file) {
        Ok(()) => {}
        Err(err) if is_lock_contended(&err) => {
            let detail = inspect_lock(lock_path)
                .ok()
                .flatten()
                .map(|existing| {
                    format!(
                        "runtime.lock already held by {} (pid {}, epoch {})",
                        existing.owner_kind, existing.pid, existing.epoch
                    )
                })
                .unwrap_or_else(|| {
                    format!(
                        "runtime.lock '{}' is already held by another process",
                        lock_path.display()
                    )
                });
            return Err(CoreError::new(ErrorCode::RuntimeLockBusy, detail));
        }
        Err(err) => {
            return Err(CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to acquire exclusive lock on '{}': {err}",
                    lock_path.display()
                ),
            ));
        }
    }

    if let Err(err) = write_lock_metadata(&mut file, lock_path, &metadata) {
        let _ = FileExt::unlock(&file);
        return Err(err);
    }

    Ok(FileRuntimeLockGuard {
        file: Some(file),
        lock_path: lock_path.to_path_buf(),
        metadata,
    })
}

fn is_lock_contended(err: &std::io::Error) -> bool {
    if err.kind() == ErrorKind::WouldBlock {
        return true;
    }
    let contended = fs2::lock_contended_error();
    err.kind() == contended.kind()
        || (err.raw_os_error().is_some() && err.raw_os_error() == contended.raw_os_error())
}

#[cfg(windows)]
fn companion_meta_path(lock_path: &Path) -> PathBuf {
    let mut os = lock_path.as_os_str().to_os_string();
    os.push(".meta");
    PathBuf::from(os)
}

fn write_lock_metadata(
    file: &mut File,
    lock_path: &Path,
    metadata: &LockMetadata,
) -> CoreResult<()> {
    let bytes = serde_json::to_vec(metadata).map_err(|err| {
        CoreError::new(
            ErrorCode::InternalError,
            format!("failed to serialize lock metadata: {err}"),
        )
    })?;

    #[cfg(windows)]
    {
        let _ = file;
        crate::paths::write_private_file(companion_meta_path(lock_path), &bytes)?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        file.set_len(0).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to truncate runtime lock '{}': {err}",
                    lock_path.display()
                ),
            )
        })?;
        file.seek(SeekFrom::Start(0)).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to seek runtime lock '{}': {err}",
                    lock_path.display()
                ),
            )
        })?;
        file.write_all(&bytes).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to write metadata to runtime lock '{}': {err}",
                    lock_path.display()
                ),
            )
        })?;
        file.sync_all().map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to sync runtime lock '{}': {err}",
                    lock_path.display()
                ),
            )
        })?;
        Ok(())
    }
}

fn clear_lock_metadata(file: &mut File, lock_path: &Path) {
    #[cfg(windows)]
    {
        let _ = file;
        let _ = std::fs::remove_file(companion_meta_path(lock_path));
    }

    #[cfg(not(windows))]
    {
        let _ = lock_path;
        let _ = file.set_len(0);
        let _ = file.sync_all();
    }
}

fn read_lock_metadata_while_locked(
    file: &mut File,
    lock_path: &Path,
) -> CoreResult<Option<LockMetadata>> {
    // Retry briefly in case the lock holder just acquired the lock and is
    // still flushing its initial JSON metadata.
    const MAX_ATTEMPTS: usize = 10;

    for attempt in 0..MAX_ATTEMPTS {
        let bytes = {
            #[cfg(windows)]
            {
                let _ = file;
                match std::fs::read(companion_meta_path(lock_path)) {
                    Ok(buf) => buf,
                    Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
                    Err(err) => {
                        return Err(CoreError::new(
                            ErrorCode::StorageIoError,
                            format!(
                                "failed to read lock metadata for '{}': {err}",
                                lock_path.display()
                            ),
                        ));
                    }
                }
            }
            #[cfg(not(windows))]
            {
                file.seek(SeekFrom::Start(0)).map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!(
                            "failed to seek runtime lock '{}': {err}",
                            lock_path.display()
                        ),
                    )
                })?;
                let mut buf = Vec::new();
                file.read_to_end(&mut buf).map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!(
                            "failed to read runtime lock '{}': {err}",
                            lock_path.display()
                        ),
                    )
                })?;
                buf
            }
        };

        if !bytes.is_empty() {
            if let Ok(meta) = serde_json::from_slice::<LockMetadata>(&bytes) {
                return Ok(Some(meta));
            }
        }

        if attempt + 1 < MAX_ATTEMPTS {
            thread::sleep(Duration::from_millis(2));
        }
    }

    Ok(None)
}
