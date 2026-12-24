//! Per-user private runtime/data directory layout, atomic `0600` file writes,
//! and per-epoch cryptographic IPC bearer token generation
//! (`specs/core.md` §2.1, `specs/protocol.md` §6.6, `docs/architecture.md` §6.2).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use omnidrop_core::{CoreError, CoreResult, ErrorCode};
use rand::rngs::OsRng;
use rand::RngCore;

use crate::store::DB_FILE_NAME;

/// Environment variable overriding the default per-user OmniDrop data directory.
pub const OMNIDROP_DATA_DIR_ENV: &str = "OMNIDROP_DATA_DIR";

/// Exclusive single-instance advisory lock file name.
pub const RUNTIME_LOCK_FILE_NAME: &str = "runtime.lock";

/// Unix domain socket filename for local-only Control API IPC.
pub const IPC_SOCKET_FILE_NAME: &str = "runtime.sock";

/// Windows named pipe path for local-only Control API IPC.
pub const IPC_WINDOWS_PIPE_NAME: &str = r"\\.\pipe\omnidrop-ipc";

/// Per-epoch cryptographic bearer token file name (`0600`).
pub const IPC_TOKEN_FILE_NAME: &str = "ipc.token";

/// Ephemeral runtime instance descriptor file name (`0600`).
pub const IPC_DESCRIPTOR_FILE_NAME: &str = "runtime.json";

/// Private file-backed credential vault filename (`0600`) for headless/Linux/tests.
pub const CREDENTIALS_FILE_NAME: &str = "credentials.json";

/// Generates a 256-bit (32-byte) cryptographic random bearer token encoded as
/// 64 lowercase hexadecimal characters using OS entropy (`OsRng`).
pub fn generate_random_token_hex() -> String {
    let mut buf = [0u8; 32];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Ensures `dir` exists (creating parent directories if needed) and applies
/// owner-only `0700` permissions on Unix platforms.
pub(crate) fn ensure_private_dir_at(dir: &Path) -> CoreResult<()> {
    if !dir.exists() {
        fs::create_dir_all(dir).map_err(|err| {
            CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!(
                    "failed to create private directory '{}': {err}",
                    dir.display()
                ),
            )
        })?;
    } else {
        let meta = fs::metadata(dir).map_err(|err| {
            CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!(
                    "failed to inspect private directory '{}': {err}",
                    dir.display()
                ),
            )
        })?;
        if !meta.is_dir() {
            return Err(CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!("path '{}' exists but is not a directory", dir.display()),
            ));
        }
    }

    set_dir_permissions_0700(dir)
}

/// Sets owner-only `0700` permissions on a directory on Unix platforms.
pub(crate) fn set_dir_permissions_0700(dir: &Path) -> CoreResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|err| {
            CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!(
                    "failed to set 0700 permissions on '{}': {err}",
                    dir.display()
                ),
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

/// Sets owner-only `0600` permissions on a file on Unix platforms.
pub(crate) fn set_file_permissions_0600(path: &Path) -> CoreResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|err| {
            CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!(
                    "failed to set 0600 permissions on '{}': {err}",
                    path.display()
                ),
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Atomically writes `bytes` to `path` with owner-only (`0600` on Unix)
/// permissions by writing to a unique same-directory temporary file, syncing
/// it to disk, and renaming it into place.
pub fn write_private_file(path: impl AsRef<Path>, bytes: &[u8]) -> CoreResult<()> {
    let path = path.as_ref();
    let parent = path.parent().ok_or_else(|| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("target path '{}' has no parent directory", path.display()),
        )
    })?;
    if !parent.exists() {
        ensure_private_dir_at(parent)?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("private");
    let suffix = &generate_random_token_hex()[..16];
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{suffix}", std::process::id()));

    let mut open_opts = OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }

    let write_res: CoreResult<()> = (|| {
        let mut file = open_opts.open(&tmp_path).map_err(|err| {
            CoreError::new(
                ErrorCode::StoragePathNotWritable,
                format!(
                    "failed to create temporary private file '{}': {err}",
                    tmp_path.display()
                ),
            )
        })?;
        file.write_all(bytes).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to write temporary private file '{}': {err}",
                    tmp_path.display()
                ),
            )
        })?;
        file.sync_all().map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to sync temporary private file '{}': {err}",
                    tmp_path.display()
                ),
            )
        })?;
        drop(file);
        set_file_permissions_0600(&tmp_path)?;
        fs::rename(&tmp_path, path).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to atomically replace private file '{}': {err}",
                    path.display()
                ),
            )
        })?;
        set_file_permissions_0600(path)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }

    write_res
}

/// Resolved per-user private data and runtime file layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirLayout {
    data_dir: PathBuf,
}

