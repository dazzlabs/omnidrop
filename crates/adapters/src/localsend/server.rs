//! Pure-Tokio LocalSend v2 HTTP/HTTPS server implementing all 5 canonical
//! endpoints with streaming file uploads and spec-compliant error mapping
//! (`specs/adapters.md` §5.1, `specs/protocol.md` §5.12 & §6.2).

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use omnidrop_core::{CoreError, CoreResult, ErrorCode};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::localsend::http::{
    read_http_request_head, write_http_response, HttpRequestHead, LocalSendBodyStream,
};
use crate::localsend::protocol::{
    now_timestamp_ms, parse_query_params, validate_prepare_upload_request, LocalSendInfoDto,
    LocalSendPeer, PrepareUploadRequest, PrepareUploadResponse, LOCALSEND_DEFAULT_PORT,
    LOCALSEND_MAX_JSON_BODY_BYTES,
};
use crate::localsend::tls::LocalSendTlsIdentity;

/// Default timeout for metadata HTTP requests (`info`, `register`, `prepare-upload`, `cancel`).
pub const DEFAULT_SERVER_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Application-layer callback handler wired into [`LocalSendServer`].
///
/// The engine implementation enforces `ReceiveSettings.auto_accept_policy`,
/// optional PIN verification against the OS credential store, mandatory
/// `waiting_acceptance` confirmation (never auto-accepting third-party offers),
/// and same-volume atomic staging.
#[async_trait]
pub trait LocalSendServerHandler: Send + Sync {
    /// Returns the local device metadata advertised by `/info` and `/register`.
    async fn local_info(&self) -> LocalSendInfoDto;

    /// Invoked when a remote LocalSend peer posts its info to `/api/localsend/v2/register`.
    async fn on_peer_registered(&self, peer: LocalSendPeer);

    /// Invoked on `POST /api/localsend/v2/prepare-upload` (with optional `?pin=...`).
    ///
    /// Must validate PIN if `require_pin` is enabled, enforce mandatory
    /// `waiting_acceptance` confirmation (never auto-accepting!), and return a
    /// `sessionId` plus per-file upload tokens upon user acceptance.
    async fn on_prepare_upload(
        &self,
        peer_addr: SocketAddr,
        req: PrepareUploadRequest,
        pin: Option<String>,
    ) -> CoreResult<PrepareUploadResponse>;

    /// Invoked on `POST /api/localsend/v2/upload?sessionId=...&fileId=...&token=...`.
    ///
    /// Receives a streaming [`LocalSendBodyStream`] implementing [`tokio::io::AsyncRead`]
    /// so multi-gigabyte uploads can stream directly into atomic staging files without
    /// buffering in memory.
    async fn on_upload_file(
        &self,
        session_id: &str,
        file_id: &str,
        token: &str,
        body: LocalSendBodyStream,
    ) -> CoreResult<()>;

    /// Invoked on `POST /api/localsend/v2/cancel?sessionId=...`.
    async fn on_cancel(&self, session_id: &str);
}

/// Configuration for [`LocalSendServer`].
#[derive(Debug, Clone)]
pub struct LocalSendServerConfig {
    /// Local TCP socket address to bind (default: `0.0.0.0:53317`).
    pub bind_addr: SocketAddr,
    /// When `true`, serves HTTPS with a self-signed X.509 certificate; when `false`,
    /// serves plain HTTP (`protocol = "http"`).
    pub use_tls: bool,
    /// Optional pre-generated TLS identity when `use_tls == true`. If `None`, a
    /// fresh self-signed ECDSA P-256 certificate is generated automatically.
    pub tls_identity: Option<LocalSendTlsIdentity>,
    /// Optional fingerprint override when `use_tls == false`. If `None`, a random
    /// fingerprint string is generated.
    pub plain_fingerprint: Option<String>,
    /// Timeout for reading request headers and JSON metadata bodies.
    pub request_timeout: Duration,
}

impl Default for LocalSendServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::UNSPECIFIED,
                LOCALSEND_DEFAULT_PORT,
            )),
            use_tls: true,
            tls_identity: None,
            plain_fingerprint: None,
            request_timeout: DEFAULT_SERVER_REQUEST_TIMEOUT,
        }
    }
}

/// Active LocalSend v2 HTTP/HTTPS server handle.
pub struct LocalSendServer {
    local_addr: SocketAddr,
    protocol: String,
    fingerprint: String,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Option<JoinHandle<()>>,
}

