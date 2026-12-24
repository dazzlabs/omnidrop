//! Same-volume hidden atomic staging path layout and filesystem commit pipeline
//! (`specs/protocol.md` §6.2–§6.3, `docs/architecture.md` §6.4).

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use omnidrop_core::{
    resolve_conflict_name, sanitize_relative_path, ConflictPolicy, ConflictResolution, CoreError,
    CoreResult, ErrorCode,
};

use crate::paths::{
    generate_random_token_hex, set_dir_permissions_0700, set_file_permissions_0600,
};

/// Hidden directory name created inside `receive_directory` so staged `.part`
/// files live on the same volume as final commit targets.
pub const STAGING_DIR_NAME: &str = ".omnidrop-staging";

/// Default short-TTL window (10 minutes) for resuming interrupted `omnidrop`
/// transfers before partial staging files are garbage-collected.
pub const DEFAULT_RESUME_TTL_MS: u64 = 10 * 60 * 1000;

/// Result of atomically committing a staged `.part` file into `receive_directory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedFile {
    pub final_path: PathBuf,
    pub resolution: ConflictResolution,
}

/// Helper computing safe, same-volume staging and target paths rooted strictly
/// under an absolute `receive_directory`, plus filesystem staging/commit/GC operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagingPaths {
    receive_directory: PathBuf,
}

