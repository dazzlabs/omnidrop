//! OS credential store abstraction isolating long-term private keys and
//! adapter PIN secrets (`docs/architecture.md` §6.4).

use std::collections::HashMap;
use std::fmt;
use std::sync::RwLock;

use async_trait::async_trait;
use omnidrop_core::{CoreError, CoreResult, ErrorCode};

/// Canonical OS credential store namespace across Keychain, Credential Manager,
/// and Secret Service (`docs/architecture.md` §2).
pub const CREDENTIAL_NAMESPACE: &str = "io.dazzlabs.omnidrop";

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
        if secret.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "credential secret value must not be empty",
            ));
        }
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
