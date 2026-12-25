//! Clientless `WebSession` (`web_local`) local HTTP/1.1 server and embedded
//! Variant D Emerald Teal guest UI (`specs/clients/web.md`, `specs/transport.md` §5.2,
//! `specs/protocol.md` §2.6 & §6.4).
//!
//! Built directly on `tokio::net::TcpListener` with zero external HTTP dependencies:
//! - Serves the single-file Variant D Emerald Teal guest page at `GET /s/<session_token>`
//!   with strict no-cache/no-referrer headers and immediate client-side `#k=` fragment stripping.
//! - Streams upload payloads lazily via [`WebUploadBody`] (supporting both `Content-Length`
//!   and HTTP/1.1 `Transfer-Encoding: chunked`) so large uploads never buffer in memory.
//! - Streams downloads incrementally from disk (`WebDownloadSource::FilePath`) or memory
//!   (`WebDownloadSource::InlineBytes`) with RFC 6266 / RFC 5987 safe `Content-Disposition`.
//! - Streams real-time Server-Sent Events (`text/event-stream`) at
//!   `GET /api/web/v1/sessions/<token>/events`.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use dazzdrop_core::{
    CoreError, CoreResult, ErrorCode, ItemKind, TimestampMs, TransferDirection, TransferState,
    WebSessionMode, WebSessionState,
};
use dazzdrop_protocol::{ControlErrorBody, Sha256Hasher};
use serde::{Deserialize, Serialize};
use tokio::fs::File;
use tokio::io::{
    AsyncBufRead, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf,
};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex, Semaphore};
use tokio::task::{JoinHandle, JoinSet};

const MAX_CONCURRENT_WEB_CONNECTIONS: usize = 64;
const MAX_REQUEST_LINE_BYTES: usize = 4 * 1024;
const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const MAX_HTTP_HEADERS: usize = 64;
const MAX_JSON_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_CHUNK_SIZE_LINE_BYTES: usize = 1024;
const MAX_CHUNK_TRAILER_BYTES: usize = 8 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Public session metadata returned to the browser before/during guest join.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebGuestSessionMeta {
    pub session_id: String,
    pub mode: WebSessionMode,
    pub state: WebSessionState,
    pub host_display_name: String,
    pub expires_at: TimestampMs,
}

/// Guest join request carrying a client-generated nonce and SHA-256 secret proof
/// computed from the client-only URL fragment `#k=<session_secret>`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebGuestJoinRequest {
    pub guest_label: String,
    pub guest_nonce: String,
    pub proof: String,
}

impl fmt::Debug for WebGuestJoinRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebGuestJoinRequest")
            .field("guest_label", &self.guest_label)
            .field("guest_nonce", &self.guest_nonce)
            .field("proof", &"[REDACTED]")
            .finish()
    }
}

/// Response returned after a valid guest join proof is verified.
///
/// The `Debug` implementation redacts `guest_auth_token` so bearer tokens are
/// never leaked to logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebGuestJoinResponse {
    pub guest_id: String,
    pub guest_auth_token: String,
    pub state: WebSessionState,
    pub mode: WebSessionMode,
}

impl fmt::Debug for WebGuestJoinResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebGuestJoinResponse")
            .field("guest_id", &self.guest_id)
            .field("guest_auth_token", &"[REDACTED]")
            .field("state", &self.state)
            .field("mode", &self.mode)
            .finish()
    }
}

/// Single item metadata declared by a browser guest in a transfer offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebGuestOfferItem {
    pub item_id: String,
    pub kind: ItemKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_text: Option<String>,
}

/// Offer payload submitted by an approved browser guest (`receive_from_web` / `bidirectional`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebGuestOfferRequest {
    pub items: Vec<WebGuestOfferItem>,
}

/// Item-level projection exposed to the browser guest inside [`WebGuestTransferSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebGuestTransferItemView {
    pub item_id: String,
    pub kind: ItemKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    pub size_bytes: u64,
    #[serde(default)]
    pub bytes_transferred: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_text: Option<String>,
    #[serde(default)]
    pub completed: bool,
}

/// Transfer status projection returned to the browser guest across offer, upload,
/// and transfer listing endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebGuestTransferSummary {
    pub transfer_id: String,
    pub direction: TransferDirection,
    pub state: TransferState,
    pub total_bytes: u64,
    pub bytes_transferred: u64,
    pub items: Vec<WebGuestTransferItemView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
}

/// Backing payload source for [`WebGuestDownloadPayload`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebDownloadSource {
    FilePath(PathBuf),
    InlineBytes(Vec<u8>),
}

/// Download response returned by [`WebLocalHandler::download_item`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebGuestDownloadPayload {
    pub file_name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub source: WebDownloadSource,
}

/// Real-time Server-Sent Event emitted to a connected browser guest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebGuestEvent {
    pub kind: String,
    pub payload: serde_json::Value,
}

/// Streaming HTTP upload body delivered to [`WebLocalHandler::guest_upload_item`].
///
/// Supports both `Content-Length` and `Transfer-Encoding: chunked` framing without
/// buffering the entire upload payload in RAM, allowing handlers to reject
/// unauthenticated or unapproved requests before reading any body bytes.
pub struct WebUploadBody {
    content_length: Option<u64>,
    inner: Pin<Box<dyn AsyncRead + Send + Unpin>>,
}

impl fmt::Debug for WebUploadBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebUploadBody")
            .field("content_length", &self.content_length)
            .finish()
    }
}

impl WebUploadBody {
    /// Constructs a streaming upload body from any `AsyncRead` source.
    pub fn new<R>(reader: R, content_length: Option<u64>) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
    {
        Self {
            content_length,
            inner: Box::pin(reader),
        }
    }

    /// Constructs an in-memory [`WebUploadBody`] (primarily for unit tests).
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let len = bytes.len() as u64;
        Self::new(io::Cursor::new(bytes), Some(len))
    }

    /// Returns the declared `Content-Length`, or `None` when the client used
    /// `Transfer-Encoding: chunked`.
    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    /// Reads the entire upload body into memory up to `max_bytes`.
    ///
    /// Returns [`ErrorCode::ManifestLimitExceeded`] if the stream exceeds `max_bytes`.
    pub async fn into_bytes(mut self, max_bytes: usize) -> CoreResult<Vec<u8>> {
        if let Some(declared) = self.content_length {
            if declared > max_bytes as u64 {
                return Err(CoreError::new(
                    ErrorCode::ManifestLimitExceeded,
                    format!("upload payload {declared} bytes exceeds maximum {max_bytes} bytes"),
                ));
            }
        }
        let initial_cap = self
            .content_length
            .map(|n| (n as usize).min(max_bytes).min(STREAM_CHUNK_BYTES))
            .unwrap_or(0);
        let mut out = Vec::with_capacity(initial_cap);
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        loop {
            let n = self.inner.read(&mut buf).await.map_err(map_body_io_error)?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > max_bytes {
                return Err(CoreError::new(
                    ErrorCode::ManifestLimitExceeded,
                    format!("upload payload exceeded maximum {max_bytes} bytes"),
                ));
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }

    /// Streams the upload body in 64 KiB chunks directly into `writer` while
    /// incrementally computing its SHA-256 digest, returning `(sha256_hex, bytes_written)`.
    pub async fn copy_to_writer<W: AsyncWrite + Unpin>(
        mut self,
        writer: &mut W,
    ) -> CoreResult<(String, u64)> {
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        let mut hasher = Sha256Hasher::new();
        let mut total: u64 = 0;
        loop {
            let n = self.inner.read(&mut buf).await.map_err(map_body_io_error)?;
            if n == 0 {
                break;
            }
            let slice = &buf[..n];
            hasher.update(slice);
            writer.write_all(slice).await.map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed to write uploaded chunk: {err}"),
                )
            })?;
            total = total.checked_add(n as u64).ok_or_else(|| {
                CoreError::new(ErrorCode::InternalError, "uploaded byte count overflow")
            })?;
        }
        writer.flush().await.map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to flush uploaded payload: {err}"),
            )
        })?;
        Ok((hasher.finalize_hex(), total))
    }
}

impl AsyncRead for WebUploadBody {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

/// Async runtime handler invoked by [`WebLocalServer`] for clientless browser
/// `WebSession` endpoints (`specs/protocol.md` §2.6 & §6.4).
#[async_trait]
pub trait WebLocalHandler: Send + Sync {
    /// Returns public session metadata for `session_token` (without revealing any secret).
    async fn get_session_meta(&self, session_token: &str) -> CoreResult<WebGuestSessionMeta>;

    /// Authenticates a guest using its SHA-256 proof (`compute_web_guest_proof`),
    /// enforces single-guest exclusion (`INVALID_STATE_TRANSITION`), and registers
    /// the pending guest awaiting host approval.
    async fn guest_join(
        &self,
        session_token: &str,
        req: WebGuestJoinRequest,
    ) -> CoreResult<WebGuestJoinResponse>;

    /// Submits a transfer offer from an approved guest (`state == paired` ->
    /// `WEB_SESSION_NOT_APPROVED`; mode must allow `receive_from_web` or `bidirectional`).
    async fn guest_offer(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        req: WebGuestOfferRequest,
    ) -> CoreResult<WebGuestTransferSummary>;

    /// Streams uploaded item bytes for an approved guest transfer item.
    async fn guest_upload_item(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
        item_id: &str,
        body: WebUploadBody,
    ) -> CoreResult<WebGuestTransferSummary>;