impl StagingPaths {
    /// Creates a [`StagingPaths`] rooted at `receive_directory`.
    ///
    /// Rejects non-absolute paths with [`ErrorCode::InvalidArgument`].
    pub fn new(receive_directory: impl Into<PathBuf>) -> CoreResult<Self> {
        let dir = receive_directory.into();
        if !dir.is_absolute() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "receive_directory must be an absolute path",
            ));
        }
        Ok(Self {
            receive_directory: dir,
        })
    }

    /// Returns the configured absolute `receive_directory`.
    pub fn receive_directory(&self) -> &Path {
        &self.receive_directory
    }

    /// Returns `<receive_directory>/.omnidrop-staging`.
    pub fn staging_root(&self) -> PathBuf {
        self.receive_directory.join(STAGING_DIR_NAME)
    }

    /// Returns `<receive_directory>/.omnidrop-staging/<transfer_id>`.
    pub fn transfer_dir(&self, transfer_id: &str) -> CoreResult<PathBuf> {
        let safe_transfer = validate_single_segment("transfer_id", transfer_id)?;
        Ok(self.staging_root().join(safe_transfer))
    }

    /// Returns `<receive_directory>/.omnidrop-staging/<transfer_id>/<item_id>.part`.
    pub fn item_part_path(&self, transfer_id: &str, item_id: &str) -> CoreResult<PathBuf> {
        let safe_item = validate_single_segment("item_id", item_id)?;
        Ok(self
            .transfer_dir(transfer_id)?
            .join(format!("{safe_item}.part")))
    }

    /// Resolves a sanitized inbound relative path under `receive_directory`,
    /// rejecting traversal, absolute paths, and invalid names via `omnidrop-core`.
    pub fn resolve_target_path(&self, relative_path: &str) -> CoreResult<PathBuf> {
        let sanitized = sanitize_relative_path(relative_path)?;
        let mut target = self.receive_directory.clone();
        for segment in sanitized.split('/') {
            target.push(segment);
        }
        Ok(target)
    }

    /// Creates `<receive_directory>/.omnidrop-staging/<transfer_id>/` (`0700` on Unix)
    /// and initializes `<item_id>.part` (`0600` on Unix), returning the path to
    /// the prepared `.part` file.
    pub fn prepare_part_file(&self, transfer_id: &str, item_id: &str) -> CoreResult<PathBuf> {
        let (path, _file) = self.prepare_part_file_handle(transfer_id, item_id)?;
        Ok(path)
    }

    /// Ensures `receive_directory` exists (creating missing parent directories
    /// via `std::fs::create_dir_all`), rejects symlinks with
    /// [`ErrorCode::PathSymlinkRejected`] and non-directories or permission
    /// failures with [`ErrorCode::StoragePathNotWritable`], and returns its
    /// canonicalized absolute path.
    pub fn ensure_receive_directory(&self) -> CoreResult<PathBuf> {
        ensure_receive_dir(&self.receive_directory)
    }

    /// Ensures `receive_directory` exists and is writable by performing a
    /// temporary probe file creation/removal check inside the canonicalized
    /// directory.
    ///
    /// Rejects symlinks with [`ErrorCode::PathSymlinkRejected`] and
    /// non-directory or unwritable paths with [`ErrorCode::StoragePathNotWritable`].
    pub fn ensure_receive_directory_writable(&self) -> CoreResult<PathBuf> {
        let canonical = self.ensure_receive_directory()?;
        let suffix = &generate_random_token_hex()[..16];
        let probe_path = canonical.join(format!(
            ".omnidrop-write-probe-{}-{suffix}",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe_path)
        {
            Ok(file) => {
                drop(file);
                let _ = fs::remove_file(&probe_path);
                Ok(canonical)
            }
            Err(err) => Err(CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!(
                    "receive_directory '{}' is not writable: {err}",
                    self.receive_directory.display()
                ),
            )),
        }
    }

    /// Creates `<receive_directory>/.omnidrop-staging/<transfer_id>/` (`0700` on Unix)
    /// and opens `<item_id>.part` (`0600` on Unix) for writing.
    pub fn prepare_part_file_handle(
        &self,
        transfer_id: &str,
        item_id: &str,
    ) -> CoreResult<(PathBuf, File)> {
        let canonical_root = self.ensure_receive_directory()?;

        let staging_root = self.staging_root();
        ensure_confined_private_dir(&staging_root, &canonical_root)?;

        let transfer_dir = self.transfer_dir(transfer_id)?;
        ensure_confined_private_dir(&transfer_dir, &canonical_root)?;

        let part_path = self.item_part_path(transfer_id, item_id)?;
        if let Ok(meta) = fs::symlink_metadata(&part_path) {
            if meta.file_type().is_symlink() {
                return Err(CoreError::new(
                    ErrorCode::PathSymlinkRejected,
                    format!(
                        "staged part path '{}' must not be a symlink",
                        part_path.display()
                    ),
                ));
            }
        }

        let mut open_opts = OpenOptions::new();
        open_opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open_opts.mode(0o600);
        }

        let file = open_opts.open(&part_path).map_err(|err| {
            map_write_io_error(
                err,
                format!("failed to open part file '{}'", part_path.display()),
            )
        })?;
        set_file_permissions_0600(&part_path)?;
        Ok((part_path, file))
    }

    /// Opens an existing staged `.part` file without truncating for a short-TTL
    /// `omnidrop` resume handshake, enforcing symlink rejection and confinement.
    ///
    /// Returns `(part_path, file_opened_read_write_at_end, current_byte_len)`.
    pub fn open_part_file_for_resume(
        &self,
        transfer_id: &str,
        item_id: &str,
    ) -> CoreResult<(PathBuf, File, u64)> {
        use std::io::{Seek, SeekFrom};

        let canonical_root = self.ensure_receive_directory()?;
        let staging_root = self.staging_root();
        ensure_confined_private_dir(&staging_root, &canonical_root)?;
        let transfer_dir = self.transfer_dir(transfer_id)?;
        ensure_confined_private_dir(&transfer_dir, &canonical_root)?;

        let part_path = self.item_part_path(transfer_id, item_id)?;
        let meta = fs::symlink_metadata(&part_path).map_err(|err| {
            let code = if err.kind() == ErrorKind::NotFound {
                ErrorCode::StorageItemNotFound
            } else {
                ErrorCode::StorageIoError
            };
            CoreError::new(
                code,
                format!(
                    "staged part file '{}' unavailable: {err}",
                    part_path.display()
                ),
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(CoreError::new(
                ErrorCode::PathSymlinkRejected,
                format!(
                    "staged part path '{}' must not be a symlink",
                    part_path.display()
                ),
            ));
        }

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&part_path)
            .map_err(|err| {
                map_write_io_error(
                    err,
                    format!(
                        "failed to open part file '{}' for resume",
                        part_path.display()
                    ),
                )
            })?;
        let len = file.seek(SeekFrom::End(0)).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed seeking staged part file '{}': {err}",
                    part_path.display()
                ),
            )
        })?;
        Ok((part_path, file, len))
    }

    /// Atomically commits `part_path` into `receive_dir` at `sanitized_rel_path`
    /// using `conflict_policy` (`specs/protocol.md` §6.2–§6.3).
    ///
    /// Enforces:
    /// - strict relative path validation via [`sanitize_relative_path`],
    /// - zero symlink components anywhere inside `receive_dir` ([`ErrorCode::PathSymlinkRejected`]),
    /// - safe intermediate directory creation confined inside `receive_dir`,
    /// - conflict resolution via [`resolve_conflict_name`] (discarding `part_path` on `Skip`),
    /// - same-volume atomic `std::fs::rename`.
    pub fn commit_atomic(
        part_path: impl AsRef<Path>,
        receive_dir: impl AsRef<Path>,
        sanitized_rel_path: &str,
        conflict_policy: ConflictPolicy,
    ) -> CoreResult<PathBuf> {
        Self::commit_atomic_with_resolution(
            part_path,
            receive_dir,
            sanitized_rel_path,
            conflict_policy,
        )
        .map(|committed| committed.final_path)
    }

    /// Same as [`StagingPaths::commit_atomic`], also returning the applied [`ConflictResolution`].
    pub fn commit_atomic_with_resolution(
        part_path: impl AsRef<Path>,
        receive_dir: impl AsRef<Path>,
        sanitized_rel_path: &str,
        conflict_policy: ConflictPolicy,
    ) -> CoreResult<CommittedFile> {
        commit_atomic_with_resolution(part_path, receive_dir, sanitized_rel_path, conflict_policy)
    }

    /// Removes the staging directory `<receive_directory>/.omnidrop-staging/<transfer_id>`
    /// if present, returning `true` if removed.
    pub fn cleanup_transfer_staging(&self, transfer_id: &str) -> CoreResult<bool> {
        let staging_root = self.staging_root();
        if let Ok(meta) = fs::symlink_metadata(&staging_root) {
            if meta.file_type().is_symlink() {
                return Err(CoreError::new(
                    ErrorCode::PathSymlinkRejected,
                    format!(
                        "staging root '{}' must not be a symlink",
                        staging_root.display()
                    ),
                ));
            }
        }

        let transfer_dir = self.transfer_dir(transfer_id)?;
        match fs::symlink_metadata(&transfer_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CoreError::new(
                        ErrorCode::PathSymlinkRejected,
                        format!(
                            "transfer staging dir '{}' must not be a symlink",
                            transfer_dir.display()
                        ),
                    ));
                }
                if meta.is_dir() {
                    fs::remove_dir_all(&transfer_dir).map_err(|err| {
                        CoreError::new(
                            ErrorCode::StorageIoError,
                            format!(
                                "failed to remove transfer staging dir '{}': {err}",
                                transfer_dir.display()
                            ),
                        )
                    })?;
                } else {
                    fs::remove_file(&transfer_dir).map_err(|err| {
                        CoreError::new(
                            ErrorCode::StorageIoError,
                            format!(
                                "failed to remove transfer staging entry '{}': {err}",
                                transfer_dir.display()
                            ),
                        )
                    })?;
                }
                Ok(true)
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
            Err(err) => Err(CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to inspect transfer staging dir '{}': {err}",
                    transfer_dir.display()
                ),
            )),
        }
    }

    /// Garbage-collects stale transfer staging entries under `.omnidrop-staging/`
    /// whose directory names are not in `active_transfer_ids`.
    ///
    /// NEVER touches committed files outside `.omnidrop-staging/` inside `receive_directory`.
    pub fn gc_orphan_staging(&self, active_transfer_ids: &HashSet<String>) -> CoreResult<usize> {
        let staging_root = self.staging_root();
        match fs::symlink_metadata(&staging_root) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CoreError::new(
                        ErrorCode::PathSymlinkRejected,
                        format!(
                            "staging root '{}' must not be a symlink",
                            staging_root.display()
                        ),
                    ));
                }
                if !meta.is_dir() {
                    return Err(CoreError::new(
                        ErrorCode::StoragePathNotWritable,
                        format!(
                            "staging root '{}' exists but is not a directory",
                            staging_root.display()
                        ),
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
            Err(err) => {
                return Err(CoreError::new(
                    ErrorCode::StorageIoError,
                    format!(
                        "failed to inspect staging root '{}': {err}",
                        staging_root.display()
                    ),
                ));
            }
        }

        let entries = fs::read_dir(&staging_root).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to read staging root '{}': {err}",
                    staging_root.display()
                ),
            )
        })?;

        let mut removed = 0usize;
        for entry_res in entries {
            let entry = entry_res.map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed to iterate staging root entry: {err}"),
                )
            })?;
            let name = entry.file_name();
            if let Some(name_str) = name.to_str() {
                if active_transfer_ids.contains(name_str) {
                    continue;
                }
            }
            let path = entry.path();
            let file_type = entry.file_type().map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!(
                        "failed to inspect staging entry '{}': {err}",
                        path.display()
                    ),
                )
            })?;

            if file_type.is_symlink() || !file_type.is_dir() {
                fs::remove_file(&path).map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!(
                            "failed to remove orphan staging entry '{}': {err}",
                            path.display()
                        ),
                    )
                })?;
            } else {
                fs::remove_dir_all(&path).map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!(
                            "failed to remove orphan staging dir '{}': {err}",
                            path.display()
                        ),
                    )
                })?;
            }
            removed += 1;
        }

        Ok(removed)
    }
}

