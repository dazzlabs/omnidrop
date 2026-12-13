//! Pure-Tokio LocalSend v2 HTTP/HTTPS client with self-signed TLS SHA-256
//! fingerprint verification, streaming file uploads, progress reporting, and
//! cancellation (`specs/adapters.md` §5.1).

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

use omnidrop_core::{CoreError, CoreResult, ErrorCode};
use serde::Deserialize;
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

use crate::localsend::http::{read_http_response, write_http_request_head, HttpResponse};
use crate::localsend::protocol::{
    now_timestamp_ms, percent_encode, LocalSendEndpoint, LocalSendInfoDto, LocalSendPeer,
    PrepareUploadRequest, PrepareUploadResponse, LOCALSEND_MAX_JSON_BODY_BYTES,
};
use crate::localsend::tls::{build_tls_connector, server_name_for_host};

/// Default chunk size (`64 KiB`) used when streaming uploads from disk.
const UPLOAD_CHUNK_BYTES: usize = 64 * 1024;

/// Configuration for [`LocalSendClient`].
#[derive(Debug, Clone)]
pub struct LocalSendClientConfig {
    /// TCP connect + TLS handshake timeout.
    pub connect_timeout: Duration,
    /// Metadata request/response timeout (`info`, `register`, `prepare-upload`, `cancel`).
    pub request_timeout: Duration,
    /// Idle timeout per chunk write/read during streaming file uploads.
    pub upload_idle_timeout: Duration,
}

impl Default for LocalSendClientConfig {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            upload_idle_timeout: Duration::from_secs(60),
        }
    }
}

/// LocalSend v2 HTTP/HTTPS client supporting both `http://` and self-signed `https://`
/// LAN endpoints with optional SHA-256 certificate fingerprint verification.
#[derive(Debug, Clone, Default)]
pub struct LocalSendClient {
    config: LocalSendClientConfig,
}

trait ClientStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ClientStream for T {}

struct ConnectedPeer {
    stream: Box<dyn ClientStream>,
    peer_ip: IpAddr,
    observed_cert_fingerprint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    code: Option<String>,
}

impl LocalSendClient {
    /// Creates a [`LocalSendClient`] with default timeouts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a [`LocalSendClient`] with explicit timeout configuration.
    pub fn with_config(config: LocalSendClientConfig) -> Self {
        Self { config }
    }