impl DataDirLayout {
    /// Creates a [`DataDirLayout`] rooted at an explicit `data_dir`.
    ///
    /// Rejects empty or non-absolute paths with [`ErrorCode::InvalidArgument`].
    pub fn new(data_dir: impl Into<PathBuf>) -> CoreResult<Self> {
        let dir = data_dir.into();
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "data_dir must be a non-empty absolute path",
            ));
        }
        Ok(Self { data_dir: dir })
    }

    /// Resolves `data_dir` in priority order:
    /// 1. `explicit` path if provided,
    /// 2. `OMNIDROP_DATA_DIR` environment variable if set and non-empty,
    /// 3. OS per-user application data directory:
    ///    - macOS / iOS: `~/Library/Application Support/io.dazzlabs.omnidrop`
    ///    - Linux / other Unix: `~/.local/share/omnidrop`
    ///    - Windows: `%LOCALAPPDATA%\OmniDrop`
    pub fn resolve(explicit: Option<&Path>) -> CoreResult<Self> {
        if let Some(path) = explicit {
            return Self::from_user_path(path);
        }
        if let Ok(env_val) = std::env::var(OMNIDROP_DATA_DIR_ENV) {
            let trimmed = env_val.trim();
            if !trimmed.is_empty() {
                return Self::from_user_path(Path::new(trimmed));
            }
        }
        let default_dir = default_os_data_dir()?;
        Self::new(default_dir)
    }

    fn from_user_path(path: &Path) -> CoreResult<Self> {
        if path.as_os_str().is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "data_dir must not be empty",
            ));
        }
        let resolved = if path.is_absolute() {
            path.to_path_buf()
        } else {
            let cwd = std::env::current_dir().map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed to resolve current working directory: {err}"),
                )
            })?;
            cwd.join(path)
        };
        Self::new(resolved)
    }

    /// Returns the resolved private data directory path.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Returns `<data_dir>/db.sqlite3`.
    pub fn db_path(&self) -> PathBuf {
        self.data_dir.join(DB_FILE_NAME)
    }

    /// Returns `<data_dir>/runtime.lock`.
    pub fn lock_path(&self) -> PathBuf {
        self.data_dir.join(RUNTIME_LOCK_FILE_NAME)
    }

    /// Returns the local-only IPC socket/pipe path (`<data_dir>/runtime.sock`
    /// on Unix, `\\.\pipe\omnidrop-ipc-<hash>` scoped per `data_dir` on Windows).
    pub fn ipc_socket_path(&self) -> PathBuf {
        #[cfg(windows)]
        {
            let normalized = self
                .data_dir
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .to_ascii_lowercase();
            let mut hash: u64 = 0xcbf29ce484222325;
            for byte in normalized.as_bytes() {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x100000001b3);
            }
            PathBuf::from(format!("{IPC_WINDOWS_PIPE_NAME}-{hash:016x}"))
        }
        #[cfg(not(windows))]
        {
            self.data_dir.join(IPC_SOCKET_FILE_NAME)
        }
    }

    /// Returns `<data_dir>/ipc.token`.
    pub fn ipc_token_path(&self) -> PathBuf {
        self.data_dir.join(IPC_TOKEN_FILE_NAME)
    }

    /// Returns `<data_dir>/runtime.json`.
    pub fn ipc_descriptor_path(&self) -> PathBuf {
        self.data_dir.join(IPC_DESCRIPTOR_FILE_NAME)
    }

    /// Returns `<data_dir>/credentials.json`.
    pub fn credentials_path(&self) -> PathBuf {
        self.data_dir.join(CREDENTIALS_FILE_NAME)
    }

    /// Ensures `data_dir` exists with owner-only `0700` permissions on Unix.
    pub fn ensure_private_dir(&self) -> CoreResult<()> {
        ensure_private_dir_at(&self.data_dir)
    }

    /// Atomically writes `bytes` to `path` with owner-only `0600` permissions
    /// on Unix, ensuring `data_dir` exists first.
    pub fn write_private_file(&self, path: impl AsRef<Path>, bytes: &[u8]) -> CoreResult<()> {
        self.ensure_private_dir()?;
        write_private_file(path, bytes)
    }
}

fn default_os_data_dir() -> CoreResult<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let trimmed = local_app_data.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed).join("OmniDrop"));
            }
        }
        if let Ok(user_profile) = std::env::var("USERPROFILE") {
            let trimmed = user_profile.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed)
                    .join("AppData")
                    .join("Local")
                    .join("OmniDrop"));
            }
        }
        Err(CoreError::new(
            ErrorCode::StoragePathNotWritable,
            "unable to resolve Windows LOCALAPPDATA or USERPROFILE directory",
        ))
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let home = std::env::var("HOME").map_err(|_| {
            CoreError::new(
                ErrorCode::StoragePathNotWritable,
                "HOME environment variable is not set",
            )
        })?;
        let trimmed = home.trim();
        if trimmed.is_empty() {
            return Err(CoreError::new(
                ErrorCode::StoragePathNotWritable,
                "HOME environment variable is empty",
            ));
        }
        Ok(PathBuf::from(trimmed)
            .join("Library")
            .join("Application Support")
            .join("io.dazzlabs.omnidrop"))
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
    {
        if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg_data.trim();
            if !trimmed.is_empty() {
                let xdg_path = PathBuf::from(trimmed);
                if xdg_path.is_absolute() {
                    return Ok(xdg_path.join("omnidrop"));
                }
            }
        }
        let home = std::env::var("HOME").map_err(|_| {
            CoreError::new(
                ErrorCode::StoragePathNotWritable,
                "HOME environment variable is not set",
            )
        })?;
        let trimmed = home.trim();
        if trimmed.is_empty() {
            return Err(CoreError::new(
                ErrorCode::StoragePathNotWritable,
                "HOME environment variable is empty",
            ));
        }
        Ok(PathBuf::from(trimmed)
            .join(".local")
            .join("share")
            .join("omnidrop"))
    }
}