impl LocalSendServer {
    /// Binds a [`LocalSendServer`] using `config` and dispatches all 5 LocalSend v2
    /// endpoints to `handler`.
    pub async fn bind(
        config: LocalSendServerConfig,
        handler: Arc<dyn LocalSendServerHandler>,
    ) -> CoreResult<Self> {
        let (protocol, fingerprint, tls_acceptor) = if config.use_tls {
            let identity = match config.tls_identity {
                Some(id) => id,
                None => LocalSendTlsIdentity::generate_self_signed()?,
            };
            let acceptor = identity.server_acceptor()?;
            ("https".to_string(), identity.fingerprint, Some(acceptor))
        } else {
            let fp = config
                .plain_fingerprint
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
            ("http".to_string(), fp, None)
        };

        let listener = TcpListener::bind(config.bind_addr).await.map_err(|e| {
            CoreError::new(
                ErrorCode::NetworkUnreachable,
                format!(
                    "failed to bind LocalSend server on {}: {e}",
                    config.bind_addr
                ),
            )
        })?;
        let local_addr = listener.local_addr().map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to read LocalSend server local_addr: {e}"),
            )
        })?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let server_protocol = protocol.clone();
        let server_fingerprint = fingerprint.clone();
        let server_port = local_addr.port();
        let request_timeout = config.request_timeout;

        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((tcp_stream, peer_addr)) = accepted else {
                            continue;
                        };
                        let _ = tcp_stream.set_nodelay(true);
                        let handler = Arc::clone(&handler);
                        let tls_acceptor = tls_acceptor.clone();
                        let protocol = server_protocol.clone();
                        let fingerprint = server_fingerprint.clone();

                        tokio::spawn(async move {
                            match tls_acceptor {
                                Some(acceptor) => {
                                    let handshake = tokio::time::timeout(
                                        Duration::from_secs(10),
                                        acceptor.accept(tcp_stream),
                                    )
                                    .await;
                                    if let Ok(Ok(tls_stream)) = handshake {
                                        handle_connection(
                                            tls_stream,
                                            peer_addr,
                                            handler,
                                            &protocol,
                                            &fingerprint,
                                            server_port,
                                            request_timeout,
                                        )
                                        .await;
                                    }
                                }
                                None => {
                                    handle_connection(
                                        tcp_stream,
                                        peer_addr,
                                        handler,
                                        &protocol,
                                        &fingerprint,
                                        server_port,
                                        request_timeout,
                                    )
                                    .await;
                                }
                            }
                        });
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            protocol,
            fingerprint,
            shutdown_tx,
            accept_task: Some(accept_task),
        })
    }

    /// Convenience constructor binding a plain HTTP (`protocol = "http"`) LocalSend v2 server.
    pub async fn bind_http(
        bind_addr: SocketAddr,
        fingerprint: impl Into<String>,
        handler: Arc<dyn LocalSendServerHandler>,
    ) -> CoreResult<Self> {
        Self::bind(
            LocalSendServerConfig {
                bind_addr,
                use_tls: false,
                tls_identity: None,
                plain_fingerprint: Some(fingerprint.into()),
                request_timeout: DEFAULT_SERVER_REQUEST_TIMEOUT,
            },
            handler,
        )
        .await
    }

    /// Convenience constructor binding an HTTPS (`protocol = "https"`) LocalSend v2 server
    /// with a freshly generated self-signed X.509 certificate.
    pub async fn bind_https(
        bind_addr: SocketAddr,
        handler: Arc<dyn LocalSendServerHandler>,
    ) -> CoreResult<Self> {
        Self::bind(
            LocalSendServerConfig {
                bind_addr,
                use_tls: true,
                tls_identity: None,
                plain_fingerprint: None,
                request_timeout: DEFAULT_SERVER_REQUEST_TIMEOUT,
            },
            handler,
        )
        .await
    }

    /// Returns the actual bound TCP [`SocketAddr`].
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns `"https"` or `"http"`.
    pub fn protocol(&self) -> &str {
        &self.protocol
    }

    /// Returns the server's active certificate/device fingerprint.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Idempotently shuts down the server accept loop.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for LocalSendServer {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(handle) = self.accept_task.take() {
            handle.abort();
        }
    }
}