    /// Probes a LocalSend peer via `GET /api/localsend/v2/info`.
    pub async fn get_info(&self, endpoint: &LocalSendEndpoint) -> CoreResult<LocalSendPeer> {
        let (resp, peer_ip, observed_fp) = self
            .send_json_request(endpoint, "GET", "/api/localsend/v2/info", None)
            .await?;

        if resp.status != 200 {
            return Err(map_http_error(resp.status, &resp.body, None));
        }

        let info: LocalSendInfoDto = serde_json::from_slice(&resp.body).map_err(|e| {
            CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!("invalid LocalSend /info response: {e}"),
            )
        })?;
        Ok(finalize_peer(info, endpoint, peer_ip, observed_fp))
    }

    /// Probes and registers local device info with a remote peer via
    /// `POST /api/localsend/v2/register` (falling back to `GET /api/localsend/v2/info`
    /// if a minimal peer responds with `404`/`405`).
    pub async fn probe_and_register(
        &self,
        endpoint: &LocalSendEndpoint,
        local_info: &LocalSendInfoDto,
    ) -> CoreResult<LocalSendPeer> {
        let body = serde_json::to_vec(local_info).map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to serialize LocalSend register payload: {e}"),
            )
        })?;

        let (resp, peer_ip, observed_fp) = self
            .send_json_request(endpoint, "POST", "/api/localsend/v2/register", Some(&body))
            .await?;

        if resp.status == 404 || resp.status == 405 {
            return self.get_info(endpoint).await;
        }
        if resp.status != 200 {
            return Err(map_http_error(resp.status, &resp.body, None));
        }

        let info: LocalSendInfoDto = serde_json::from_slice(&resp.body).map_err(|e| {
            CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!("invalid LocalSend /register response: {e}"),
            )
        })?;
        Ok(finalize_peer(info, endpoint, peer_ip, observed_fp))
    }

    /// Initiates a LocalSend v2 transfer offer via `POST /api/localsend/v2/prepare-upload`
    /// with optional `?pin=...`.
    ///
    /// Maps HTTP status codes to canonical OmniDrop error codes:
    /// - `401` -> `AdapterPinRequired` (when `pin.is_none()`) or `AdapterPinInvalid` (when `pin.is_some()`)
    /// - `403` -> `TransferRejectedByUser`
    /// - `409` -> `TransferRejectedByPolicy`
    /// - `429` -> `RateLimited`
    /// - `507` -> `StorageInsufficientSpace`
    pub async fn prepare_upload(
        &self,
        endpoint: &LocalSendEndpoint,
        req: &PrepareUploadRequest,
        pin: Option<&str>,
    ) -> CoreResult<PrepareUploadResponse> {
        let target = match pin {
            Some(pin_val) => format!(
                "/api/localsend/v2/prepare-upload?pin={}",
                percent_encode(pin_val)
            ),
            None => "/api/localsend/v2/prepare-upload".to_string(),
        };

        let body = serde_json::to_vec(req).map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to serialize prepare-upload payload: {e}"),
            )
        })?;

        let (resp, _, _) = self
            .send_json_request(endpoint, "POST", &target, Some(&body))
            .await?;

        match resp.status {
            200 => serde_json::from_slice(&resp.body).map_err(|e| {
                CoreError::new(
                    ErrorCode::AdapterProtocolIncompatible,
                    format!("invalid prepare-upload response: {e}"),
                )
            }),
            204 => Ok(PrepareUploadResponse {
                session_id: String::new(),
                files: HashMap::new(),
            }),
            status => Err(map_http_error(status, &resp.body, Some(pin.is_some()))),
        }
    }

    /// Streams a file directly from disk to `POST /api/localsend/v2/upload?sessionId=...&fileId=...&token=...`
    /// in `64 KiB` chunks with live progress notifications and cooperative cancellation.
    ///
    /// Returns the exact number of bytes uploaded on success.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_file_stream<F>(
        &self,
        endpoint: &LocalSendEndpoint,
        session_id: &str,
        file_id: &str,
        token: &str,
        file_path: &Path,
        mut cancel_rx: Option<watch::Receiver<bool>>,
        mut on_progress: F,
    ) -> CoreResult<u64>
    where
        F: FnMut(u64, u64),
    {
        if is_cancelled(cancel_rx.as_ref()) {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "LocalSend upload cancelled before start",
            ));
        }

        let mut file = File::open(file_path).await.map_err(|e| {
            let code = if e.kind() == std::io::ErrorKind::NotFound {
                ErrorCode::StorageItemNotFound
            } else {
                ErrorCode::StorageIoError
            };
            CoreError::new(
                code,
                format!("failed to open source file '{}': {e}", file_path.display()),
            )
        })?;
        let metadata = file.metadata().await.map_err(|e| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to read metadata for '{}': {e}", file_path.display()),
            )
        })?;
        let total_bytes = metadata.len();

        let target = format!(
            "/api/localsend/v2/upload?sessionId={}&fileId={}&token={}",
            percent_encode(session_id),
            percent_encode(file_id),
            percent_encode(token)
        );
        let mut conn = self.connect(endpoint).await?;

        write_http_request_head(
            &mut conn.stream,
            "POST",
            &target,
            &endpoint.host_port(),
            Some("application/octet-stream"),
            total_bytes,
        )
        .await?;

        let mut sent: u64 = 0;
        let mut buf = vec![0u8; UPLOAD_CHUNK_BYTES];
        loop {
            if is_cancelled(cancel_rx.as_ref()) {
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "LocalSend upload cancelled by local user",
                ));
            }

            let read_n = file.read(&mut buf).await.map_err(|e| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed reading '{}': {e}", file_path.display()),
                )
            })?;
            if read_n == 0 {
                break;
            }

            write_chunk_cancellable(
                &mut conn.stream,
                &buf[..read_n],
                cancel_rx.as_mut(),
                self.config.upload_idle_timeout,
            )
            .await?;

            sent += read_n as u64;
            on_progress(sent, total_bytes);
        }

        tokio::time::timeout(self.config.upload_idle_timeout, conn.stream.flush())
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutTransferIdle,
                    "timed out flushing LocalSend upload stream",
                )
            })?
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    format!("failed flushing LocalSend upload stream: {e}"),
                )
            })?;

        let resp = tokio::time::timeout(
            self.config.upload_idle_timeout,
            read_http_response(conn.stream, LOCALSEND_MAX_JSON_BODY_BYTES),
        )
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutTransferIdle,
                "timed out waiting for LocalSend upload response",
            )
        })??;

        if resp.status == 200 || resp.status == 204 {
            Ok(sent)
        } else {
            Err(map_http_error(resp.status, &resp.body, None))
        }
    }

    /// Streams an in-memory byte slice (such as an inline `text/plain` payload) to
    /// `POST /api/localsend/v2/upload?sessionId=...&fileId=...&token=...`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_bytes<F>(
        &self,
        endpoint: &LocalSendEndpoint,
        session_id: &str,
        file_id: &str,
        token: &str,
        bytes: &[u8],
        mut cancel_rx: Option<watch::Receiver<bool>>,
        mut on_progress: F,
    ) -> CoreResult<u64>
    where
        F: FnMut(u64, u64),
    {
        if is_cancelled(cancel_rx.as_ref()) {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "LocalSend upload cancelled before start",
            ));
        }

        let total_bytes = bytes.len() as u64;
        let target = format!(
            "/api/localsend/v2/upload?sessionId={}&fileId={}&token={}",
            percent_encode(session_id),
            percent_encode(file_id),
            percent_encode(token)
        );
        let mut conn = self.connect(endpoint).await?;

        write_http_request_head(
            &mut conn.stream,
            "POST",
            &target,
            &endpoint.host_port(),
            Some("application/octet-stream"),
            total_bytes,
        )
        .await?;

        let mut sent: u64 = 0;
        for chunk in bytes.chunks(UPLOAD_CHUNK_BYTES) {
            write_chunk_cancellable(
                &mut conn.stream,
                chunk,
                cancel_rx.as_mut(),
                self.config.upload_idle_timeout,
            )
            .await?;
            sent += chunk.len() as u64;
            on_progress(sent, total_bytes);
        }

        tokio::time::timeout(self.config.upload_idle_timeout, conn.stream.flush())
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutTransferIdle,
                    "timed out flushing LocalSend upload bytes",
                )
            })?
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    format!("failed flushing LocalSend upload bytes: {e}"),
                )
            })?;

        let resp = tokio::time::timeout(
            self.config.upload_idle_timeout,
            read_http_response(conn.stream, LOCALSEND_MAX_JSON_BODY_BYTES),
        )
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutTransferIdle,
                "timed out waiting for LocalSend upload response",
            )
        })??;

        if resp.status == 200 || resp.status == 204 {
            Ok(sent)
        } else {
            Err(map_http_error(resp.status, &resp.body, None))
        }
    }

    /// Cancels an active LocalSend v2 transfer session via
    /// `POST /api/localsend/v2/cancel?sessionId=...`.
    pub async fn cancel_session(
        &self,
        endpoint: &LocalSendEndpoint,
        session_id: &str,
    ) -> CoreResult<()> {
        let target = format!(
            "/api/localsend/v2/cancel?sessionId={}",
            percent_encode(session_id)
        );
        let (resp, _, _) = self
            .send_json_request(endpoint, "POST", &target, None)
            .await?;

        if resp.status == 200 || resp.status == 204 {
            Ok(())
        } else {
            Err(map_http_error(resp.status, &resp.body, None))
        }
    }

    async fn send_json_request(
        &self,
        endpoint: &LocalSendEndpoint,
        method: &str,
        target: &str,
        body: Option<&[u8]>,
    ) -> CoreResult<(HttpResponse, IpAddr, Option<String>)> {
        let mut conn = self.connect(endpoint).await?;
        let payload = body.unwrap_or(&[]);
        let content_type = body.map(|_| "application/json");

        write_http_request_head(
            &mut conn.stream,
            method,
            target,
            &endpoint.host_port(),
            content_type,
            payload.len() as u64,
        )
        .await?;

        if !payload.is_empty() {
            conn.stream.write_all(payload).await.map_err(|e| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    format!("failed writing LocalSend request body: {e}"),
                )
            })?;
        }
        conn.stream.flush().await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed flushing LocalSend request: {e}"),
            )
        })?;

        let resp = tokio::time::timeout(
            self.config.request_timeout,
            read_http_response(conn.stream, LOCALSEND_MAX_JSON_BODY_BYTES),
        )
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutTransferIdle,
                format!("LocalSend request {method} {target} timed out"),
            )
        })??;

        Ok((resp, conn.peer_ip, conn.observed_cert_fingerprint))
    }

    async fn connect(&self, endpoint: &LocalSendEndpoint) -> CoreResult<ConnectedPeer> {
        let addr_str = endpoint.host_port();
        let tcp = tokio::time::timeout(self.config.connect_timeout, TcpStream::connect(&addr_str))
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutHandshake,
                    format!("timed out connecting to LocalSend peer at {addr_str}"),
                )
            })?
            .map_err(|e| {
                let code = match e.kind() {
                    std::io::ErrorKind::ConnectionRefused => ErrorCode::ConnectionRefused,
                    _ => ErrorCode::NetworkUnreachable,
                };
                CoreError::new(
                    code,
                    format!("failed to connect to LocalSend peer at {addr_str}: {e}"),
                )
            })?;
        let _ = tcp.set_nodelay(true);
        let peer_ip = tcp
            .peer_addr()
            .map(|a| a.ip())
            .unwrap_or_else(|_| IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));

        if endpoint.is_https() {
            let (connector, observed_slot) =
                build_tls_connector(endpoint.expected_fingerprint.clone())?;
            let server_name = server_name_for_host(&endpoint.host);
            let tls_stream = tokio::time::timeout(
                self.config.connect_timeout,
                connector.connect(server_name, tcp),
            )
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutHandshake,
                    format!("LocalSend TLS handshake timed out with {addr_str}"),
                )
            })?
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::AuthHandshakeFailed,
                    format!("LocalSend TLS handshake failed with {addr_str}: {e}"),
                )
            })?;
            let observed_fp = observed_slot.lock().ok().and_then(|g| g.clone());
            Ok(ConnectedPeer {
                stream: Box::new(tls_stream),
                peer_ip,
                observed_cert_fingerprint: observed_fp,
            })
        } else {
            Ok(ConnectedPeer {
                stream: Box::new(tcp),
                peer_ip,
                observed_cert_fingerprint: None,
            })
        }
    }
}