/// Free-function alias for [`StagingPaths::commit_atomic`].
pub fn commit_atomic(
    part_path: impl AsRef<Path>,
    receive_dir: impl AsRef<Path>,
    sanitized_rel_path: &str,
    conflict_policy: ConflictPolicy,
) -> CoreResult<PathBuf> {
    commit_atomic_with_resolution(part_path, receive_dir, sanitized_rel_path, conflict_policy)
        .map(|committed| committed.final_path)
}

/// Free-function implementation of atomic same-volume commit with resolution details.
pub fn commit_atomic_with_resolution(
    part_path: impl AsRef<Path>,
    receive_dir: impl AsRef<Path>,
    sanitized_rel_path: &str,
    conflict_policy: ConflictPolicy,
) -> CoreResult<CommittedFile> {
    let part_path = part_path.as_ref();
    let receive_dir = receive_dir.as_ref();

    if !receive_dir.is_absolute() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "receive_directory must be an absolute path",
        ));
    }

    let canonical_root = ensure_receive_dir(receive_dir)?;
    let normalized = sanitize_relative_path(sanitized_rel_path)?;

    // Verify staged part file exists and is a regular file (never a symlink).
    match fs::symlink_metadata(part_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CoreError::new(
                    ErrorCode::PathSymlinkRejected,
                    format!(
                        "staged part path '{}' must not be a symlink",
                        part_path.display()
                    ),
                ));
            }
            if !meta.is_file() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "staged part path '{}' is not a regular file",
                        part_path.display()
                    ),
                ));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(CoreError::new(
                ErrorCode::StorageItemNotFound,
                format!("staged part file '{}' not found", part_path.display()),
            ));
        }
        Err(err) => {
            return Err(CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to inspect staged part file '{}': {err}",
                    part_path.display()
                ),
            ));
        }
    }

    let segments: Vec<&str> = normalized.split('/').collect();
    let (&file_name, parent_segments) = segments.split_last().ok_or_else(|| {
        CoreError::new(
            ErrorCode::PathInvalidName,
            "relative path must not be empty",
        )
    })?;

    // Walk and safely create intermediate directories strictly inside receive_dir,
    // rejecting any existing symlink component along the way.
    let mut parent_dir = receive_dir.to_path_buf();
    for segment in parent_segments {
        parent_dir.push(segment);
        match fs::symlink_metadata(&parent_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CoreError::new(
                        ErrorCode::PathSymlinkRejected,
                        format!(
                            "intermediate path component '{}' is a symlink",
                            parent_dir.display()
                        ),
                    ));
                }
                if !meta.is_dir() {
                    return Err(CoreError::new(
                        ErrorCode::StoragePathNotWritable,
                        format!(
                            "intermediate path component '{}' exists and is not a directory",
                            parent_dir.display()
                        ),
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fs::create_dir(&parent_dir).map_err(|create_err| {
                    map_write_io_error(
                        create_err,
                        format!("failed to create directory '{}'", parent_dir.display()),
                    )
                })?;
            }
            Err(err) => {
                return Err(map_write_io_error(
                    err,
                    format!("failed to inspect directory '{}'", parent_dir.display()),
                ));
            }
        }

        let canonical_step = fs::canonicalize(&parent_dir).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to canonicalize '{}': {err}", parent_dir.display()),
            )
        })?;
        if !canonical_step.starts_with(&canonical_root) {
            return Err(CoreError::new(
                ErrorCode::PathSymlinkRejected,
                format!(
                    "resolved path '{}' escapes receive directory '{}'",
                    canonical_step.display(),
                    canonical_root.display()
                ),
            ));
        }
    }

    // Reject if the initial target itself is a symlink inside receive_dir.
    let initial_target = parent_dir.join(file_name);
    if let Ok(meta) = fs::symlink_metadata(&initial_target) {
        if meta.file_type().is_symlink() {
            return Err(CoreError::new(
                ErrorCode::PathSymlinkRejected,
                format!(
                    "target path '{}' is a symlink and cannot be written",
                    initial_target.display()
                ),
            ));
        }
    }

    let resolved = match resolve_conflict_name(
        |candidate| {
            let candidate_path = parent_dir.join(candidate);
            match fs::symlink_metadata(&candidate_path) {
                Ok(_) => true,
                Err(err) if err.kind() == ErrorKind::NotFound => false,
                Err(_) => true,
            }
        },
        file_name,
        conflict_policy,
    ) {
        Ok(res) => res,
        Err(err) if err.code == ErrorCode::StorageConflictSkipped => {
            // Discard staged part file and preserve existing target (`specs/protocol.md` §6.3).
            let _ = fs::remove_file(part_path);
            return Err(err);
        }
        Err(err) => return Err(err),
    };

    let final_path = parent_dir.join(&resolved.file_name);

    // Final symlink & directory check on the resolved commit path before rename.
    if let Ok(meta) = fs::symlink_metadata(&final_path) {
        if meta.file_type().is_symlink() {
            return Err(CoreError::new(
                ErrorCode::PathSymlinkRejected,
                format!(
                    "resolved target path '{}' is a symlink",
                    final_path.display()
                ),
            ));
        }
        if meta.is_dir() {
            return Err(CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!(
                    "resolved target path '{}' is a directory",
                    final_path.display()
                ),
            ));
        }
    }

    // Atomic same-volume rename into final destination.
    fs::rename(part_path, &final_path).map_err(|err| {
        map_write_io_error(
            err,
            format!(
                "failed to atomically commit '{}' to '{}'",
                part_path.display(),
                final_path.display()
            ),
        )
    })?;

    Ok(CommittedFile {
        final_path,
        resolution: resolved.resolution,
    })
}

