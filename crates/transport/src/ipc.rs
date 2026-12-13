//! Strictly local-only IPC contract, wire framing, and handler traits for
//! single-instance runtime attachment (`specs/protocol.md` §2.8 & §6.6,
//! `docs/architecture.md` §6.2).

use std::fmt;
use std::path::PathBuf;

use async_trait::async_trait;
use omnidrop_core::{
    ClientKind, CoreError, CoreResult, ErrorCode, RuntimeInstanceInfo, RuntimeOwnerKind,
};
use omnidrop_protocol::{ControlErrorBody, ControlRequest, ControlResponse, EventEnvelope};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

/// Maximum permitted length of a single length-prefixed JSON local IPC frame
/// (16 MiB) to prevent memory exhaustion / DoS (`ErrorCode::ProtocolMalformedFrame`).
pub const MAX_IPC_FRAME_BYTES: usize = 16 * 1024 * 1024;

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
    /// Validates that `endpoint` refers strictly to a local-only IPC mechanism
    /// (absolute Unix domain socket path or Windows Named Pipe) and rejects
    /// TCP/UDP/HTTP/WebSocket network bindings (`specs/protocol.md` §6.6).
    pub fn validate_endpoint(endpoint: &str) -> CoreResult<()> {
        validate_local_ipc_endpoint(endpoint)
    }

    /// Enforces the local-only IPC invariant (`specs/protocol.md` §6.6):
    /// accepts Unix domain socket paths or Windows per-user Named Pipes, and
    /// strictly rejects TCP/UDP/HTTP/WebSocket network bindings.
    pub fn validate_local_only(&self) -> CoreResult<()> {
        Self::validate_endpoint(&self.endpoint)?;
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

/// Constant-time byte-slice comparison with no early-exit on content mismatch.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let len_diff = a.len() ^ b.len();
    let max_len = a.len().max(b.len());
    let mut byte_diff = 0u8;
    for i in 0..max_len {
        let lhs = a.get(i).copied().unwrap_or(0);
        let rhs = b.get(i).copied().unwrap_or(0);
        byte_diff |= lhs ^ rhs;
    }
    len_diff == 0 && byte_diff == 0
}

/// Tagged JSON wire message exchanged over the local-only IPC stream using
/// 4-byte big-endian length-prefixed framing.
///
/// The `Debug` implementation redacts `Hello::token` so per-epoch IPC secrets
/// are never leaked to logs.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcWireMessage {
    Hello {
        token: String,
        client_kind: ClientKind,
        claims_incoming_ui: bool,
    },
    HelloAck {
        client_session_id: String,
        runtime: RuntimeInstanceInfo,
    },
    HelloError {
        error: ControlErrorBody,
    },
    Request {
        id: u64,
        request: ControlRequest,
    },
    Response {
        id: u64,
        response: ControlResponse,
    },
    Event {
        event: EventEnvelope,
    },
}

impl fmt::Debug for IpcWireMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hello {
                token: _,
                client_kind,
                claims_incoming_ui,
            } => f
                .debug_struct("Hello")
                .field("token", &"[REDACTED]")
                .field("client_kind", client_kind)
                .field("claims_incoming_ui", claims_incoming_ui)
                .finish(),
            Self::HelloAck {
                client_session_id,
                runtime,
            } => f
                .debug_struct("HelloAck")
                .field("client_session_id", client_session_id)
                .field("runtime", runtime)
                .finish(),
            Self::HelloError { error } => {
                f.debug_struct("HelloError").field("error", error).finish()
            }
            Self::Request { id, request } => f
                .debug_struct("Request")
                .field("id", id)
                .field("request", request)
                .finish(),
            Self::Response { id, response } => f
                .debug_struct("Response")
                .field("id", id)
                .field("response", response)
                .finish(),
            Self::Event { event } => f.debug_struct("Event").field("event", event).finish(),
        }
    }
}