    /// Lists transfers visible to this authenticated browser guest.
    async fn list_transfers(
        &self,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<Vec<WebGuestTransferSummary>>;

    /// Resolves a downloadable item payload for this authenticated browser guest.
    async fn download_item(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
        item_id: &str,
    ) -> CoreResult<WebGuestDownloadPayload>;

    /// Resolves a multi-file/folder transfer as a streamed ZIP STORE archive
    /// (`specs/clients/web.md`, Issue #9).
    async fn download_transfer_zip(
        &self,
        _session_token: &str,
        _guest_auth_token: &str,
        _transfer_id: &str,
    ) -> CoreResult<WebGuestZipDownloadPayload> {
        Err(CoreError::new(
            ErrorCode::AdapterCapabilityUnsupported,
            "zip batch download is not implemented by this web_local handler",
        ))
    }

    /// Cancels an active transfer associated with this browser guest.
    async fn guest_cancel(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
    ) -> CoreResult<()>;

    /// Explicitly disconnects the browser guest (triggered by button click or `pagehide` beacon).
    async fn guest_disconnect(&self, session_token: &str, guest_auth_token: &str)
        -> CoreResult<()>;

    /// Subscribes to live [`WebGuestEvent`] updates streamed over Server-Sent Events.
    async fn subscribe_events(
        &self,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<mpsc::UnboundedReceiver<WebGuestEvent>>;
}

/// Maps canonical DazzDrop [`ErrorCode`] values to HTTP status codes for `web_local`.
pub fn map_core_error_to_http_status(code: ErrorCode) -> u16 {
    match code {
        ErrorCode::WebSessionTokenInvalid
        | ErrorCode::AuthHandshakeFailed
        | ErrorCode::PairingVerificationFailed => 401,
        ErrorCode::WebSessionNotApproved
        | ErrorCode::TransferRejectedByPolicy
        | ErrorCode::TransferRejectedByUser
        | ErrorCode::TrustPeerBlocked
        | ErrorCode::RelayDisabledByPolicy
        | ErrorCode::AdapterDisabledByUser => 403,
        ErrorCode::WebSessionNotFound
        | ErrorCode::TransferNotFound
        | ErrorCode::StorageItemNotFound
        | ErrorCode::PeerNotFound
        | ErrorCode::RelayRoomNotFound => 404,
        ErrorCode::InvalidStateTransition
        | ErrorCode::StaleOperationRejected
        | ErrorCode::RelayRoomFull
        | ErrorCode::RuntimeLockBusy => 409,
        ErrorCode::TimeoutWebSessionExpired
        | ErrorCode::TimeoutOfferExpired
        | ErrorCode::PairingCodeExpired
        | ErrorCode::RelayRoomExpired => 410,
        ErrorCode::ManifestLimitExceeded | ErrorCode::RelayPayloadLimitExceeded => 413,
        ErrorCode::IntegrityHashMismatch | ErrorCode::IntegritySizeMismatch => 422,
        ErrorCode::RateLimited | ErrorCode::RelayRateLimited => 429,
        ErrorCode::InvalidArgument
        | ErrorCode::PathTraversalRejected
        | ErrorCode::PathSymlinkRejected
        | ErrorCode::PathInvalidName
        | ErrorCode::ProtocolMalformedFrame
        | ErrorCode::PairingInvalidPayload
        | ErrorCode::AdapterCapabilityUnsupported
        | ErrorCode::AdapterProtocolIncompatible => 400,
        ErrorCode::TimeoutHandshake | ErrorCode::TimeoutTransferIdle => 408,
        ErrorCode::StorageInsufficientSpace => 507,
        ErrorCode::RuntimeOwnerShuttingDown
        | ErrorCode::ChannelUnavailable
        | ErrorCode::NetworkUnreachable
        | ErrorCode::RelayUnreachable => 503,
        _ => 500,
    }
}

/// Returns the embedded single-file Variant D Emerald Teal browser guest HTML document.
pub fn render_web_guest_html() -> &'static str {
    EMBEDDED_WEB_GUEST_HTML
}

/// Pure-Tokio local HTTP/1.1 server hosting clientless `web_local` browser sessions.
pub struct WebLocalServer {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    accept_handle: AsyncMutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for WebLocalServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebLocalServer")
            .field("local_addr", &self.local_addr)
            .field("shutting_down", &*self.shutdown_tx.borrow())
            .finish()
    }
}

impl WebLocalServer {
    /// Binds a TCP listener on `bind_addr` and spawns the concurrent HTTP accept loop.
    pub async fn bind(
        bind_addr: SocketAddr,
        handler: Arc<dyn WebLocalHandler>,
    ) -> CoreResult<Self> {
        let listener = TcpListener::bind(bind_addr).await.map_err(|err| {
            let code = match err.kind() {
                ErrorKind::AddrInUse | ErrorKind::PermissionDenied => ErrorCode::ChannelUnavailable,
                _ => ErrorCode::NetworkUnreachable,
            };
            CoreError::new(
                code,
                format!("failed to bind web_local HTTP listener on {bind_addr}: {err}"),
            )
        })?;

        let local_addr = listener.local_addr().map_err(|err| {
            CoreError::new(
                ErrorCode::NetworkUnreachable,
                format!("failed to inspect web_local bound address: {err}"),
            )
        })?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let accept_handle = tokio::spawn(run_web_accept_loop(listener, handler, shutdown_rx));

        Ok(Self {
            local_addr,
            shutdown_tx,
            accept_handle: AsyncMutex::new(Some(accept_handle)),
        })
    }

    /// Returns the actual bound local socket address (useful when binding port `:0`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Stops accepting new connections and waits for active HTTP/SSE tasks to exit.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let handle = self.accept_handle.lock().await.take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }
}

impl Drop for WebLocalServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Ok(mut guard) = self.accept_handle.try_lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

async fn run_web_accept_loop(
    listener: TcpListener,
    handler: Arc<dyn WebLocalHandler>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_WEB_CONNECTIONS));
    let mut tasks: JoinSet<()> = JoinSet::new();

    loop {
        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => {
                break;
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _peer_addr)) => {
                        let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let handler = Arc::clone(&handler);
                        let conn_shutdown = shutdown_rx.clone();
                        tasks.spawn(async move {
                            let _permit = permit;
                            handle_connection(stream, handler, conn_shutdown).await;
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                }
            }
        }
    }

    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

#[derive(Debug)]
enum BodyFraming {
    None,
    ContentLength(u64),
    Chunked,
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    query: Option<String>,
    headers: HashMap<String, String>,
    framing: BodyFraming,
}

impl ParsedHttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn bearer_token(&self) -> Option<String> {
        let value = self.header("authorization")?.trim();
        let (scheme, token) = value.split_once(' ')?;
        if scheme.eq_ignore_ascii_case("bearer") {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
        None
    }

    fn query_param(&self, key: &str) -> Option<String> {
        let query = self.query.as_deref()?;
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if k == key {
                let decoded = percent_decode_query(v).ok()?;
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
        }
        None
    }

    fn expect_100_continue(&self) -> bool {
        self.header("expect")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("100-continue"))
    }
}

async fn handle_connection(
    stream: TcpStream,
    handler: Arc<dyn WebLocalHandler>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let _ = stream.set_nodelay(true);
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::with_capacity(16 * 1024, read_half);

    let req = match tokio::time::timeout(HEADER_READ_TIMEOUT, parse_http_request(&mut reader)).await
    {
        Ok(Ok(Some(req))) => req,
        Ok(Ok(None)) => return,
        Ok(Err(err)) => {
            let _ = write_core_error_json(&mut write_half, err).await;
            let _ = write_half.shutdown().await;
            return;
        }
        Err(_) => {
            let _ = write_core_error_json(
                &mut write_half,
                CoreError::new(
                    ErrorCode::TimeoutHandshake,
                    "timed out waiting for HTTP request headers",
                ),
            )
            .await;
            let _ = write_half.shutdown().await;
            return;
        }
    };

    if req.expect_100_continue() {
        if write_half
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        let _ = write_half.flush().await;
    }

    dispatch_request(req, reader, &mut write_half, handler, &mut shutdown_rx).await;
    let _ = write_half.shutdown().await;
}

async fn parse_http_request(
    reader: &mut BufReader<OwnedReadHalf>,
) -> CoreResult<Option<ParsedHttpRequest>> {
    let Some(request_line) = read_crlf_line(reader, MAX_REQUEST_LINE_BYTES).await? else {
        return Ok(None);
    };
    if request_line.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "empty HTTP request line",
        ));
    }

    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let version = parts.next().unwrap_or_default();
    if method.is_empty()
        || target.is_empty()
        || !version.starts_with("HTTP/1.")
        || parts.next().is_some()
    {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "malformed HTTP request line",
        ));
    }
    if target.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "HTTP request target contains control characters",
        ));
    }

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
        None => (target.to_owned(), None),
    };

    let mut headers: HashMap<String, String> = HashMap::new();
    let mut total_header_bytes = request_line.len();
    let mut header_count = 0usize;
    let mut content_length: Option<u64> = None;
    let mut is_chunked = false;

    loop {
        let Some(line) = read_crlf_line(reader, MAX_HTTP_HEADER_BYTES).await? else {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "unexpected EOF while reading HTTP headers",
            ));
        };
        if line.is_empty() {
            break;
        }
        header_count += 1;
        total_header_bytes = total_header_bytes.saturating_add(line.len() + 2);
        if header_count > MAX_HTTP_HEADERS || total_header_bytes > MAX_HTTP_HEADER_BYTES {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                "HTTP headers exceed maximum allowed size",
            ));
        }

        let Some((raw_name, raw_value)) = line.split_once(':') else {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "malformed HTTP header line",
            ));
        };
        let name = raw_name.trim().to_ascii_lowercase();
        let value = raw_value.trim().to_owned();
        if name.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "empty HTTP header name",
            ));
        }

        if name == "content-length" {
            let parsed = value.parse::<u64>().map_err(|_| {
                CoreError::new(ErrorCode::InvalidArgument, "invalid Content-Length header")
            })?;
            if let Some(prev) = content_length {
                if prev != parsed {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        "conflicting duplicate Content-Length headers",
                    ));
                }
            }
            content_length = Some(parsed);
        } else if name == "transfer-encoding" {
            if value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
            {
                is_chunked = true;
            } else {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "unsupported Transfer-Encoding",
                ));
            }
        }

        headers.insert(name, value);
    }

    if is_chunked && content_length.is_some() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "both Transfer-Encoding and Content-Length specified",
        ));
    }

    let framing = if is_chunked {
        BodyFraming::Chunked
    } else if let Some(len) = content_length {
        BodyFraming::ContentLength(len)
    } else {
        BodyFraming::None
    };

    Ok(Some(ParsedHttpRequest {
        method: method.to_owned(),
        path,
        query,
        headers,
        framing,
    }))
}

async fn read_crlf_line(
    reader: &mut BufReader<OwnedReadHalf>,
    max_len: usize,
) -> CoreResult<Option<String>> {
    let mut buf = Vec::with_capacity(128);
    loop {
        let mut byte = [0u8; 1];
        let n = reader.read(&mut byte).await.map_err(|err| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed to read HTTP header line: {err}"),
            )
        })?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "truncated HTTP line before CRLF",
            ));
        }
        if byte[0] == b'\n' {
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            let line = String::from_utf8(buf).map_err(|_| {
                CoreError::new(ErrorCode::InvalidArgument, "HTTP header is not valid UTF-8")
            })?;
            return Ok(Some(line));
        }
        if buf.len() >= max_len {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                "HTTP header line exceeds maximum length",
            ));
        }
        buf.push(byte[0]);
    }
}

enum Route {
    GuestPage {
        session_token: String,
    },
    SessionMeta {
        session_token: String,
    },
    GuestJoin {
        session_token: String,
    },
    GuestOffer {
        session_token: String,
    },
    GuestUploadItem {
        session_token: String,
        transfer_id: String,
        item_id: String,
    },
    ListTransfers {
        session_token: String,
    },
    DownloadItem {
        session_token: String,
        transfer_id: String,
        item_id: String,
    },
    DownloadTransferZip {
        session_token: String,
        transfer_id: String,
    },
    OptionsPreflight,
    GuestCancel {
        session_token: String,
        transfer_id: String,
    },
    GuestDisconnect {
        session_token: String,
    },
    GuestEvents {
        session_token: String,
    },
}