fn ensure_receive_dir(receive_dir: &Path) -> CoreResult<PathBuf> {
    if !receive_dir.is_absolute() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "receive_directory must be an absolute path",
        ));
    }

    match fs::symlink_metadata(receive_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CoreError::new(
                    ErrorCode::PathSymlinkRejected,
                    format!(
                        "receive_directory '{}' must not be a symlink",
                        receive_dir.display()
                    ),
                ));
            }
            if !meta.is_dir() {
                return Err(CoreError::new(
                    ErrorCode::StoragePathNotWritable,
                    format!(
                        "receive_directory '{}' exists and is not a directory",
                        receive_dir.display()
                    ),
                ));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(receive_dir).map_err(|create_err| {
                CoreError::new(
                    ErrorCode::StoragePathNotWritable,
                    format!(
                        "failed to create receive_directory '{}': {create_err}",
                        receive_dir.display()
                    ),
                )
            })?;
            let meta = fs::symlink_metadata(receive_dir).map_err(|meta_err| {
                CoreError::new(
                    ErrorCode::StoragePathNotWritable,
                    format!(
                        "receive_directory '{}' is not accessible after creation: {meta_err}",
                        receive_dir.display()
                    ),
                )
            })?;
            if meta.file_type().is_symlink() {
                return Err(CoreError::new(
                    ErrorCode::PathSymlinkRejected,
                    format!(
                        "receive_directory '{}' must not be a symlink",
                        receive_dir.display()
                    ),
                ));
            }
            if !meta.is_dir() {
                return Err(CoreError::new(
                    ErrorCode::StoragePathNotWritable,
                    format!(
                        "receive_directory '{}' is not a directory",
                        receive_dir.display()
                    ),
                ));
            }
        }
        Err(err) => {
            return Err(CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!(
                    "receive_directory '{}' is not accessible: {err}",
                    receive_dir.display()
                ),
            ));
        }
    }

    fs::canonicalize(receive_dir).map_err(|err| {
        CoreError::new(
            ErrorCode::StoragePathNotWritable,
            format!(
                "failed to canonicalize receive_directory '{}': {err}",
                receive_dir.display()
            ),
        )
    })
}