fn finalize_peer(
    mut info: LocalSendInfoDto,
    endpoint: &LocalSendEndpoint,
    peer_ip: IpAddr,
    observed_fp: Option<String>,
) -> LocalSendPeer {
    if info.port == 0 {
        info.port = endpoint.port;
    }
    if info.protocol.is_empty() {
        info.protocol = endpoint.protocol.clone();
    }
    if info.fingerprint.is_empty() {
        if let Some(fp) = observed_fp {
            info.fingerprint = fp;
        }
    }
    LocalSendPeer::from_info(info, peer_ip, now_timestamp_ms())
}

fn is_cancelled(cancel_rx: Option<&watch::Receiver<bool>>) -> bool {
    cancel_rx.is_some_and(|rx| *rx.borrow())
}

async fn write_chunk_cancellable<W: AsyncWrite + Unpin>(
    writer: &mut W,
    chunk: &[u8],
    cancel_rx: Option<&mut watch::Receiver<bool>>,
    timeout: Duration,
) -> CoreResult<()> {
    match cancel_rx {
        Some(rx) => {
            if *rx.borrow() {
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "LocalSend upload cancelled by local user",
                ));
            }
            tokio::select! {
                biased;
                changed = rx.changed() => {
                    if changed.is_ok() && *rx.borrow() {
                        Err(CoreError::new(
                            ErrorCode::TransferCancelledLocal,
                            "LocalSend upload cancelled by local user",
                        ))
                    } else {
                        tokio::time::timeout(timeout, writer.write_all(chunk))
                            .await
                            .map_err(|_| CoreError::new(
                                ErrorCode::TimeoutTransferIdle,
                                "LocalSend upload write timed out",
                            ))?
                            .map_err(|e| CoreError::new(
                                ErrorCode::ConnectionReset,
                                format!("LocalSend upload write failed: {e}"),
                            ))
                    }
                }
                res = tokio::time::timeout(timeout, writer.write_all(chunk)) => {
                    res.map_err(|_| CoreError::new(
                        ErrorCode::TimeoutTransferIdle,
                        "LocalSend upload write timed out",
                    ))?
                    .map_err(|e| CoreError::new(
                        ErrorCode::ConnectionReset,
                        format!("LocalSend upload write failed: {e}"),
                    ))
                }
            }
        }
        None => tokio::time::timeout(timeout, writer.write_all(chunk))
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutTransferIdle,
                    "LocalSend upload write timed out",
                )
            })?
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    format!("LocalSend upload write failed: {e}"),
                )
            }),
    }
}