/// Encodes and writes a single length-prefixed JSON [`IpcWireMessage`] frame
/// (`u32` big-endian length prefix + UTF-8 JSON payload), enforcing
/// [`MAX_IPC_FRAME_BYTES`].
pub async fn write_ipc_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &IpcWireMessage,
) -> CoreResult<()> {
    let payload = serde_json::to_vec(message).map_err(|err| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("failed to serialize IPC wire frame: {err}"),
        )
    })?;
    if payload.is_empty() || payload.len() > MAX_IPC_FRAME_BYTES {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "IPC wire frame length {} is outside 1..={MAX_IPC_FRAME_BYTES}",
                payload.len()
            ),
        ));
    }

    let len_prefix = (payload.len() as u32).to_be_bytes();
    writer.write_all(&len_prefix).await.map_err(|err| {
        CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            format!("failed to write IPC frame length prefix: {err}"),
        )
    })?;
    writer.write_all(&payload).await.map_err(|err| {
        CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            format!("failed to write IPC frame payload: {err}"),
        )
    })?;
    writer.flush().await.map_err(|err| {
        CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            format!("failed to flush IPC frame: {err}"),
        )
    })?;
    Ok(())
}

/// Reads and decodes a single length-prefixed JSON [`IpcWireMessage`] frame.
///
/// Returns `Ok(None)` on clean EOF at a frame boundary, or
/// `Err(ErrorCode::ProtocolMalformedFrame)` on zero-length, oversized
/// (`> MAX_IPC_FRAME_BYTES`), truncated, or invalid JSON frames.
pub async fn read_ipc_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> CoreResult<Option<IpcWireMessage>> {
    let mut len_buf = [0u8; 4];
    let first = reader.read(&mut len_buf[..1]).await.map_err(|err| {
        CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            format!("failed to read IPC frame header: {err}"),
        )
    })?;
    if first == 0 {
        return Ok(None);
    }

    reader.read_exact(&mut len_buf[1..]).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "truncated IPC frame length header",
            )
        } else {
            CoreError::new(
                ErrorCode::RuntimeIpcUnavailable,
                format!("failed to read IPC frame length header: {err}"),
            )
        }
    })?;

    let frame_len = u32::from_be_bytes(len_buf) as usize;
    if frame_len == 0 || frame_len > MAX_IPC_FRAME_BYTES {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("IPC wire frame length {frame_len} exceeds limit of {MAX_IPC_FRAME_BYTES}"),
        ));
    }

    let mut payload = vec![0u8; frame_len];
    reader.read_exact(&mut payload).await.map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "truncated IPC frame payload",
            )
        } else {
            CoreError::new(
                ErrorCode::RuntimeIpcUnavailable,
                format!("failed to read IPC frame payload: {err}"),
            )
        }
    })?;

    let message = serde_json::from_slice::<IpcWireMessage>(&payload).map_err(|err| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("malformed IPC JSON frame: {err}"),
        )
    })?;
    Ok(Some(message))
}

/// Server-side runtime handler invoked by [`crate::LocalIpcTransportServer`]
/// for authenticated local IPC client sessions (`specs/protocol.md` §2.8).
#[async_trait]
pub trait LocalIpcHandler: Send + Sync {
    /// Registers a newly authenticated attached client session and returns
    /// `(client_session_id, runtime_info)`.
    async fn on_attach(
        &self,
        client_kind: ClientKind,
        claims_incoming_ui: bool,
    ) -> CoreResult<(String, RuntimeInstanceInfo)>;

    /// Dispatches a Control API request for an attached client session.
    async fn on_request(&self, client_session_id: &str, request: ControlRequest)
        -> ControlResponse;

    /// Cleans up state for a detached or abnormally disconnected client session.
    async fn on_detach(&self, client_session_id: &str);

    /// Optionally returns a per-session outbound event stream forwarded to the
    /// client as `IpcWireMessage::Event` frames over the same local IPC socket.
    async fn subscribe_events(
        &self,
        _client_session_id: &str,
    ) -> Option<mpsc::UnboundedReceiver<EventEnvelope>> {
        None
    }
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