fn ensure_confined_private_dir(dir: &Path, canonical_root: &Path) -> CoreResult<()> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CoreError::new(
                    ErrorCode::PathSymlinkRejected,
                    format!(
                        "staging directory '{}' must not be a symlink",
                        dir.display()
                    ),
                ));
            }
            if !meta.is_dir() {
                return Err(CoreError::new(
                    ErrorCode::StoragePathNotWritable,
                    format!(
                        "staging path '{}' exists and is not a directory",
                        dir.display()
                    ),
                ));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir(dir).map_err(|create_err| {
                map_write_io_error(
                    create_err,
                    format!("failed to create staging directory '{}'", dir.display()),
                )
            })?;
        }
        Err(err) => {
            return Err(map_write_io_error(
                err,
                format!("failed to inspect staging directory '{}'", dir.display()),
            ));
        }
    }

    set_dir_permissions_0700(dir)?;

    let canonical_dir = fs::canonicalize(dir).map_err(|err| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!(
                "failed to canonicalize staging dir '{}': {err}",
                dir.display()
            ),
        )
    })?;
    if !canonical_dir.starts_with(canonical_root) {
        return Err(CoreError::new(
            ErrorCode::PathSymlinkRejected,
            format!(
                "staging directory '{}' escapes receive directory",
                dir.display()
            ),
        ));
    }

    Ok(())
}

fn map_write_io_error(err: std::io::Error, context: String) -> CoreError {
    let code = match err.kind() {
        ErrorKind::PermissionDenied | ErrorKind::NotFound => ErrorCode::StoragePathNotWritable,
        _ => ErrorCode::StorageIoError,
    };
    CoreError::new(code, format!("{context}: {err}"))
}

fn validate_single_segment<'a>(label: &str, raw: &'a str) -> CoreResult<&'a str> {
    let sanitized = sanitize_relative_path(raw)?;
    if sanitized.contains('/') {
        return Err(CoreError::new(
            ErrorCode::PathTraversalRejected,
            format!("{label} must be a single safe path segment"),
        ));
    }
    Ok(raw)
}