fn map_http_error(status: u16, body: &[u8], pin_supplied: Option<bool>) -> CoreError {
    let parsed = serde_json::from_slice::<ErrorBody>(body).ok();
    let msg = parsed
        .as_ref()
        .and_then(|b| b.message.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("LocalSend peer returned HTTP {status}"));
    let body_code = parsed
        .as_ref()
        .and_then(|b| b.code.as_deref())
        .and_then(parse_error_code_str);

    let code = match status {
        401 => match pin_supplied {
            Some(true) => ErrorCode::AdapterPinInvalid,
            Some(false) => ErrorCode::AdapterPinRequired,
            None => body_code.unwrap_or(ErrorCode::AdapterPinInvalid),
        },
        403 => ErrorCode::TransferRejectedByUser,
        409 => ErrorCode::TransferRejectedByPolicy,
        429 => ErrorCode::RateLimited,
        507 => ErrorCode::StorageInsufficientSpace,
        400 => body_code.unwrap_or(ErrorCode::InvalidArgument),
        404 => body_code.unwrap_or(ErrorCode::TransferNotFound),
        _ => body_code.unwrap_or(ErrorCode::AdapterProtocolIncompatible),
    };

    CoreError::new(code, msg)
}

fn parse_error_code_str(raw: &str) -> Option<ErrorCode> {
    ErrorCode::ALL.into_iter().find(|code| code.as_str() == raw)
}
