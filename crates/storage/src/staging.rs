//! Same-volume hidden atomic staging path layout (`specs/protocol.md` §6.3,
//! `docs/architecture.md` §6.4).

use std::path::{Path, PathBuf};

use omnidrop_core::{sanitize_relative_path, CoreError, CoreResult, ErrorCode};

/// Hidden directory name created inside `receive_directory` so staged `.part`
/// files live on the same volume as final commit targets.
pub const STAGING_DIR_NAME: &str = ".omnidrop-staging";

/// Helper computing safe, same-volume staging and target paths rooted strictly
/// under an absolute `receive_directory`.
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
