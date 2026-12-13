//! Strictly local-only IPC contract for single-instance runtime attachment
//! (`specs/protocol.md` §6.6, `docs/architecture.md` §6.2).

use std::fmt;
use std::path::PathBuf;

use async_trait::async_trait;
use omnidrop_core::{CoreError, CoreResult, ErrorCode, RuntimeOwnerKind};
use omnidrop_protocol::{ControlRequest, ControlResponse};
use serde::{Deserialize, Serialize};

/// Ephemeral local-only IPC descriptor written to `runtime.json` (`0600`) by
/// the active `runtime.lock` owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalIpcDescriptor {
    pub endpoint: String,
    pub token_path: PathBuf,
    pub epoch: u64,
    pub owner_kind: RuntimeOwnerKind,
    pub pid: u32,
}

impl LocalIpcDescriptor {
    /// Enforces the local-only IPC invariant (`specs/protocol.md` §6.6):
    /// accepts Unix domain socket paths or Windows per-user Named Pipes, and
    /// strictly rejects TCP/UDP/HTTP/WebSocket network bindings.
    pub fn validate_local_only(&self) -> CoreResult<()> {
        validate_local_ipc_endpoint(&self.endpoint)?;
        if self.token_path.as_os_str().is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "IPC token_path must not be empty",
            ));
        }
        Ok(())
    }
}

/// Validates that `endpoint` refers strictly to a local-only IPC mechanism
/// (Unix domain socket path or Windows Named Pipe) and never a network socket.
pub fn validate_local_ipc_endpoint(endpoint: &str) -> CoreResult<()> {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "local IPC endpoint must not be empty",
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    for forbidden in ["tcp://", "udp://", "http://", "https://", "ws://", "wss://"] {
        if lower.starts_with(forbidden) {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("local IPC endpoint must never use network scheme '{forbidden}'"),
            ));
        }
    }

    // Reject bare `host:port` (e.g. `127.0.0.1:9000`, `localhost:8080`, `[::1]:8080`)
    if trimmed.starts_with('[')
        || (!trimmed.starts_with('/')
            && !trimmed.starts_with(r"\\.\pipe\")
            && trimmed.contains(':'))
    {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "local IPC endpoint must be a Unix domain socket path or Windows Named Pipe, never TCP/UDP",
        ));
    }

    let is_unix_socket = trimmed.starts_with('/');
    let is_windows_pipe = trimmed.starts_with(r"\\.\pipe\") && trimmed.len() > r"\\.\pipe\".len();
    if !(is_unix_socket || is_windows_pipe) {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "local IPC endpoint must be an absolute Unix socket path or \\\\.\\pipe\\<name>",
        ));
    }

    Ok(())
}

/// Per-epoch bearer authentication header presented by attached clients on
/// local IPC handshake (`specs/protocol.md` §6.6).
///
/// The `Debug` implementation redacts `token` so IPC secrets are never logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcAuthHeader {
    pub epoch: u64,
    pub token: String,
}

impl IpcAuthHeader {
    /// Creates a new [`IpcAuthHeader`].
    pub fn new(epoch: u64, token: impl Into<String>) -> Self {
        Self {
            epoch,
            token: token.into(),
        }
    }

    /// Verifies that this header matches `expected_epoch` and `expected_token`
    /// using constant-time byte comparison.
    pub fn verify(&self, expected_epoch: u64, expected_token: &str) -> CoreResult<()> {
        if self.epoch != expected_epoch {
            return Err(CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!(
                    "IPC auth epoch {} does not match active runtime epoch {}",
                    self.epoch, expected_epoch
                ),
            ));
        }
        if expected_token.is_empty()
            || !constant_time_eq(self.token.as_bytes(), expected_token.as_bytes())
        {
            return Err(CoreError::new(
                ErrorCode::AuthHandshakeFailed,
                "invalid per-epoch local IPC authentication token",
            ));
        }
        Ok(())
    }
}

impl fmt::Debug for IpcAuthHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcAuthHeader")
            .field("epoch", &self.epoch)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (lhs, rhs) in a.iter().zip(b.iter()) {
        diff |= lhs ^ rhs;
    }
    diff == 0
}

/// Local-only IPC server bound by the exclusive `runtime.lock` owner.
#[async_trait]
pub trait LocalIpcServer: Send + Sync {
    /// Returns the local IPC descriptor advertised to attached clients.
    fn descriptor(&self) -> &LocalIpcDescriptor;

    /// Starts listening on the local-only IPC endpoint.
    async fn start(&self) -> CoreResult<()>;

    /// Stops accepting new clients and tears down the local IPC endpoint.
    async fn stop(&self) -> CoreResult<()>;

    /// Authenticates and dispatches a single Control API request.
    async fn handle_request(
        &self,
        auth: &IpcAuthHeader,
        request: ControlRequest,
    ) -> CoreResult<ControlResponse>;
}

/// Local-only IPC client used by attached surfaces (e.g., CLI Attach Mode).
#[async_trait]
pub trait LocalIpcClient: Send + Sync {
    /// Returns the local IPC endpoint path/pipe this client connects to.
    fn endpoint(&self) -> &str;

    /// Sends an authenticated Control API request to the local runtime host.
    async fn send(
        &self,
        auth: &IpcAuthHeader,
        request: ControlRequest,
    ) -> CoreResult<ControlResponse>;
}