fn match_route(method: &str, path: &str) -> Result<Route, (u16, CoreError)> {
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    let raw_segments: Vec<&str> = trimmed.split('/').collect();
    let mut segs = Vec::with_capacity(raw_segments.len());
    for seg in raw_segments {
        let decoded = percent_decode_segment(seg).map_err(|err| (400, err))?;
        segs.push(decoded);
    }

    let refs: Vec<&str> = segs.iter().map(String::as_str).collect();
    if method == "OPTIONS" {
        return Ok(Route::OptionsPreflight);
    }
    match refs.as_slice() {
        ["s", token] if !token.is_empty() => {
            if method == "GET" {
                Ok(Route::GuestPage {
                    session_token: (*token).to_owned(),
                })
            } else {
                Err((
                    405,
                    CoreError::new(ErrorCode::InvalidArgument, "method not allowed"),
                ))
            }
        }
        ["api", "web", "v1", "sessions", token, "meta"] if !token.is_empty() => {
            require_method(method, "GET")?;
            Ok(Route::SessionMeta {
                session_token: (*token).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "join"] if !token.is_empty() => {
            require_method(method, "POST")?;
            Ok(Route::GuestJoin {
                session_token: (*token).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "offer"] if !token.is_empty() => {
            require_method(method, "POST")?;
            Ok(Route::GuestOffer {
                session_token: (*token).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "upload", transfer_id, item_id]
            if !token.is_empty() && !transfer_id.is_empty() && !item_id.is_empty() =>
        {
            require_method(method, "POST")?;
            Ok(Route::GuestUploadItem {
                session_token: (*token).to_owned(),
                transfer_id: (*transfer_id).to_owned(),
                item_id: (*item_id).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "transfers"] if !token.is_empty() => {
            require_method(method, "GET")?;
            Ok(Route::ListTransfers {
                session_token: (*token).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "download", transfer_id, item_id]
            if !token.is_empty() && !transfer_id.is_empty() && !item_id.is_empty() =>
        {
            require_method(method, "GET")?;
            Ok(Route::DownloadItem {
                session_token: (*token).to_owned(),
                transfer_id: (*transfer_id).to_owned(),
                item_id: (*item_id).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "download-zip", transfer_id]
            if !token.is_empty() && !transfer_id.is_empty() =>
        {
            require_method(method, "GET")?;
            Ok(Route::DownloadTransferZip {
                session_token: (*token).to_owned(),
                transfer_id: (*transfer_id).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "cancel", transfer_id]
            if !token.is_empty() && !transfer_id.is_empty() =>
        {
            require_method(method, "POST")?;
            Ok(Route::GuestCancel {
                session_token: (*token).to_owned(),
                transfer_id: (*transfer_id).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "disconnect"] if !token.is_empty() => {
            require_method(method, "POST")?;
            Ok(Route::GuestDisconnect {
                session_token: (*token).to_owned(),
            })
        }
        ["api", "web", "v1", "sessions", token, "events"] if !token.is_empty() => {
            require_method(method, "GET")?;
            Ok(Route::GuestEvents {
                session_token: (*token).to_owned(),
            })
        }
        _ => Err((
            404,
            CoreError::new(
                ErrorCode::WebSessionNotFound,
                "unknown web_local endpoint path",
            ),
        )),
    }
}

fn require_method(actual: &str, expected: &str) -> Result<(), (u16, CoreError)> {
    if actual == expected {
        Ok(())
    } else {
        Err((
            405,
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("method '{actual}' not allowed; expected '{expected}'"),
            ),
        ))
    }
}

async fn dispatch_request(
    req: ParsedHttpRequest,
    reader: BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    handler: Arc<dyn WebLocalHandler>,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    let route = match match_route(&req.method, &req.path) {
        Ok(r) => r,
        Err((status, err)) => {
            let _ = write_error_json_with_status(writer, status, err).await;
            return;
        }
    };

    match route {
        Route::GuestPage { session_token } => {
            match handler.get_session_meta(&session_token).await {
                Ok(_meta) => {
                    let _ = write_html_response(writer, 200, EMBEDDED_WEB_GUEST_HTML).await;
                }
                Err(err) => {
                    let status = map_core_error_to_http_status(err.code);
                    let _ = write_html_error_response(writer, status, &err).await;
                }
            }
        }
        Route::SessionMeta { session_token } => {
            match handler.get_session_meta(&session_token).await {
                Ok(meta) => {
                    let _ = write_json_response(writer, 200, &meta).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::GuestJoin { session_token } => {
            let body = build_upload_body(reader, req.framing);
            let bytes = match body.into_bytes(MAX_JSON_BODY_BYTES).await {
                Ok(b) => b,
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                    return;
                }
            };
            let join_req: WebGuestJoinRequest = match serde_json::from_slice(&bytes) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let _ = write_core_error_json(
                        writer,
                        CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!("invalid join JSON body: {err}"),
                        ),
                    )
                    .await;
                    return;
                }
            };
            match handler.guest_join(&session_token, join_req).await {
                Ok(resp) => {
                    let _ = write_json_response(writer, 200, &resp).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::GuestOffer { session_token } => {
            let Some(auth) = req.bearer_token() else {
                let _ = write_core_error_json(writer, missing_auth_error()).await;
                return;
            };
            let body = build_upload_body(reader, req.framing);
            let bytes = match body.into_bytes(MAX_JSON_BODY_BYTES).await {
                Ok(b) => b,
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                    return;
                }
            };
            let offer_req: WebGuestOfferRequest = match serde_json::from_slice(&bytes) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let _ = write_core_error_json(
                        writer,
                        CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!("invalid offer JSON body: {err}"),
                        ),
                    )
                    .await;
                    return;
                }
            };
            match handler.guest_offer(&session_token, &auth, offer_req).await {
                Ok(summary) => {
                    let _ = write_json_response(writer, 200, &summary).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::GuestUploadItem {
            session_token,
            transfer_id,
            item_id,
        } => {
            let Some(auth) = req.bearer_token() else {
                let _ = write_core_error_json(writer, missing_auth_error()).await;
                return;
            };
            let body = build_upload_body(reader, req.framing);
            match handler
                .guest_upload_item(&session_token, &auth, &transfer_id, &item_id, body)
                .await
            {
                Ok(summary) => {
                    let _ = write_json_response(writer, 200, &summary).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::ListTransfers { session_token } => {
            let Some(auth) = req.bearer_token() else {
                let _ = write_core_error_json(writer, missing_auth_error()).await;
                return;
            };
            match handler.list_transfers(&session_token, &auth).await {
                Ok(list) => {
                    let _ = write_json_response(writer, 200, &list).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::OptionsPreflight => {
            let header = "HTTP/1.1 204 No Content\r\n\
                 Access-Control-Allow-Origin: https://dazzdrop.dazzlabs.io\r\n\
                 Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
                 Access-Control-Allow-Headers: Authorization, Content-Type\r\n\
                 Access-Control-Allow-Private-Network: true\r\n\
                 Cache-Control: no-store\r\n\
                 Connection: close\r\n\r\n";
            let _ = writer.write_all(header.as_bytes()).await;
            let _ = writer.flush().await;
        }
        Route::DownloadItem {
            session_token,
            transfer_id,
            item_id,
        } => {
            let Some(auth) = req.bearer_token().or_else(|| req.query_param("auth")) else {
                let _ = write_core_error_json(writer, missing_auth_error()).await;
                return;
            };
            match handler
                .download_item(&session_token, &auth, &transfer_id, &item_id)
                .await
            {
                Ok(payload) => {
                    let _ = write_download_response(writer, payload).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::DownloadTransferZip {
            session_token,
            transfer_id,
        } => {
            let Some(auth) = req.bearer_token().or_else(|| req.query_param("auth")) else {
                let _ = write_core_error_json(writer, missing_auth_error()).await;
                return;
            };
            match handler
                .download_transfer_zip(&session_token, &auth, &transfer_id)
                .await
            {
                Ok(payload) => {
                    let _ = write_zip_store_download_response(writer, payload).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::GuestCancel {
            session_token,
            transfer_id,
        } => {
            let Some(auth) = req.bearer_token() else {
                let _ = write_core_error_json(writer, missing_auth_error()).await;
                return;
            };
            match handler
                .guest_cancel(&session_token, &auth, &transfer_id)
                .await
            {
                Ok(()) => {
                    let _ =
                        write_json_response(writer, 200, &serde_json::json!({ "ok": true })).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::GuestDisconnect { session_token } => {
            let Some(auth) = req.bearer_token().or_else(|| req.query_param("auth")) else {
                let _ = write_core_error_json(writer, missing_auth_error()).await;
                return;
            };
            match handler.guest_disconnect(&session_token, &auth).await {
                Ok(()) => {
                    let _ =
                        write_json_response(writer, 200, &serde_json::json!({ "ok": true })).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
        Route::GuestEvents { session_token } => {
            let Some(auth) = req.bearer_token().or_else(|| req.query_param("auth")) else {
                let _ = write_core_error_json(writer, missing_auth_error()).await;
                return;
            };
            match handler.subscribe_events(&session_token, &auth).await {
                Ok(rx) => {
                    stream_sse_events(reader, writer, rx, shutdown_rx).await;
                }
                Err(err) => {
                    let _ = write_core_error_json(writer, err).await;
                }
            }
        }
    }
}

fn missing_auth_error() -> CoreError {
    CoreError::new(
        ErrorCode::WebSessionTokenInvalid,
        "missing or invalid guest authentication token",
    )
}

fn build_upload_body(reader: BufReader<OwnedReadHalf>, framing: BodyFraming) -> WebUploadBody {
    match framing {
        BodyFraming::None => WebUploadBody::new(tokio::io::empty(), Some(0)),
        BodyFraming::ContentLength(len) => {
            WebUploadBody::new(FixedBodyReader::new(reader, len), Some(len))
        }
        BodyFraming::Chunked => WebUploadBody::new(ChunkedBodyReader::new(reader), None),
    }
}

// -----------------------------------------------------------------------------
// Streaming HTTP Body Readers (Content-Length & Transfer-Encoding: chunked)
// -----------------------------------------------------------------------------

struct FixedBodyReader<R> {
    reader: R,
    remaining: u64,
}

impl<R> FixedBodyReader<R> {
    fn new(reader: R, remaining: u64) -> Self {
        Self { reader, remaining }
    }
}

impl<R: AsyncBufRead + Unpin> AsyncRead for FixedBodyReader<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.remaining == 0 || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }

        let available = match Pin::new(&mut this.reader).poll_fill_buf(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
            Poll::Ready(Ok(slice)) => slice,
        };

        if available.is_empty() {
            return Poll::Ready(Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "client disconnected before sending full Content-Length body",
            )));
        }

        let to_copy = available
            .len()
            .min(buf.remaining())
            .min(this.remaining.min(usize::MAX as u64) as usize);
        buf.put_slice(&available[..to_copy]);
        Pin::new(&mut this.reader).consume(to_copy);
        this.remaining -= to_copy as u64;
        Poll::Ready(Ok(()))
    }
}

enum ChunkedState {
    SizeLine { buf: Vec<u8> },
    Data { remaining: usize },
    DataCr,
    DataLf,
    Trailers { line_len: usize, total_bytes: usize },
    Done,
}

struct ChunkedBodyReader<R> {
    reader: R,
    state: ChunkedState,
}

impl<R> ChunkedBodyReader<R> {
    fn new(reader: R) -> Self {
        Self {
            reader,
            state: ChunkedState::SizeLine {
                buf: Vec::with_capacity(32),
            },
        }
    }
}

impl<R: AsyncBufRead + Unpin> AsyncRead for ChunkedBodyReader<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            match &mut this.state {
                ChunkedState::Done => return Poll::Ready(Ok(())),
                ChunkedState::Data { remaining } => {
                    if out.remaining() == 0 {
                        return Poll::Ready(Ok(()));
                    }
                    let available = match Pin::new(&mut this.reader).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                        Poll::Ready(Ok(slice)) => slice,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            ErrorKind::UnexpectedEof,
                            "truncated HTTP chunked data payload",
                        )));
                    }
                    let to_copy = available.len().min(out.remaining()).min(*remaining);
                    out.put_slice(&available[..to_copy]);
                    Pin::new(&mut this.reader).consume(to_copy);
                    *remaining -= to_copy;
                    if *remaining == 0 {
                        this.state = ChunkedState::DataCr;
                    }
                    return Poll::Ready(Ok(()));
                }
                ChunkedState::DataCr => {
                    let available = match Pin::new(&mut this.reader).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                        Poll::Ready(Ok(slice)) => slice,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            ErrorKind::UnexpectedEof,
                            "truncated chunk CRLF terminator",
                        )));
                    }
                    let b = available[0];
                    Pin::new(&mut this.reader).consume(1);
                    if b == b'\r' {
                        this.state = ChunkedState::DataLf;
                    } else if b == b'\n' {
                        this.state = ChunkedState::SizeLine {
                            buf: Vec::with_capacity(32),
                        };
                    } else {
                        return Poll::Ready(Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "missing CRLF after HTTP chunk data",
                        )));
                    }
                }
                ChunkedState::DataLf => {
                    let available = match Pin::new(&mut this.reader).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                        Poll::Ready(Ok(slice)) => slice,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            ErrorKind::UnexpectedEof,
                            "truncated chunk LF terminator",
                        )));
                    }
                    let b = available[0];
                    Pin::new(&mut this.reader).consume(1);
                    if b != b'\n' {
                        return Poll::Ready(Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "expected LF after CR in HTTP chunked body",
                        )));
                    }
                    this.state = ChunkedState::SizeLine {
                        buf: Vec::with_capacity(32),
                    };
                }
                ChunkedState::SizeLine { buf } => {
                    let available = match Pin::new(&mut this.reader).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                        Poll::Ready(Ok(slice)) => slice,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            ErrorKind::UnexpectedEof,
                            "truncated HTTP chunk size line",
                        )));
                    }
                    if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                        if buf.len().saturating_add(pos) > MAX_CHUNK_SIZE_LINE_BYTES {
                            return Poll::Ready(Err(io::Error::new(
                                ErrorKind::InvalidData,
                                "HTTP chunk size line exceeds limit",
                            )));
                        }
                        buf.extend_from_slice(&available[..pos]);
                        Pin::new(&mut this.reader).consume(pos + 1);
                        if buf.last() == Some(&b'\r') {
                            buf.pop();
                        }
                        let line = std::str::from_utf8(buf).map_err(|_| {
                            io::Error::new(
                                ErrorKind::InvalidData,
                                "non-UTF-8 HTTP chunk size header",
                            )
                        })?;
                        let size_hex = line.split(';').next().unwrap_or_default().trim();
                        let size = usize::from_str_radix(size_hex, 16).map_err(|_| {
                            io::Error::new(
                                ErrorKind::InvalidData,
                                format!("invalid HTTP chunk size '{size_hex}'"),
                            )
                        })?;
                        if size == 0 {
                            this.state = ChunkedState::Trailers {
                                line_len: 0,
                                total_bytes: 0,
                            };
                        } else {
                            this.state = ChunkedState::Data { remaining: size };
                        }
                    } else {
                        if buf.len().saturating_add(available.len()) > MAX_CHUNK_SIZE_LINE_BYTES {
                            return Poll::Ready(Err(io::Error::new(
                                ErrorKind::InvalidData,
                                "HTTP chunk size line exceeds limit",
                            )));
                        }
                        buf.extend_from_slice(available);
                        let n = available.len();
                        Pin::new(&mut this.reader).consume(n);
                    }
                }
                ChunkedState::Trailers {
                    line_len,
                    total_bytes,
                } => {
                    let available = match Pin::new(&mut this.reader).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                        Poll::Ready(Ok(slice)) => slice,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            ErrorKind::UnexpectedEof,
                            "truncated HTTP chunked trailer terminator",
                        )));
                    }
                    let mut consumed = 0usize;
                    let mut finished = false;
                    for &b in available {
                        consumed += 1;
                        *total_bytes += 1;
                        if *total_bytes > MAX_CHUNK_TRAILER_BYTES {
                            return Poll::Ready(Err(io::Error::new(
                                ErrorKind::InvalidData,
                                "HTTP chunked trailers exceed limit",
                            )));
                        }
                        if b == b'\n' {
                            if *line_len == 0 {
                                finished = true;
                                break;
                            }
                            *line_len = 0;
                        } else if b != b'\r' {
                            *line_len += 1;
                        }
                    }
                    Pin::new(&mut this.reader).consume(consumed);
                    if finished {
                        this.state = ChunkedState::Done;
                    }
                }
            }
        }
    }
}

fn map_body_io_error(err: io::Error) -> CoreError {
    match err.kind() {
        ErrorKind::InvalidData => CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("malformed HTTP request body: {err}"),
        ),
        _ => CoreError::new(
            ErrorCode::ConnectionReset,
            format!("failed reading HTTP request body: {err}"),
        ),
    }
}

