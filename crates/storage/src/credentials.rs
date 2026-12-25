//! OS credential store abstraction isolating long-term private keys and
//! adapter PIN secrets (`docs/architecture.md` §6.4).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use async_trait::async_trait;
use dazzdrop_core::{CoreError, CoreResult, ErrorCode};
use serde::{Deserialize, Serialize};

use crate::paths::{write_private_file, DataDirLayout};

/// Canonical OS credential store namespace across Keychain, Credential Manager,
/// and Secret Service (`docs/architecture.md` §2).
pub const CREDENTIAL_NAMESPACE: &str = "io.dazzlabs.dazzdrop";

const CREDENTIAL_VAULT_VERSION: u32 = 1;

/// Platform-agnostic secure credential storage contract.
///
/// Implementations MUST never log, persist to SQLite, or emit secret values
/// across Control APIs or events.
#[async_trait]
pub trait CredentialStore: Send + Sync {
    /// Returns the credential namespace isolated by this store.
    fn namespace(&self) -> &str {
        CREDENTIAL_NAMESPACE
    }

    /// Retrieves a stored secret by opaque key reference, if present.
    async fn get_secret(&self, key: &str) -> CoreResult<Option<String>>;

    /// Stores or replaces a secret under `key`.
    async fn set_secret(&self, key: &str, secret: &str) -> CoreResult<()>;

    /// Deletes a secret under `key`, returning `true` if an entry existed.
    async fn delete_secret(&self, key: &str) -> CoreResult<bool>;
}

/// Volatile in-memory [`CredentialStore`] for tests and ephemeral runtimes.
///
/// Its `Debug` representation strictly redacts all secret material.
pub struct MemoryCredentialStore {
    namespace: String,
    entries: RwLock<HashMap<String, String>>,
}

impl MemoryCredentialStore {
    /// Creates an empty in-memory store bound to [`CREDENTIAL_NAMESPACE`].
    pub fn new() -> Self {
        Self::with_namespace(CREDENTIAL_NAMESPACE)
    }

    /// Creates an empty in-memory store bound to a custom namespace.
    pub fn with_namespace(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            entries: RwLock::new(HashMap::new()),
        }
    }
}

impl Default for MemoryCredentialStore {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MemoryCredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.entries.read().map(|guard| guard.len()).unwrap_or(0);
        f.debug_struct("MemoryCredentialStore")
            .field("namespace", &self.namespace)
            .field("entry_count", &count)
            .finish()
    }
}

fn validate_secret_key(key: &str) -> CoreResult<()> {
    if key.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "credential key must not be empty",
        ));
    }
    Ok(())
}

fn validate_secret_value(secret: &str) -> CoreResult<()> {
    if secret.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "credential secret value must not be empty",
        ));
    }
    Ok(())
}

#[async_trait]
impl CredentialStore for MemoryCredentialStore {
    fn namespace(&self) -> &str {
        &self.namespace
    }

    async fn get_secret(&self, key: &str) -> CoreResult<Option<String>> {
        validate_secret_key(key)?;
        let guard = self
            .entries
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "credential lock poisoned"))?;
        Ok(guard.get(key).cloned())
    }

    async fn set_secret(&self, key: &str, secret: &str) -> CoreResult<()> {
        validate_secret_key(key)?;
        validate_secret_value(secret)?;
        let mut guard = self
            .entries
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "credential lock poisoned"))?;
        guard.insert(key.to_string(), secret.to_string());
        Ok(())
    }

    async fn delete_secret(&self, key: &str) -> CoreResult<bool> {
        validate_secret_key(key)?;
        let mut guard = self
            .entries
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "credential lock poisoned"))?;
        Ok(guard.remove(key).is_some())
    }
}

#[derive(Serialize, Deserialize)]
struct PrivateVaultFile {
    version: u32,
    namespace: String,
    entries: BTreeMap<String, String>,
}

/// Owner-only (`0600` on Unix) file-backed JSON [`CredentialStore`] stored
/// inside the per-user private data directory for headless daemons, Linux,
/// and automated tests (avoiding interactive OS Keychain prompts).
///
/// Its `Debug` implementation strictly redacts all secret values and keys.
pub struct PrivateFileCredentialStore {
    namespace: String,
    vault_path: PathBuf,
    io_lock: RwLock<()>,
}