async fn handle_connection<S>(
    stream: S,
    peer_addr: SocketAddr,
    handler: Arc<dyn LocalSendServerHandler>,
    server_protocol: &str,
    server_fingerprint: &str,
    server_port: u16,
    request_timeout: Duration,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut read_half, mut write_half) = tokio::io::split(stream);

    let parsed = match tokio::time::timeout(request_timeout, read_http_request_head(&mut read_half))
        .await
    {
        Ok(Ok(res)) => res,
        Ok(Err(err)) => {
            let _ = write_error_response(&mut write_half, &err).await;
            return;
        }
        Err(_) => {
            let err = CoreError::new(ErrorCode::TimeoutHandshake, "HTTP request header timed out");
            let _ = write_error_response(&mut write_half, &err).await;
            return;
        }
    };

    let (head, leftover) = parsed;
    if head
        .headers
        .get("expect")
        .is_some_and(|v| v.to_ascii_lowercase().contains("100-continue"))
    {
        let _ = write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
        let _ = write_half.flush().await;
    }
    let body_stream = build_body_stream(&head, Box::new(read_half), leftover);

    match (head.method.as_str(), head.path.as_str()) {
        ("GET", "/api/localsend/v2/info") => {
            let info = normalize_local_info(
                handler.local_info().await,
                server_protocol,
                server_fingerprint,
                server_port,
            );
            let _ = write_json_response(&mut write_half, 200, &info).await;
        }
        ("POST", "/api/localsend/v2/register") => {
            match read_json_body::<LocalSendInfoDto>(body_stream, request_timeout).await {
                Ok(remote_info) => {
                    if let Err(err) = validate_peer_info(&remote_info) {
                        let _ = write_error_response(&mut write_half, &err).await;
                        return;
                    }
                    let peer =
                        LocalSendPeer::from_info(remote_info, peer_addr.ip(), now_timestamp_ms());
                    handler.on_peer_registered(peer).await;
                    let info = normalize_local_info(
                        handler.local_info().await,
                        server_protocol,
                        server_fingerprint,
                        server_port,
                    );
                    let _ = write_json_response(&mut write_half, 200, &info).await;
                }
                Err(err) => {
                    let _ = write_error_response(&mut write_half, &err).await;
                }
            }
        }
        ("POST", "/api/localsend/v2/prepare-upload") => {
            let query_params = match parse_query_params(&head.query) {
                Ok(params) => params,
                Err(err) => {
                    let _ = write_error_response(&mut write_half, &err).await;
                    return;
                }
            };
            let pin = query_params.get("pin").filter(|s| !s.is_empty()).cloned();

            let req =
                match read_json_body::<PrepareUploadRequest>(body_stream, request_timeout).await {
                    Ok(req) => req,
                    Err(err) => {
                        let _ = write_error_response(&mut write_half, &err).await;
                        return;
                    }
                };

            if let Err(err) = validate_prepare_upload_request(&req) {
                let _ = write_error_response(&mut write_half, &err).await;
                return;
            }

            match handler.on_prepare_upload(peer_addr, req, pin).await {
                Ok(resp) => {
                    if resp.files.is_empty() {
                        // LocalSend v2.1: 204 No Content indicates no file uploads are needed
                        // (e.g., all items were inline text previews already accepted).
                        let _ = write_http_response(&mut write_half, 204, None, b"").await;
                    } else {
                        let _ = write_json_response(&mut write_half, 200, &resp).await;
                    }
                }
                Err(err) => {
                    let _ = write_error_response(&mut write_half, &err).await;
                }
            }
        }
        ("POST", "/api/localsend/v2/upload") => {
            let query_params = match parse_query_params(&head.query) {
                Ok(params) => params,
                Err(err) => {
                    let _ = write_error_response(&mut write_half, &err).await;
                    return;
                }
            };
            let session_id = query_params
                .get("sessionId")
                .map(String::as_str)
                .unwrap_or("");
            let file_id = query_params.get("fileId").map(String::as_str).unwrap_or("");
            let token = query_params.get("token").map(String::as_str).unwrap_or("");

            if session_id.is_empty() || file_id.is_empty() || token.is_empty() {
                let err = CoreError::new(
                    ErrorCode::InvalidArgument,
                    "upload requires non-empty sessionId, fileId, and token query parameters",
                );
                let _ = write_error_response(&mut write_half, &err).await;
                return;
            }

            match handler
                .on_upload_file(session_id, file_id, token, body_stream)
                .await
            {
                Ok(()) => {
                    let _ = write_http_response(&mut write_half, 200, None, b"").await;
                }
                Err(err) => {
                    let _ = write_error_response(&mut write_half, &err).await;
                }
            }
        }
        ("POST", "/api/localsend/v2/cancel") => {
            let query_params = match parse_query_params(&head.query) {
                Ok(params) => params,
                Err(err) => {
                    let _ = write_error_response(&mut write_half, &err).await;
                    return;
                }
            };
            let session_id = query_params
                .get("sessionId")
                .map(String::as_str)
                .unwrap_or("");
            if session_id.is_empty() {
                let err = CoreError::new(
                    ErrorCode::InvalidArgument,
                    "cancel requires non-empty sessionId query parameter",
                );
                let _ = write_error_response(&mut write_half, &err).await;
                return;
            }
            handler.on_cancel(session_id).await;
            let _ = write_http_response(&mut write_half, 200, None, b"").await;
        }
        (
            _,
            "/api/localsend/v2/info"
            | "/api/localsend/v2/register"
            | "/api/localsend/v2/prepare-upload"
            | "/api/localsend/v2/upload"
            | "/api/localsend/v2/cancel",
        ) => {
            let body =
                serde_json::to_vec(&json!({ "message": "method not allowed" })).unwrap_or_default();
            let _ =
                write_http_response(&mut write_half, 405, Some("application/json"), &body).await;
        }
        _ => {
            let body =
                serde_json::to_vec(&json!({ "message": "endpoint not found" })).unwrap_or_default();
            let _ =
                write_http_response(&mut write_half, 404, Some("application/json"), &body).await;
        }
    }
}