// -----------------------------------------------------------------------------
// HTTP Response Writers & Server-Sent Events (SSE)
// -----------------------------------------------------------------------------

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        507 => "Insufficient Storage",
        _ => "Error",
    }
}

async fn write_html_response(
    writer: &mut OwnedWriteHalf,
    status: u16,
    html: &str,
) -> io::Result<()> {
    let body = html.as_bytes();
    let header = format!(
        "HTTP/1.1 {status} {}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; frame-ancestors 'none'\r\n\
         Connection: close\r\n\r\n",
        status_reason(status),
        body.len()
    );
    writer.write_all(header.as_bytes()).await?;
    writer.write_all(body).await?;
    writer.flush().await
}

async fn write_html_error_response(
    writer: &mut OwnedWriteHalf,
    status: u16,
    err: &CoreError,
) -> io::Result<()> {
    let headline = match err.code {
        ErrorCode::TimeoutWebSessionExpired => "Session Expired",
        ErrorCode::WebSessionNotApproved => "Connection Not Approved",
        ErrorCode::WebSessionTokenInvalid | ErrorCode::WebSessionNotFound => "Session Unavailable",
        _ => "Unable to Open Session",
    };
    let detail = match err.code {
        ErrorCode::TimeoutWebSessionExpired => {
            "This temporary sharing session has expired. Ask the host device to start a new session."
        }
        ErrorCode::WebSessionNotApproved => {
            "The host device did not approve this connection."
        }
        _ => {
            "This link is invalid, already used, or has ended. Ask the host device to share a fresh QR code."
        }
    };
    let code_str = escape_html(err.code.as_str());
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>DazzDrop</title>\
         <style>body{{margin:0;min-height:100vh;display:grid;place-items:center;\
         background:#FEFFFF;color:#142E34;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;}}\
         .card{{max-width:420px;margin:24px;padding:28px;border-radius:12px;background:#FFFFFF;\
         border:1px solid rgba(218,224,229,0.9);box-shadow:0 8px 24px rgba(20,46,52,0.06);}}\
         .badge{{display:inline-block;padding:4px 10px;border-radius:999px;background:#E2F7F3;\
         color:#007C6D;font-size:12px;font-weight:600;margin-bottom:12px;}}\
         h1{{margin:0 0 8px;font-size:20px;}}p{{margin:0 0 16px;color:#6B707B;line-height:1.5;}}\
         details{{font-size:12px;color:#6B707B;}}code{{font-family:ui-monospace,monospace;}}\
         @media(prefers-color-scheme:dark){{body{{background:#181B1F;color:#ECF4F4;}}\
         .card{{background:#22262C;border-color:rgba(70,78,88,0.6);}}\
         .badge{{background:rgba(0,156,137,0.22);color:#4FD1C5;}}p,details{{color:#9EA8B2;}}}}\
         </style></head><body><main class=\"card\"><span class=\"badge\">DazzDrop</span>\
         <h1>{headline}</h1><p>{detail}</p>\
         <details><summary>Diagnostic code</summary><p><code>{code_str}</code></p></details>\
         </main></body></html>"
    );
    write_html_response(writer, status, &html).await
}

async fn write_json_response<T: Serialize>(
    writer: &mut OwnedWriteHalf,
    status: u16,
    value: &T,
) -> io::Result<()> {
    let body = serde_json::to_vec(value)
        .unwrap_or_else(|_| b"{\"error_code\":\"INTERNAL_ERROR\",\"message\":\"serialization error\",\"retryable\":false}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n",
        status_reason(status),
        body.len()
    );
    writer.write_all(header.as_bytes()).await?;
    writer.write_all(&body).await?;
    writer.flush().await
}

async fn write_core_error_json(writer: &mut OwnedWriteHalf, err: CoreError) -> io::Result<()> {
    let status = map_core_error_to_http_status(err.code);
    write_error_json_with_status(writer, status, err).await
}

async fn write_error_json_with_status(
    writer: &mut OwnedWriteHalf,
    status: u16,
    err: CoreError,
) -> io::Result<()> {
    let body = ControlErrorBody::from(err);
    write_json_response(writer, status, &body).await
}

async fn write_download_response(
    writer: &mut OwnedWriteHalf,
    payload: WebGuestDownloadPayload,
) -> io::Result<()> {
    let mime = sanitize_header_value(&payload.mime_type, "application/octet-stream");
    let disposition = format_content_disposition(&payload.file_name);

    match payload.source {
        WebDownloadSource::InlineBytes(bytes) => {
            let header = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: {mime}\r\n\
                 Content-Length: {}\r\n\
                 Content-Disposition: {disposition}\r\n\
                 Cache-Control: no-store\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 Connection: close\r\n\r\n",
                bytes.len()
            );
            writer.write_all(header.as_bytes()).await?;
            writer.write_all(&bytes).await?;
            writer.flush().await
        }
        WebDownloadSource::FilePath(path) => {
            let mut file = match File::open(&path).await {
                Ok(f) => f,
                Err(err) => {
                    let code = if err.kind() == ErrorKind::NotFound {
                        ErrorCode::StorageItemNotFound
                    } else {
                        ErrorCode::StorageIoError
                    };
                    return write_core_error_json(
                        writer,
                        CoreError::new(
                            code,
                            format!("failed to open download file {}: {err}", path.display()),
                        ),
                    )
                    .await;
                }
            };

            let actual_len = match file.metadata().await {
                Ok(meta) => meta.len(),
                Err(_) => payload.size_bytes,
            };

            let header = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: {mime}\r\n\
                 Content-Length: {actual_len}\r\n\
                 Content-Disposition: {disposition}\r\n\
                 Cache-Control: no-store\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 Connection: close\r\n\r\n"
            );
            writer.write_all(header.as_bytes()).await?;

            let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n]).await?;
            }
            writer.flush().await
        }
    }
}

/// Single file entry inside a [`WebGuestZipDownloadPayload`].
#[derive(Debug, Clone)]
pub struct WebGuestZipEntry {
    pub archive_path: String,
    pub size_bytes: u64,
    pub expected_sha256: Option<String>,
    pub source: WebDownloadSource,
}

/// Multi-file or folder batch streamed as a single uncompressed ZIP STORE archive.
#[derive(Debug, Clone)]
pub struct WebGuestZipDownloadPayload {
    pub archive_name: String,
    pub entries: Vec<WebGuestZipEntry>,
}

async fn write_http_chunk(writer: &mut OwnedWriteHalf, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let prefix = format!("{:x}\r\n", data.len());
    writer.write_all(prefix.as_bytes()).await?;
    writer.write_all(data).await?;
    writer.write_all(b"\r\n").await
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    crc = !crc;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

async fn write_zip_store_download_response(
    writer: &mut OwnedWriteHalf,
    payload: WebGuestZipDownloadPayload,
) -> io::Result<()> {
    let disposition = format_content_disposition(&payload.archive_name);
    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: application/zip\r\n\
         Transfer-Encoding: chunked\r\n\
         Content-Disposition: {disposition}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n"
    );
    writer.write_all(header.as_bytes()).await?;

    struct CentralEntry {
        name: Vec<u8>,
        crc32: u32,
        size: u32,
        local_header_offset: u32,
    }

    let mut central: Vec<CentralEntry> = Vec::with_capacity(payload.entries.len());
    let mut archive_offset: u64 = 0;

    for entry in payload.entries {
        let name_bytes = entry.archive_path.as_bytes().to_vec();
        let name_len = u16::try_from(name_bytes.len()).unwrap_or(u16::MAX);
        let local_offset = u32::try_from(archive_offset).unwrap_or(u32::MAX);

        // Local file header (30 bytes + name): version 2.0, UTF-8 + data descriptor (0x0808), method 0 (STORE).
        let mut lfh = Vec::with_capacity(30 + name_bytes.len());
        lfh.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        lfh.extend_from_slice(&20u16.to_le_bytes());
        lfh.extend_from_slice(&0x0808u16.to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes());
        lfh.extend_from_slice(&0u32.to_le_bytes()); // crc32 in data descriptor
        lfh.extend_from_slice(&0u32.to_le_bytes()); // compressed size in data descriptor
        lfh.extend_from_slice(&0u32.to_le_bytes()); // uncompressed size in data descriptor
        lfh.extend_from_slice(&name_len.to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes());
        lfh.extend_from_slice(&name_bytes[..usize::from(name_len)]);
        write_http_chunk(writer, &lfh).await?;
        archive_offset += lfh.len() as u64;

        let mut crc: u32 = 0;
        let mut written: u64 = 0;
        let mut sha = Sha256Hasher::new();

        match entry.source {
            WebDownloadSource::InlineBytes(bytes) => {
                crc = crc32_update(crc, &bytes);
                sha.update(&bytes);
                written = bytes.len() as u64;
                write_http_chunk(writer, &bytes).await?;
                archive_offset += written;
            }
            WebDownloadSource::FilePath(path) => {
                let mut file = File::open(&path).await?;
                let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
                loop {
                    let n = file.read(&mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    let slice = &buf[..n];
                    crc = crc32_update(crc, slice);
                    sha.update(slice);
                    written += n as u64;
                    write_http_chunk(writer, slice).await?;
                    archive_offset += n as u64;
                }
            }
        }

        if let Some(ref expected) = entry.expected_sha256 {
            let actual = sha.finalize_hex();
            if !actual.eq_ignore_ascii_case(expected) {
                // Abort stream immediately without writing central directory/EOCD so
                // no corrupt archive is delivered (`specs/clients/web.md`, Issue #9).
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "INTEGRITY_HASH_MISMATCH while streaming zip entry",
                ));
            }
        }

        let size_u32 = u32::try_from(written).unwrap_or(u32::MAX);
        // 16-byte Data Descriptor (PK\x07\x08 + crc32 + comp_size + uncomp_size)
        let mut dd = Vec::with_capacity(16);
        dd.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
        dd.extend_from_slice(&crc.to_le_bytes());
        dd.extend_from_slice(&size_u32.to_le_bytes());
        dd.extend_from_slice(&size_u32.to_le_bytes());
        write_http_chunk(writer, &dd).await?;
        archive_offset += dd.len() as u64;

        central.push(CentralEntry {
            name: name_bytes[..usize::from(name_len)].to_vec(),
            crc32: crc,
            size: size_u32,
            local_header_offset: local_offset,
        });
    }

    let cd_offset = u32::try_from(archive_offset).unwrap_or(u32::MAX);
    let mut cd_bytes = Vec::new();
    for entry in &central {
        let name_len = u16::try_from(entry.name.len()).unwrap_or(u16::MAX);
        cd_bytes.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd_bytes.extend_from_slice(&20u16.to_le_bytes()); // version made by
        cd_bytes.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd_bytes.extend_from_slice(&0x0808u16.to_le_bytes()); // UTF-8 + data descriptor
        cd_bytes.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        cd_bytes.extend_from_slice(&0u16.to_le_bytes());
        cd_bytes.extend_from_slice(&0u16.to_le_bytes());
        cd_bytes.extend_from_slice(&entry.crc32.to_le_bytes());
        cd_bytes.extend_from_slice(&entry.size.to_le_bytes());
        cd_bytes.extend_from_slice(&entry.size.to_le_bytes());
        cd_bytes.extend_from_slice(&name_len.to_le_bytes());
        cd_bytes.extend_from_slice(&0u16.to_le_bytes());
        cd_bytes.extend_from_slice(&0u16.to_le_bytes());
        cd_bytes.extend_from_slice(&0u16.to_le_bytes());
        cd_bytes.extend_from_slice(&0u16.to_le_bytes());
        cd_bytes.extend_from_slice(&0u32.to_le_bytes());
        cd_bytes.extend_from_slice(&entry.local_header_offset.to_le_bytes());
        cd_bytes.extend_from_slice(&entry.name);
    }

    let cd_size = u32::try_from(cd_bytes.len()).unwrap_or(u32::MAX);
    let entry_count = u16::try_from(central.len()).unwrap_or(u16::MAX);
    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&entry_count.to_le_bytes());
    eocd.extend_from_slice(&entry_count.to_le_bytes());
    eocd.extend_from_slice(&cd_size.to_le_bytes());
    eocd.extend_from_slice(&cd_offset.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());

    write_http_chunk(writer, &cd_bytes).await?;
    write_http_chunk(writer, &eocd).await?;
    writer.write_all(b"0\r\n\r\n").await?;
    writer.flush().await
}

async fn stream_sse_events(
    mut reader: BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    mut rx: mpsc::UnboundedReceiver<WebGuestEvent>,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    let headers = "HTTP/1.1 200 OK\r\n\
                   Content-Type: text/event-stream; charset=utf-8\r\n\
                   Cache-Control: no-store, no-cache\r\n\
                   Connection: keep-alive\r\n\
                   X-Accel-Buffering: no\r\n\
                   Referrer-Policy: no-referrer\r\n\
                   X-Content-Type-Options: nosniff\r\n\r\n\
                   : connected\n\n";
    if writer.write_all(headers.as_bytes()).await.is_err() || writer.flush().await.is_err() {
        return;
    }

    let mut keepalive = tokio::time::interval(SSE_KEEPALIVE_INTERVAL);
    keepalive.tick().await;
    let mut eof_probe = [0u8; 16];

    loop {
        tokio::select! {
            biased;
            _ = wait_for_shutdown(shutdown_rx) => {
                break;
            }
            read_res = reader.read(&mut eof_probe) => {
                match read_res {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            maybe_ev = rx.recv() => {
                let Some(ev) = maybe_ev else {
                    break;
                };
                let kind = sanitize_sse_field(&ev.kind);
                let data = serde_json::to_string(&ev.payload).unwrap_or_else(|_| "{}".to_owned());
                let frame = if kind.is_empty() {
                    format!("data: {data}\n\n")
                } else {
                    format!("event: {kind}\ndata: {data}\n\n")
                };
                if writer.write_all(frame.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
            _ = keepalive.tick() => {
                if writer.write_all(b": keepalive\n\n").await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Encoding, Escaping & Sanitization Helpers
// -----------------------------------------------------------------------------

fn percent_decode_segment(input: &str) -> CoreResult<String> {
    let decoded = percent_decode_raw(input, false)?;
    if decoded.contains('/') || decoded.contains('\\') || decoded.contains('\0') {
        return Err(CoreError::new(
            ErrorCode::PathTraversalRejected,
            "path segment contains forbidden separator or null byte",
        ));
    }
    Ok(decoded)
}

fn percent_decode_query(input: &str) -> CoreResult<String> {
    percent_decode_raw(input, true)
}

fn percent_decode_raw(input: &str, plus_as_space: bool) -> CoreResult<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        "truncated percent-encoding in URL",
                    ));
                }
                let hi = hex_val(bytes[i + 1]).ok_or_else(|| {
                    CoreError::new(ErrorCode::InvalidArgument, "invalid percent-encoding hex")
                })?;
                let lo = hex_val(bytes[i + 2]).ok_or_else(|| {
                    CoreError::new(ErrorCode::InvalidArgument, "invalid percent-encoding hex")
                })?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' if plus_as_space => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            "percent-decoded URL component is not valid UTF-8",
        )
    })
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn sanitize_header_value(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c >= ' ' && c != '\x7f' && c != '\r' && c != '\n')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn sanitize_sse_field(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect()
}

fn format_content_disposition(file_name: &str) -> String {
    let cleaned_name = file_name
        .trim()
        .trim_matches(|c| c == '/' || c == '\\')
        .replace(['\r', '\n', '\0'], "");
    let effective = if cleaned_name.is_empty() {
        "download"
    } else {
        cleaned_name.as_str()
    };

    let ascii_fallback: String = effective
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ascii_fallback = if ascii_fallback.trim().is_empty() {
        "download".to_owned()
    } else {
        ascii_fallback
    };

    let mut rfc5987 = String::with_capacity(effective.len() * 2);
    for &b in effective.as_bytes() {
        let is_attr_char = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            );
        if is_attr_char {
            rfc5987.push(b as char);
        } else {
            rfc5987.push_str(&format!("%{b:02X}"));
        }
    }

    format!("attachment; filename=\"{ascii_fallback}\"; filename*=UTF-8''{rfc5987}")
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

// -----------------------------------------------------------------------------
// Embedded Single-File Variant D Emerald Teal Guest UI
// -----------------------------------------------------------------------------

const EMBEDDED_WEB_GUEST_HTML: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="referrer" content="no-referrer">
  <title>DazzDrop</title>
  <style>
    :root {
      --brand-primary: #009C89;
      --brand-accent: #007C6D;
      --brand-tint: #E2F7F3;
      --ink-primary: #142E34;
      --ink-muted: #6B707B;
      --surface-stage: #FEFFFF;
      --surface-paper: #FFFFFF;
      --surface-soft: #F1F3F6;
      --border-subtle: rgba(218, 224, 229, 0.9);
      --status-success: #109E70;
      --status-warning: #D98213;
      --status-warning-tint: #FFF6E8;
      --status-danger: #9D2F22;
      --status-danger-tint: #FFEEE9;
      --radius-card: 12px;
      --radius-control: 8px;
      --radius-pill: 999px;
      --shadow-card: 0 8px 24px rgba(20, 46, 52, 0.06);
    }
    @media (prefers-color-scheme: dark) {
      :root {
        --brand-tint: rgba(0, 156, 137, 0.22);
        --ink-primary: #ECF4F4;
        --ink-muted: #9EA8B2;
        --surface-stage: #181B1F;
        --surface-paper: #22262C;
        --surface-soft: #2A2F36;
        --border-subtle: rgba(70, 78, 88, 0.6);
        --status-warning-tint: rgba(217, 130, 19, 0.2);
        --status-danger-tint: rgba(157, 47, 34, 0.24);
        --shadow-card: 0 8px 24px rgba(0, 0, 0, 0.35);
      }
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      min-height: 100vh;
      background: var(--surface-stage);
      color: var(--ink-primary);
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
      -webkit-font-smoothing: antialiased;
    }
    .topbar {
      position: sticky;
      top: 0;
      z-index: 20;
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      gap: 10px 16px;
      padding: 12px 20px;
      background: var(--surface-paper);
      border-bottom: 1px solid var(--border-subtle);
    }
    .brand-group {
      display: flex;
      align-items: center;
      gap: 10px;
      min-width: 0;
    }
    .brand-mark {
      width: 30px;
      height: 30px;
      border-radius: 9px;
      background: linear-gradient(135deg, var(--brand-primary), var(--brand-accent));
      display: grid;
      place-items: center;
      color: #FFFFFF;
      font-weight: 700;
      font-size: 15px;
      flex-shrink: 0;
    }
    .host-title {
      font-weight: 650;
      font-size: 15px;
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .meta-pills {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      gap: 8px;
    }
    .pill {
      display: inline-flex;
      align-items: center;
      gap: 6px;
      padding: 4px 10px;
      border-radius: var(--radius-pill);
      font-size: 12px;
      font-weight: 600;
      background: var(--brand-tint);
      color: var(--brand-accent);
      border: none;
      cursor: default;
    }
    @media (prefers-color-scheme: dark) {
      .pill { color: #5BE3D1; }
    }
    .pill-clickable { cursor: pointer; }
    .pill-muted {
      background: var(--surface-soft);
      color: var(--ink-muted);
    }
    .dot {
      width: 7px;
      height: 7px;
      border-radius: 50%;
      background: var(--brand-primary);
    }
    .security-note {
      background: var(--brand-tint);
      color: var(--ink-primary);
      padding: 10px 20px;
      font-size: 13px;
      border-bottom: 1px solid var(--border-subtle);
    }
    .container {
      max-width: 980px;
      margin: 24px auto 48px;
      padding: 0 18px;
    }
    .card {
      background: var(--surface-paper);
      border: 1px solid var(--border-subtle);
      border-radius: var(--radius-card);
      box-shadow: var(--shadow-card);
      padding: 22px;
    }
    .center-card {
      max-width: 460px;
      margin: 48px auto;
      text-align: center;
    }
    .pulse-ring {
      width: 54px;
      height: 54px;
      margin: 0 auto 16px;
      border-radius: 50%;
      background: var(--brand-tint);
      display: grid;
      place-items: center;
      color: var(--brand-primary);
      font-size: 24px;
      animation: pulse 1.8s ease-in-out infinite;
    }
    @keyframes pulse {
      0%, 100% { transform: scale(1); opacity: 1; }
      50% { transform: scale(1.06); opacity: 0.78; }
    }
    h1, h2 { margin: 0 0 8px; }
    h1 { font-size: 20px; font-weight: 650; }
    h2 { font-size: 16px; font-weight: 650; }
    p.muted { margin: 0 0 16px; color: var(--ink-muted); font-size: 14px; line-height: 1.5; }
    .btn {
      display: inline-flex;
      align-items: center;
      justify-content: center;
      gap: 6px;
      padding: 9px 14px;
      border-radius: var(--radius-control);
      border: 1px solid transparent;
      font-size: 13px;
      font-weight: 600;
      cursor: pointer;
      transition: background 120ms ease, border-color 120ms ease, opacity 120ms ease;
    }
    .btn:disabled { opacity: 0.55; cursor: not-allowed; }
    .btn-primary {
      background: var(--brand-primary);
      color: #FFFFFF;
    }
    .btn-primary:hover:not(:disabled) { background: var(--brand-accent); }
    .btn-secondary {
      background: var(--surface-soft);
      color: var(--ink-primary);
      border-color: var(--border-subtle);
    }
    .btn-danger {
      background: var(--status-danger-tint);
      color: var(--status-danger);
      border-color: transparent;
    }
    .workspace-grid {
      display: grid;
      grid-template-columns: 1fr;
      gap: 18px;
    }
    .workspace-grid.dual {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
    .mobile-tabs {
      display: none;
      gap: 8px;
      margin-bottom: 14px;
      background: var(--surface-soft);
      padding: 4px;
      border-radius: var(--radius-control);
    }
    .mobile-tabs button {
      flex: 1;
      border: none;
      border-radius: 6px;
      padding: 8px 12px;
      font-size: 13px;
      font-weight: 600;
      background: transparent;
      color: var(--ink-muted);
      cursor: pointer;
    }
    .mobile-tabs button.active {
      background: var(--surface-paper);
      color: var(--brand-primary);
      box-shadow: 0 1px 3px rgba(0, 0, 0, 0.08);
    }
    @media (max-width: 720px) {
      .workspace-grid.dual { grid-template-columns: 1fr; }
      .mobile-tabs.visible { display: flex; }
      .panel-mobile-hidden { display: none !important; }
    }
    .dropzone {
      border: 2px dashed var(--border-subtle);
      border-radius: var(--radius-card);
      padding: 26px 18px;
      text-align: center;
      background: var(--surface-stage);
      transition: border-color 140ms ease, background 140ms ease;
      cursor: pointer;
    }
    .dropzone.dragover {
      border-color: var(--brand-primary);
      background: var(--brand-tint);
    }
    .text-composer {
      margin-top: 14px;
      display: flex;
      flex-direction: column;
      gap: 8px;
    }
    textarea {
      width: 100%;
      min-height: 76px;
      resize: vertical;
      border-radius: var(--radius-control);
      border: 1px solid var(--border-subtle);
      background: var(--surface-stage);
      color: var(--ink-primary);
      padding: 10px 12px;
      font: inherit;
      font-size: 14px;
    }
    .row-end { display: flex; justify-content: flex-end; gap: 8px; }
    .list { display: flex; flex-direction: column; gap: 10px; margin-top: 14px; }
    .transfer-card {
      border: 1px solid var(--border-subtle);
      border-radius: var(--radius-control);
      padding: 12px;
      background: var(--surface-stage);
    }
    .transfer-head {
      display: flex;
      justify-content: space-between;
      align-items: center;
      gap: 8px;
      margin-bottom: 8px;
    }
    .state-tag {
      font-size: 11px;
      font-weight: 650;
      padding: 2px 8px;
      border-radius: var(--radius-pill);
      background: var(--brand-tint);
      color: var(--brand-accent);
    }
    .state-tag.danger {
      background: var(--status-danger-tint);
      color: var(--status-danger);
    }
    .progress-track {
      height: 6px;
      border-radius: var(--radius-pill);
      background: var(--surface-soft);
      overflow: hidden;
      margin: 8px 0;
    }
    .progress-fill {
      height: 100%;
      background: var(--brand-primary);
      transition: width 120ms linear;
    }
    .item-row {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 10px;
      padding: 8px 0;
      border-top: 1px solid var(--border-subtle);
    }
    .item-row:first-of-type { border-top: none; }
    .item-meta { min-width: 0; }
    .item-name {
      font-size: 13px;
      font-weight: 600;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .item-sub { font-size: 12px; color: var(--ink-muted); }
    .inline-text-box {
      margin-top: 6px;
      padding: 8px 10px;
      border-radius: 6px;
      background: var(--surface-soft);
      font-size: 13px;
      white-space: pre-wrap;
      word-break: break-word;
    }
    .banner {
      margin-bottom: 14px;
      padding: 10px 14px;
      border-radius: var(--radius-control);
      font-size: 13px;
      background: var(--status-danger-tint);
      color: var(--status-danger);
    }
    .hidden { display: none !important; }
    details.diag { margin-top: 14px; font-size: 12px; color: var(--ink-muted); text-align: left; }
  </style>
</head>
<body>
  <header class="topbar">
    <div class="brand-group">
      <div class="brand-mark" aria-hidden="true">O</div>
      <div class="host-title" id="hostName">DazzDrop</div>
    </div>
    <div class="meta-pills">
      <span class="pill"><span class="dot"></span>Local Network Direct</span>
      <button type="button" class="pill pill-clickable" id="securityBadge">Encrypted · Temporary Session</button>
      <span class="pill pill-muted" id="expiryLabel"></span>
      <button type="button" class="btn btn-danger hidden" id="disconnectBtn">Disconnect</button>
    </div>
  </header>
  <div class="security-note hidden" id="securityNote">
    Items move directly between this browser and the host device on your local network. Nothing is stored in the cloud, and closing this page ends the session.
  </div>

  <main class="container">
    <div class="banner hidden" id="errorBanner" role="alert"></div>

    <section class="card center-card" id="waitingSection">
      <div class="pulse-ring" aria-hidden="true">&#8644;</div>
      <h1 id="waitingTitle">Connecting to host...</h1>
      <p class="muted" id="waitingDesc">Waiting for the host device to approve this temporary connection.</p>
      <button type="button" class="btn btn-secondary" id="cancelConnectBtn">Cancel</button>
    </section>

    <section class="hidden" id="workspaceSection">
      <div class="mobile-tabs" id="mobileTabs">
        <button type="button" class="active" data-tab="send" id="tabSendBtn">Send</button>
        <button type="button" data-tab="receive" id="tabReceiveBtn">Receive</button>
      </div>
      <div class="workspace-grid" id="workspaceGrid">
        <div class="card hidden" id="sendPanel">
          <h2>Send to Host</h2>
          <p class="muted">Drop files here or pick from your device, or send plain text and links.</p>
          <div class="dropzone" id="dropzone" tabindex="0" role="button" aria-label="Select files to send">
            <p class="muted" style="margin-bottom:10px;">Drag and drop files here</p>
            <button type="button" class="btn btn-primary" id="browseBtn">Select Files</button>
            <input type="file" id="fileInput" multiple class="hidden">
          </div>
          <div class="text-composer">
            <textarea id="textInput" placeholder="Paste text or a link to send..."></textarea>
            <div class="row-end">
              <button type="button" class="btn btn-primary" id="sendTextBtn">Send Text</button>
            </div>
          </div>
          <div class="list" id="outgoingList"></div>
        </div>

        <div class="card hidden" id="receivePanel">
          <h2>Receive from Host</h2>
          <p class="muted">Files, text, and links shared by the host appear here in real time.</p>
          <div class="list" id="incomingList">
            <p class="muted" id="incomingEmpty">Waiting for items from the host...</p>
          </div>
        </div>
      </div>
    </section>

    <section class="card center-card hidden" id="terminalSection">
      <h1 id="terminalTitle">Session Ended</h1>
      <p class="muted" id="terminalDesc">This temporary connection has closed. Scan a new QR code from the host device to reconnect.</p>
      <details class="diag hidden" id="diagDetails">
        <summary>Diagnostic code</summary>
        <p><code id="diagCode"></code></p>
      </details>
    </section>
  </main>

  <script>
    (function () {
      "use strict";

      // 1. Read client-only secret from URL fragment (#k=...) and immediately strip the hash.
      var rawHash = window.location.hash || "";
      var hashParams = new URLSearchParams(rawHash.charAt(0) === "#" ? rawHash.slice(1) : rawHash);
      var sessionSecret = hashParams.get("k") || "";
      if (rawHash || window.location.search) {
        try {
          history.replaceState(null, "", location.pathname);
        } catch (_) {}
      }

      var pathParts = location.pathname.replace(/^\/+/, "").split("/");
      var sessionToken = pathParts.length >= 2 && pathParts[0] === "s" ? decodeURIComponent(pathParts[1]) : "";
      var apiBase = "/api/web/v1/sessions/" + encodeURIComponent(sessionToken);

      var state = {
        mode: "bidirectional",
        sessionState: "active",
        hostDisplayName: "DazzDrop",
        expiresAt: 0,
        guestAuthToken: "",
        transfers: [],
        activeUploads: 0,
        disconnected: false,
        sseAbort: null,
        activeTab: "send"
      };

      var el = {
        hostName: document.getElementById("hostName"),
        securityBadge: document.getElementById("securityBadge"),
        securityNote: document.getElementById("securityNote"),
        expiryLabel: document.getElementById("expiryLabel"),
        disconnectBtn: document.getElementById("disconnectBtn"),
        errorBanner: document.getElementById("errorBanner"),
        waitingSection: document.getElementById("waitingSection"),
        waitingTitle: document.getElementById("waitingTitle"),
        waitingDesc: document.getElementById("waitingDesc"),
        cancelConnectBtn: document.getElementById("cancelConnectBtn"),
        workspaceSection: document.getElementById("workspaceSection"),
        workspaceGrid: document.getElementById("workspaceGrid"),
        mobileTabs: document.getElementById("mobileTabs"),
        tabSendBtn: document.getElementById("tabSendBtn"),
        tabReceiveBtn: document.getElementById("tabReceiveBtn"),
        sendPanel: document.getElementById("sendPanel"),
        receivePanel: document.getElementById("receivePanel"),
        dropzone: document.getElementById("dropzone"),
        browseBtn: document.getElementById("browseBtn"),
        fileInput: document.getElementById("fileInput"),
        textInput: document.getElementById("textInput"),
        sendTextBtn: document.getElementById("sendTextBtn"),
        outgoingList: document.getElementById("outgoingList"),
        incomingList: document.getElementById("incomingList"),
        terminalSection: document.getElementById("terminalSection"),
        terminalTitle: document.getElementById("terminalTitle"),
        terminalDesc: document.getElementById("terminalDesc"),
        diagDetails: document.getElementById("diagDetails"),
        diagCode: document.getElementById("diagCode")
      };

      // Pure-JS UTF-8 encoder fallback
      function utf8Bytes(str) {
        if (typeof TextEncoder !== "undefined") {
          return new TextEncoder().encode(str);
        }
        var out = [];
        for (var i = 0; i < str.length; i++) {
          var c = str.charCodeAt(i);
          if (c < 0x80) {
            out.push(c);
          } else if (c < 0x800) {
            out.push(0xc0 | (c >> 6), 0x80 | (c & 0x3f));
          } else if (c >= 0xd800 && c <= 0xdbff && i + 1 < str.length) {
            var next = str.charCodeAt(++i);
            var cp = 0x10000 + (((c & 0x3ff) << 10) | (next & 0x3ff));
            out.push(0xf0 | (cp >> 18), 0x80 | ((cp >> 12) & 0x3f), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
          } else {
            out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f));
          }
        }
        return new Uint8Array(out);
      }

      // Pure-JS FIPS 180-4 SHA-256 fallback for plain-HTTP LAN origins where crypto.subtle is unavailable
      function sha256Fallback(bytes) {
        var K = [
          0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
          0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
          0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
          0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
          0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
          0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
          0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
          0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2
        ];
        var H = [
          0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,
          0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19
        ];
        var len = bytes.length;
        var paddedLen = (((len + 9) + 63) >> 6) << 6;
        var padded = new Uint8Array(paddedLen);
        padded.set(bytes);
        padded[len] = 0x80;
        var view = new DataView(padded.buffer);
        var bitHi = Math.floor(len / 0x20000000);
        var bitLo = (len << 3) >>> 0;
        view.setUint32(paddedLen - 8, bitHi, false);
        view.setUint32(paddedLen - 4, bitLo, false);

        var w = new Int32Array(64);
        function rotr(x, n) { return (x >>> n) | (x << (32 - n)); }

        for (var offset = 0; offset < paddedLen; offset += 64) {
          for (var i = 0; i < 16; i++) {
            w[i] = view.getUint32(offset + i * 4, false) | 0;
          }
          for (var j = 16; j < 64; j++) {
            var s0 = rotr(w[j - 15], 7) ^ rotr(w[j - 15], 18) ^ (w[j - 15] >>> 3);
            var s1 = rotr(w[j - 2], 17) ^ rotr(w[j - 2], 19) ^ (w[j - 2] >>> 10);
            w[j] = (w[j - 16] + s0 + w[j - 7] + s1) | 0;
          }
          var a = H[0], b = H[1], c = H[2], d = H[3];
          var e = H[4], f = H[5], g = H[6], h = H[7];
          for (var r = 0; r < 64; r++) {
            var S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
            var ch = (e & f) ^ (~e & g);
            var temp1 = (h + S1 + ch + K[r] + w[r]) | 0;
            var S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
            var maj = (a & b) ^ (a & c) ^ (b & c);
            var temp2 = (S0 + maj) | 0;
            h = g; g = f; f = e; e = (d + temp1) | 0;
            d = c; c = b; b = a; a = (temp1 + temp2) | 0;
          }
          H[0] = (H[0] + a) | 0; H[1] = (H[1] + b) | 0;
          H[2] = (H[2] + c) | 0; H[3] = (H[3] + d) | 0;
          H[4] = (H[4] + e) | 0; H[5] = (H[5] + f) | 0;
          H[6] = (H[6] + g) | 0; H[7] = (H[7] + h) | 0;
        }
        var hex = "";
        for (var k = 0; k < 8; k++) {
          hex += ((H[k] >>> 0).toString(16)).padStart(8, "0");
        }
        return hex;
      }

      async function sha256Hex(text) {
        var bytes = utf8Bytes(text);
        if (typeof crypto !== "undefined" && crypto.subtle && typeof crypto.subtle.digest === "function") {
          try {
            var digest = await crypto.subtle.digest("SHA-256", bytes);
            var arr = new Uint8Array(digest);
            var out = "";
            for (var i = 0; i < arr.length; i++) {
              out += arr[i].toString(16).padStart(2, "0");
            }
            return out;
          } catch (_) {}
        }
        return sha256Fallback(bytes);
      }

      function randomHex(byteLen) {
        var buf = new Uint8Array(byteLen);
        if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
          crypto.getRandomValues(buf);
        } else {
          for (var i = 0; i < byteLen; i++) buf[i] = Math.floor(Math.random() * 256);
        }
        var out = "";
        for (var j = 0; j < buf.length; j++) out += buf[j].toString(16).padStart(2, "0");
        return out;
      }

      function formatBytes(n) {
        if (!Number.isFinite(n) || n < 0) return "0 B";
        var units = ["B", "KB", "MB", "GB"];
        var idx = 0;
        var val = n;
        while (val >= 1024 && idx < units.length - 1) {
          val /= 1024;
          idx++;
        }
        return (idx === 0 ? val : val.toFixed(1)) + " " + units[idx];
      }

      function showBanner(msg) {
        if (!msg) {
          el.errorBanner.classList.add("hidden");
          el.errorBanner.textContent = "";
          return;
        }
        el.errorBanner.textContent = msg;
        el.errorBanner.classList.remove("hidden");
      }

      function clearSecrets() {
        sessionSecret = "";
        state.guestAuthToken = "";
        if (state.sseAbort) {
          try { state.sseAbort.abort(); } catch (_) {}
          state.sseAbort = null;
        }
      }

      function showTerminal(title, desc, code) {
        state.disconnected = true;
        clearSecrets();
        el.waitingSection.classList.add("hidden");
        el.workspaceSection.classList.add("hidden");
        el.disconnectBtn.classList.add("hidden");
        el.terminalTitle.textContent = title;
        el.terminalDesc.textContent = desc;
        if (code) {
          el.diagCode.textContent = code;
          el.diagDetails.classList.remove("hidden");
        } else {
          el.diagDetails.classList.add("hidden");
        }
        el.terminalSection.classList.remove("hidden");
      }

      function updateModeLayout() {
        var canSend = state.mode === "receive_from_web" || state.mode === "bidirectional";
        var canRecv = state.mode === "send_to_web" || state.mode === "bidirectional";
        el.sendPanel.classList.toggle("hidden", !canSend);
        el.receivePanel.classList.toggle("hidden", !canRecv);
        var dual = canSend && canRecv;
        el.workspaceGrid.classList.toggle("dual", dual);
        el.mobileTabs.classList.toggle("visible", dual);
        if (dual) {
          el.sendPanel.classList.toggle("panel-mobile-hidden", state.activeTab !== "send");
          el.receivePanel.classList.toggle("panel-mobile-hidden", state.activeTab !== "receive");
          el.tabSendBtn.classList.toggle("active", state.activeTab === "send");
          el.tabReceiveBtn.classList.toggle("active", state.activeTab === "receive");
        } else {
          el.sendPanel.classList.remove("panel-mobile-hidden");
          el.receivePanel.classList.remove("panel-mobile-hidden");
        }
      }

      function enterPaired() {
        state.sessionState = "paired";
        el.waitingSection.classList.add("hidden");
        el.terminalSection.classList.add("hidden");
        el.workspaceSection.classList.remove("hidden");
        el.disconnectBtn.classList.remove("hidden");
        updateModeLayout();
        refreshTransfers();
      }

      function renderTransfers() {
        el.outgoingList.innerHTML = "";
        el.incomingList.innerHTML = "";
        var incomingCount = 0;

        state.transfers.forEach(function (tr) {
          // From the host perspective: incoming = guest uploaded to host; outgoing = host sent to guest.
          var isFromGuest = tr.direction === "incoming";
          var targetList = isFromGuest ? el.outgoingList : el.incomingList;
          if (!isFromGuest) incomingCount++;

          var card = document.createElement("div");
          card.className = "transfer-card";

          var head = document.createElement("div");
          head.className = "transfer-head";
          var title = document.createElement("strong");
          title.style.fontSize = "13px";
          title.textContent = (tr.items ? tr.items.length : 0) + " item(s) · " + formatBytes(tr.total_bytes || 0);
          var tag = document.createElement("span");
          tag.className = "state-tag" + (tr.state === "failed" || tr.state === "rejected" || tr.state === "cancelled" ? " danger" : "");
          tag.textContent = friendlyState(tr.state);
          head.appendChild(title);
          head.appendChild(tag);
          card.appendChild(head);

          var pct = tr.total_bytes > 0 ? Math.min(100, Math.round((tr.bytes_transferred * 100) / tr.total_bytes)) : (tr.state === "completed" ? 100 : 0);
          var track = document.createElement("div");
          track.className = "progress-track";
          var fill = document.createElement("div");
          fill.className = "progress-fill";
          fill.style.width = pct + "%";
          track.appendChild(fill);
          card.appendChild(track);

          (tr.items || []).forEach(function (item) {
            var row = document.createElement("div");
            row.className = "item-row";

            var meta = document.createElement("div");
            meta.className = "item-meta";
            var nameEl = document.createElement("div");
            nameEl.className = "item-name";
            nameEl.textContent = item.name;
            var subEl = document.createElement("div");
            subEl.className = "item-sub";
            subEl.textContent = formatBytes(item.size_bytes || 0);
            meta.appendChild(nameEl);
            meta.appendChild(subEl);

            if ((item.kind === "text" || item.kind === "link") && item.inline_text) {
              var box = document.createElement("div");
              box.className = "inline-text-box";
              box.textContent = item.inline_text;
              meta.appendChild(box);
            }
            row.appendChild(meta);

            var actions = document.createElement("div");
            actions.style.display = "flex";
            actions.style.gap = "6px";
            if (!isFromGuest) {
              if (item.kind === "text" && item.inline_text) {
                var copyBtn = document.createElement("button");
                copyBtn.type = "button";
                copyBtn.className = "btn btn-secondary";
                copyBtn.textContent = "Copy";
                copyBtn.onclick = function () { copyText(item.inline_text, copyBtn); };
                actions.appendChild(copyBtn);
              } else if (item.kind === "link" && item.inline_text) {
                var copyLinkBtn = document.createElement("button");
                copyLinkBtn.type = "button";
                copyLinkBtn.className = "btn btn-secondary";
                copyLinkBtn.textContent = "Copy";
                copyLinkBtn.onclick = function () { copyText(item.inline_text, copyLinkBtn); };
                actions.appendChild(copyLinkBtn);
                if (/^https?:\/\//i.test(item.inline_text)) {
                  var openA = document.createElement("a");
                  openA.className = "btn btn-primary";
                  openA.textContent = "Open";
                  openA.href = item.inline_text;
                  openA.target = "_blank";
                  openA.rel = "noopener noreferrer";
                  actions.appendChild(openA);
                }
              } else if (item.kind === "file") {
                var dlBtn = document.createElement("button");
                dlBtn.type = "button";
                dlBtn.className = "btn btn-primary";
                dlBtn.textContent = "Download";
                dlBtn.onclick = function () { downloadItem(tr.transfer_id, item.item_id, item.name); };
                actions.appendChild(dlBtn);
              }
            }
            row.appendChild(actions);
            card.appendChild(row);
          });

          if (tr.direction === "outgoing") {
            var fileCount = (tr.items || []).filter(function (it) { return it.kind === "file"; }).length;
            if (fileCount >= 2) {
              var zipWrap = document.createElement("div");
              zipWrap.className = "row-end";
              zipWrap.style.marginTop = "8px";
              var zipBtn = document.createElement("button");
              zipBtn.type = "button";
              zipBtn.className = "btn btn-primary";
              zipBtn.textContent = "Download all (.zip)";
              zipBtn.onclick = function () { downloadTransferZip(tr.transfer_id); };
              zipWrap.appendChild(zipBtn);
              card.appendChild(zipWrap);
            }
          }

          if (tr.state === "offering" || tr.state === "waiting_acceptance" || tr.state === "transferring" || tr.state === "verifying") {
            var cancelWrap = document.createElement("div");
            cancelWrap.className = "row-end";
            cancelWrap.style.marginTop = "8px";
            var cancelBtn = document.createElement("button");
            cancelBtn.type = "button";
            cancelBtn.className = "btn btn-secondary";
            cancelBtn.textContent = "Cancel";
            cancelBtn.onclick = function () { cancelTransfer(tr.transfer_id); };
            cancelWrap.appendChild(cancelBtn);
            card.appendChild(cancelWrap);
          }

          targetList.appendChild(card);
        });

        if (incomingCount === 0) {
          var emptyP = document.createElement("p");
          emptyP.className = "muted";
          emptyP.textContent = "Waiting for items from the host...";
          el.incomingList.appendChild(emptyP);
        }
      }

      function friendlyState(s) {
        switch (s) {
          case "waiting_acceptance": return "Waiting confirmation";
          case "offering": return "Preparing";
          case "transferring": return "Transferring";
          case "verifying": return "Verifying";
          case "completed": return "Completed";
          case "rejected": return "Declined";
          case "cancelled": return "Cancelled";
          case "failed": return "Failed";
          case "expired": return "Expired";
          default: return s || "";
        }
      }

      function copyText(text, btn) {
        if (navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(text).then(function () {
            var orig = btn.textContent;
            btn.textContent = "Copied";
            setTimeout(function () { btn.textContent = orig; }, 1200);
          }).catch(function () {});
        }
      }

      async function apiFetch(path, opts) {
        opts = opts || {};
        var headers = Object.assign({}, opts.headers || {});
        if (state.guestAuthToken) {
          headers["Authorization"] = "Bearer " + state.guestAuthToken;
        }
        var res = await fetch(apiBase + path, Object.assign({}, opts, { headers: headers }));
        if (!res.ok) {
          var errBody = null;
          try { errBody = await res.json(); } catch (_) {}
          var e = new Error((errBody && errBody.message) || ("Request failed (" + res.status + ")"));
          e.status = res.status;
          e.code = errBody && errBody.error_code;
          throw e;
        }
        return res;
      }

      async function refreshTransfers() {
        if (!state.guestAuthToken || state.disconnected) return;
        try {
          var res = await apiFetch("/transfers");
          state.transfers = await res.json();
          renderTransfers();
        } catch (err) {
          if (err.code === "TIMEOUT_WEB_SESSION_EXPIRED") {
            showTerminal("Session Expired", "This temporary session has expired. Please scan a fresh QR code.", err.code);
          }
        }
      }

      async function sendFiles(fileList) {
        if (!fileList || !fileList.length || state.sessionState !== "paired") return;
        showBanner("");
        var files = Array.prototype.slice.call(fileList);
        var items = files.map(function (f, idx) {
          var rel = (f.webkitRelativePath && f.webkitRelativePath.length > 0) ? f.webkitRelativePath : f.name;
          return {
            item_id: "item-" + Date.now() + "-" + idx,
            kind: "file",
            name: f.name,
            relative_path: rel,
            size_bytes: f.size,
            mime_type: f.type || "application/octet-stream"
          };
        });

        state.activeUploads++;
        try {
          var offerRes = await apiFetch("/offer", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ items: items })
          });
          var summary = await offerRes.json();
          upsertTransfer(summary);

          for (var i = 0; i < files.length; i++) {
            var upRes = await apiFetch(
              "/upload/" + encodeURIComponent(summary.transfer_id) + "/" + encodeURIComponent(items[i].item_id),
              {
                method: "POST",
                headers: { "Content-Type": files[i].type || "application/octet-stream" },
                body: files[i]
              }
            );
            var updated = await upRes.json();
            upsertTransfer(updated);
          }
        } catch (err) {
          showBanner(err.message || "Failed to send files.");
        } finally {
          state.activeUploads = Math.max(0, state.activeUploads - 1);
          el.fileInput.value = "";
        }
      }

      async function sendText() {
        var text = (el.textInput.value || "").trim();
        if (!text || state.sessionState !== "paired") return;
        showBanner("");
        var isLink = /^https?:\/\/\S+$/i.test(text);
        var bytes = utf8Bytes(text);
        var item = {
          item_id: "txt-" + Date.now(),
          kind: isLink ? "link" : "text",
          name: isLink ? text.slice(0, 64) : "Text snippet",
          size_bytes: bytes.length,
          mime_type: "text/plain; charset=utf-8",
          inline_text: text
        };
        try {
          var res = await apiFetch("/offer", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ items: [item] })
          });
          var summary = await res.json();
          upsertTransfer(summary);
          el.textInput.value = "";
        } catch (err) {
          showBanner(err.message || "Failed to send text.");
        }
      }

      async function downloadItem(transferId, itemId, fileName) {
        showBanner("");
        try {
          var res = await apiFetch(
            "/download/" + encodeURIComponent(transferId) + "/" + encodeURIComponent(itemId)
          );
          var blob = await res.blob();
          var url = URL.createObjectURL(blob);
          var a = document.createElement("a");
          a.href = url;
          a.download = fileName || "download";
          document.body.appendChild(a);
          a.click();
          a.remove();
          setTimeout(function () { URL.revokeObjectURL(url); }, 10000);
        } catch (err) {
          showBanner(err.message || "Download failed.");
        }
      }

      async function downloadTransferZip(transferId) {
        showBanner("");
        try {
          var res = await apiFetch("/download-zip/" + encodeURIComponent(transferId));
          var blob = await res.blob();
          var url = URL.createObjectURL(blob);
          var a = document.createElement("a");
          a.href = url;
          a.download = "dazzdrop-" + transferId.slice(0, 8) + ".zip";
          document.body.appendChild(a);
          a.click();
          a.remove();
          setTimeout(function () { URL.revokeObjectURL(url); }, 10000);
        } catch (err) {
          showBanner(err.message || "ZIP download failed.");
        }
      }

      async function cancelTransfer(transferId) {
        try {
          await apiFetch("/cancel/" + encodeURIComponent(transferId), { method: "POST" });
          refreshTransfers();
        } catch (err) {
          showBanner(err.message || "Could not cancel transfer.");
        }
      }

      function upsertTransfer(summary) {
        if (!summary || !summary.transfer_id) return;
        var found = false;
        for (var i = 0; i < state.transfers.length; i++) {
          if (state.transfers[i].transfer_id === summary.transfer_id) {
            state.transfers[i] = summary;
            found = true;
            break;
          }
        }
        if (!found) state.transfers.unshift(summary);
        renderTransfers();
      }

      function handleSseEvent(eventName, payload) {
        if (!payload) return;
        if (eventName === "session_updated" || eventName === "session_state") {
          var st = payload.state || (payload.web_session && payload.web_session.state);
          if (st === "paired") {
            enterPaired();
          } else if (st === "closed") {
            showTerminal("Session Closed", "The host device ended this sharing session.", payload.error_code);
          } else if (st === "expired") {
            showTerminal("Session Expired", "This temporary session has expired.", payload.error_code || "TIMEOUT_WEB_SESSION_EXPIRED");
          } else if (payload.rejected) {
            showTerminal("Connection Declined", "The host device declined this connection.", "WEB_SESSION_NOT_APPROVED");
          }
        } else if (eventName === "transfer_updated" || eventName === "transfer_created") {
          if (payload.transfer_id) {
            upsertTransfer(payload);
          } else {
            refreshTransfers();
          }
        } else {
          refreshTransfers();
        }
      }

      async function startSse() {
        if (!state.guestAuthToken || state.disconnected) return;
        var controller = new AbortController();
        state.sseAbort = controller;
        try {
          var res = await fetch(apiBase + "/events", {
            headers: { "Authorization": "Bearer " + state.guestAuthToken },
            signal: controller.signal
          });
          if (!res.ok || !res.body) return;
          var reader = res.body.getReader();
          var decoder = new TextDecoder();
          var buffer = "";
          var curEvent = "message";
          var curData = [];
          while (!state.disconnected) {
            var chunk = await reader.read();
            if (chunk.done) break;
            buffer += decoder.decode(chunk.value, { stream: true });
            var lines = buffer.split(/\r?\n/);
            buffer = lines.pop() || "";
            for (var i = 0; i < lines.length; i++) {
              var line = lines[i];
              if (line === "") {
                if (curData.length > 0) {
                  var joined = curData.join("\n");
                  try { handleSseEvent(curEvent, JSON.parse(joined)); } catch (_) {}
                }
                curEvent = "message";
                curData = [];
              } else if (line.indexOf("event:") === 0) {
                curEvent = line.slice(6).trim();
              } else if (line.indexOf("data:") === 0) {
                curData.push(line.slice(5).trim());
              }
            }
          }
        } catch (_) {}
      }

      function sendDisconnectBeacon() {
        if (state.disconnected || !state.guestAuthToken) return;
        var auth = state.guestAuthToken;
        state.disconnected = true;
        clearSecrets();
        var url = apiBase + "/disconnect?auth=" + encodeURIComponent(auth);
        if (navigator.sendBeacon) {
          try { navigator.sendBeacon(url); } catch (_) {}
        }
      }

      async function disconnectNow() {
        if (state.disconnected) return;
        if (state.guestAuthToken) {
          try { await apiFetch("/disconnect", { method: "POST" }); } catch (_) {}
        }
        showTerminal("Disconnected", "You have closed this temporary sharing session.");
      }

      function startExpiryTicker() {
        function update() {
          if (!state.expiresAt || state.disconnected) return;
          var rem = Math.max(0, Math.floor((state.expiresAt - Date.now()) / 1000));
          var mins = Math.floor(rem / 60);
          var secs = rem % 60;
          el.expiryLabel.textContent = rem > 0 ? ("Expires in " + mins + ":" + String(secs).padStart(2, "0")) : "Expired";
          if (rem === 0 && !state.disconnected) {
            showTerminal("Session Expired", "This temporary sharing session has expired.", "TIMEOUT_WEB_SESSION_EXPIRED");
          }
        }
        update();
        setInterval(update, 1000);
      }

      // Wire UI interactions
      el.securityBadge.onclick = function () { el.securityNote.classList.toggle("hidden"); };
      el.disconnectBtn.onclick = disconnectNow;
      el.cancelConnectBtn.onclick = disconnectNow;
      el.tabSendBtn.onclick = function () { state.activeTab = "send"; updateModeLayout(); };
      el.tabReceiveBtn.onclick = function () { state.activeTab = "receive"; updateModeLayout(); };
      el.browseBtn.onclick = function (e) { e.stopPropagation(); el.fileInput.click(); };
      el.dropzone.onclick = function () { el.fileInput.click(); };
      el.fileInput.onchange = function () { sendFiles(el.fileInput.files); };
      el.sendTextBtn.onclick = sendText;
      el.dropzone.ondragover = function (e) { e.preventDefault(); el.dropzone.classList.add("dragover"); };
      el.dropzone.ondragleave = function () { el.dropzone.classList.remove("dragover"); };
      el.dropzone.ondrop = function (e) {
        e.preventDefault();
        el.dropzone.classList.remove("dragover");
        if (e.dataTransfer && e.dataTransfer.files) sendFiles(e.dataTransfer.files);
      };

      window.addEventListener("beforeunload", function (e) {
        if (state.activeUploads > 0 && !state.disconnected) {
          e.preventDefault();
          e.returnValue = "";
        }
      });
      window.addEventListener("pagehide", sendDisconnectBeacon);

      // Bootstrap connection
      (async function init() {
        if (!sessionToken || !sessionSecret) {
          showTerminal(
            "Connection Link Incomplete",
            "This temporary page cannot reconnect after a refresh. Scan the host QR code again to start a new session.",
            "WEB_SESSION_TOKEN_INVALID"
          );
          return;
        }
        try {
          var metaRes = await fetch(apiBase + "/meta");
          if (!metaRes.ok) {
            var metaErr = null;
            try { metaErr = await metaRes.json(); } catch (_) {}
            showTerminal("Session Unavailable", "This link is invalid or has expired.", metaErr && metaErr.error_code);
            return;
          }
          var meta = await metaRes.json();
          state.mode = meta.mode;
          state.sessionState = meta.state;
          state.hostDisplayName = meta.host_display_name || "DazzDrop";
          state.expiresAt = meta.expires_at || 0;
          el.hostName.textContent = state.hostDisplayName;
          el.waitingTitle.textContent = "Waiting for " + state.hostDisplayName;
          startExpiryTicker();

          var guestNonce = randomHex(16);
          var proof = await sha256Hex("dazzdrop-web-v1:" + sessionToken + ":" + guestNonce + ":" + sessionSecret);
          // Secret is no longer needed once proof is computed
          sessionSecret = "";

          var label = (navigator.platform ? navigator.platform + " Browser" : "Web Browser");
          var joinRes = await fetch(apiBase + "/join", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ guest_label: label, guest_nonce: guestNonce, proof: proof })
          });
          if (!joinRes.ok) {
            var joinErr = null;
            try { joinErr = await joinRes.json(); } catch (_) {}
            showTerminal(
              "Unable to Join Session",
              (joinErr && joinErr.message) || "This session is unavailable or already paired.",
              joinErr && joinErr.error_code
            );
            return;
          }
          var joinData = await joinRes.json();
          state.guestAuthToken = joinData.guest_auth_token || "";
          state.mode = joinData.mode || state.mode;
          state.sessionState = joinData.state || state.sessionState;

          startSse();
          if (state.sessionState === "paired") {
            enterPaired();
          }
        } catch (_) {
          showTerminal("Unable to Reach Host", "Check that you are on the same local network as the host device.", "NETWORK_UNREACHABLE");
        }
      })();
    })();
  </script>
</body>
</html>
"##;