impl PrivateFileCredentialStore {
    /// Creates a private file-backed vault at `vault_path` bound to [`CREDENTIAL_NAMESPACE`].
    pub fn new(vault_path: impl Into<PathBuf>) -> Self {
        Self::with_namespace(vault_path, CREDENTIAL_NAMESPACE)
    }

    /// Creates a private file-backed vault at `<data_dir>/credentials.json`.
    pub fn in_data_dir(layout: &DataDirLayout) -> Self {
        Self::new(layout.credentials_path())
    }

    /// Creates a private file-backed vault at `vault_path` bound to a custom `namespace`.
    pub fn with_namespace(vault_path: impl Into<PathBuf>, namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            vault_path: vault_path.into(),
            io_lock: RwLock::new(()),
        }
    }

    /// Returns the filesystem path of the private credential vault file.
    pub fn vault_path(&self) -> &Path {
        &self.vault_path
    }

    fn read_vault(&self) -> CoreResult<PrivateVaultFile> {
        match fs::read(&self.vault_path) {
            Ok(bytes) => {
                let vault: PrivateVaultFile = serde_json::from_slice(&bytes).map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!(
                            "failed to parse credential vault '{}': {err}",
                            self.vault_path.display()
                        ),
                    )
                })?;
                if vault.version != CREDENTIAL_VAULT_VERSION {
                    return Err(CoreError::new(
                        ErrorCode::StorageIoError,
                        format!("unsupported credential vault version {}", vault.version),
                    ));
                }
                if vault.namespace != self.namespace {
                    return Err(CoreError::new(
                        ErrorCode::StorageIoError,
                        format!(
                            "credential vault namespace mismatch: expected '{}', found '{}'",
                            self.namespace, vault.namespace
                        ),
                    ));
                }
                Ok(vault)
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(PrivateVaultFile {
                version: CREDENTIAL_VAULT_VERSION,
                namespace: self.namespace.clone(),
                entries: BTreeMap::new(),
            }),
            Err(err) => Err(CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed to read credential vault '{}': {err}",
                    self.vault_path.display()
                ),
            )),
        }
    }

    fn write_vault(&self, vault: &PrivateVaultFile) -> CoreResult<()> {
        let bytes = serde_json::to_vec_pretty(vault).map_err(|err| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to serialize credential vault: {err}"),
            )
        })?;
        write_private_file(&self.vault_path, &bytes)
    }
}

impl fmt::Debug for PrivateFileCredentialStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateFileCredentialStore")
            .field("namespace", &self.namespace)
            .field("vault_path", &self.vault_path)
            .field("secrets", &"<redacted>")
            .finish()
    }
}

#[async_trait]
impl CredentialStore for PrivateFileCredentialStore {
    fn namespace(&self) -> &str {
        &self.namespace
    }

    async fn get_secret(&self, key: &str) -> CoreResult<Option<String>> {
        validate_secret_key(key)?;
        let _guard = self
            .io_lock
            .read()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "credential lock poisoned"))?;
        let vault = self.read_vault()?;
        Ok(vault.entries.get(key).cloned())
    }

    async fn set_secret(&self, key: &str, secret: &str) -> CoreResult<()> {
        validate_secret_key(key)?;
        validate_secret_value(secret)?;
        let _guard = self
            .io_lock
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "credential lock poisoned"))?;
        let mut vault = self.read_vault()?;
        vault.entries.insert(key.to_string(), secret.to_string());
        self.write_vault(&vault)
    }

    async fn delete_secret(&self, key: &str) -> CoreResult<bool> {
        validate_secret_key(key)?;
        let _guard = self
            .io_lock
            .write()
            .map_err(|_| CoreError::new(ErrorCode::InternalError, "credential lock poisoned"))?;
        if !self.vault_path.exists() {
            return Ok(false);
        }
        let mut vault = self.read_vault()?;
        let removed = vault.entries.remove(key).is_some();
        if removed {
            self.write_vault(&vault)?;
        }
        Ok(removed)
    }
}