fn build_body_stream(
    head: &HttpRequestHead,
    reader: Box<dyn AsyncRead + Send + Unpin>,
    leftover: Vec<u8>,
) -> LocalSendBodyStream {
    if head.chunked {
        LocalSendBodyStream::chunked(reader, leftover)
    } else {
        let len = head.content_length.unwrap_or(0);
        LocalSendBodyStream::fixed(reader, leftover, len)
    }
}

async fn read_json_body<T: serde::de::DeserializeOwned>(
    body_stream: LocalSendBodyStream,
    timeout: Duration,
) -> CoreResult<T> {
    let bytes = tokio::time::timeout(
        timeout,
        body_stream.read_to_vec(LOCALSEND_MAX_JSON_BODY_BYTES),
    )
    .await
    .map_err(|_| {
        CoreError::new(
            ErrorCode::TimeoutTransferIdle,
            "timed out reading LocalSend JSON request body",
        )
    })??;

    serde_json::from_slice(&bytes).map_err(|e| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid LocalSend JSON payload: {e}"),
        )
    })
}

fn normalize_local_info(
    mut info: LocalSendInfoDto,
    server_protocol: &str,
    server_fingerprint: &str,
    server_port: u16,
) -> LocalSendInfoDto {
    if info.port == 0 {
        info.port = server_port;
    }
    if info.protocol.is_empty() {
        info.protocol = server_protocol.to_string();
    }
    if info.fingerprint.is_empty() {
        info.fingerprint = server_fingerprint.to_string();
    }
    info
}

fn validate_peer_info(info: &LocalSendInfoDto) -> CoreResult<()> {
    if info.alias.trim().is_empty() || info.fingerprint.trim().is_empty() || info.port == 0 {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "register payload requires non-empty alias, fingerprint, and port",
        ));
    }
    let proto = info.protocol.to_ascii_lowercase();
    if proto != "http" && proto != "https" {
        return Err(CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            format!("unsupported LocalSend peer protocol '{}'", info.protocol),
        ));
    }
    Ok(())
}

/// Maps a canonical OmniDrop [`ErrorCode`] to the corresponding LocalSend v2 HTTP status code.
pub fn map_error_code_to_http_status(code: ErrorCode) -> u16 {
    match code {
        ErrorCode::AdapterPinRequired | ErrorCode::AdapterPinInvalid => 401,
        ErrorCode::TransferRejectedByUser => 403,
        ErrorCode::TransferRejectedByPolicy | ErrorCode::InvalidStateTransition => 409,
        ErrorCode::RateLimited => 429,
        ErrorCode::PathTraversalRejected
        | ErrorCode::PathSymlinkRejected
        | ErrorCode::PathInvalidName
        | ErrorCode::InvalidArgument
        | ErrorCode::ManifestLimitExceeded
        | ErrorCode::AdapterProtocolIncompatible
        | ErrorCode::ProtocolMalformedFrame => 400,
        ErrorCode::StorageInsufficientSpace => 507,
        ErrorCode::TransferNotFound => 404,
        _ => 500,
    }
}

async fn write_json_response<W: AsyncWrite + Unpin, T: serde::Serialize>(
    writer: &mut W,
    status: u16,
    payload: &T,
) -> CoreResult<()> {
    let body = serde_json::to_vec(payload).map_err(|e| {
        CoreError::new(
            ErrorCode::InternalError,
            format!("failed to serialize LocalSend JSON response: {e}"),
        )
    })?;
    write_http_response(writer, status, Some("application/json"), &body).await
}

async fn write_error_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    err: &CoreError,
) -> CoreResult<()> {
    let status = map_error_code_to_http_status(err.code);
    let body = serde_json::to_vec(&json!({
        "message": err.message,
        "code": err.code.as_str(),
    }))
    .unwrap_or_default();
    write_http_response(writer, status, Some("application/json"), &body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_http_status_mapping_matches_spec() {
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::AdapterPinRequired),
            401
        );
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::AdapterPinInvalid),
            401
        );
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::TransferRejectedByUser),
            403
        );
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::TransferRejectedByPolicy),
            409
        );
        assert_eq!(map_error_code_to_http_status(ErrorCode::RateLimited), 429);
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::PathTraversalRejected),
            400
        );
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::PathSymlinkRejected),
            400
        );
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::PathInvalidName),
            400
        );
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::InvalidArgument),
            400
        );
        assert_eq!(
            map_error_code_to_http_status(ErrorCode::StorageInsufficientSpace),
            507
        );
    }
}
