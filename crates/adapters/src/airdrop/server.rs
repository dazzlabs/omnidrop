//! Pure-Tokio AirDrop HTTPS/HTTP server implementing `POST /Discover`,
//! `POST /Ask`, and streaming `POST /Upload` (CPIO-gzip) with self-signed TLS
//! (`rcgen` + `rustls`), HTTP/1.1 keep-alive, and session correlation
//! (`specs/adapters.md` §5.3 & §6.4).

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dazzdrop_core::{CoreError, CoreResult, DeviceKind, ErrorCode, ItemKind};
use dazzdrop_protocol::sha256_hex;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{ring, verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as RustlsError, ServerConfig,
    SignatureScheme,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use uuid::Uuid;

use crate::airdrop::cpio::{extract_cpio_gzip_stream, CpioExtractLimits};
use crate::airdrop::protocol::{
    decode_bplist, encode_bplist, validate_ask_request, AirDropAskFileEntry, AirDropAskItemEntry,
    AirDropAskRequest, AirDropAskResponse, AirDropDiscoverRequest, AirDropDiscoverResponse,
    AIRDROP_DEFAULT_PORT, AIRDROP_MAX_PLIST_BYTES, AIRDROP_SESSION_HEADER,
};
use crate::localsend::protocol::normalize_fingerprint;

/// Default timeout for reading HTTP headers and plist request bodies.
pub const DEFAULT_AIRDROP_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Default lifetime of an accepted `/Ask` session waiting for `/Upload`.
pub const DEFAULT_AIRDROP_PENDING_SESSION_TTL: Duration = Duration::from_secs(300);

const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_HTTP_HEADERS: usize = 128;

pub(crate) const HEADER_ERROR_CODE: &str = "X-DazzDrop-Error-Code";
pub(crate) const HEADER_PEER_ID: &str = "X-DazzDrop-Peer-Id";
pub(crate) const HEADER_FLAGS: &str = "X-DazzDrop-Flags";
pub(crate) const HEADER_DEVICE_KIND: &str = "X-DazzDrop-Device-Kind";

#[allow(deprecated)]
fn ring_provider() -> CryptoProvider {
    ring::default_provider()
}

/// Ephemeral self-signed X.509 TLS identity for [`AirDropServer`].
#[derive(Clone)]
pub struct AirDropTlsIdentity {
    /// DER-encoded X.509 certificate bytes.
    pub cert_der: Vec<u8>,
    /// PKCS#8 DER-encoded private key bytes (kept strictly in volatile memory).
    pub key_der: Vec<u8>,
    /// Lowercase 64-character SHA-256 hex digest of `cert_der`.
    pub fingerprint: String,
}

impl std::fmt::Debug for AirDropTlsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AirDropTlsIdentity")
            .field("fingerprint", &self.fingerprint)
            .field("cert_der_len", &self.cert_der.len())
            .finish()
    }
}

impl AirDropTlsIdentity {
    /// Generates a fresh ECDSA P-256 self-signed X.509 certificate and computes its
    /// SHA-256 DER fingerprint.
    pub fn generate_self_signed() -> CoreResult<Self> {
        let mut params = CertificateParams::new(vec![
            "localhost".to_string(),
            "127.0.0.1".to_string(),
            "::1".to_string(),
        ])
        .map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to construct AirDrop certificate params: {e}"),
            )
        })?;
        params
            .distinguished_name
            .push(DnType::CommonName, "DazzDrop AirDrop");

        let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to generate AirDrop ECDSA keypair: {e}"),
            )
        })?;
        let cert = params.self_signed(&key_pair).map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to self-sign AirDrop certificate: {e}"),
            )
        })?;

        let cert_der = cert.der().to_vec();
        let key_der = key_pair.serialize_der();
        let fingerprint = sha256_hex(&cert_der);

        Ok(Self {
            cert_der,
            key_der,
            fingerprint,
        })
    }

    /// Builds a [`tokio_rustls::TlsAcceptor`] backed by the explicit `ring` provider.
    pub fn server_acceptor(&self) -> CoreResult<TlsAcceptor> {
        let provider = Arc::new(ring_provider());
        let cert_chain = vec![CertificateDer::from(self.cert_der.clone())];
        let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone()));

        let server_config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::InternalError,
                    format!("failed to configure AirDrop TLS protocol versions: {e}"),
                )
            })?
            .with_no_client_auth()
            .with_single_cert(cert_chain, private_key)
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::InternalError,
                    format!("failed to load AirDrop server TLS certificate: {e}"),
                )
            })?;

        Ok(TlsAcceptor::from(Arc::new(server_config)))
    }
}

#[derive(Debug)]
struct AirDropCertVerifier {
    expected_fingerprint: Option<String>,
    observed_fingerprint: Arc<StdMutex<Option<String>>>,
}

impl ServerCertVerifier for AirDropCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let observed = sha256_hex(end_entity.as_ref());
        if let Ok(mut guard) = self.observed_fingerprint.lock() {
            *guard = Some(observed.clone());
        }

        if let Some(expected) = &self.expected_fingerprint {
            let expected_norm = normalize_fingerprint(expected);
            if !expected_norm.is_empty() && observed != expected_norm {
                return Err(RustlsError::InvalidCertificate(CertificateError::Other(
                    rustls::OtherError(Arc::new(AirDropFingerprintMismatchError {
                        expected: expected_norm,
                        observed,
                    })),
                )));
            }
        }

        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &ring_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &ring_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ring_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct AirDropFingerprintMismatchError {
    expected: String,
    observed: String,
}

impl std::fmt::Display for AirDropFingerprintMismatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "AirDrop peer TLS certificate fingerprint mismatch: expected {}, observed {}",
            self.expected, self.observed
        )
    }
}

impl std::error::Error for AirDropFingerprintMismatchError {}

pub(crate) fn build_airdrop_tls_connector(
    expected_fingerprint: Option<String>,
) -> CoreResult<(TlsConnector, Arc<StdMutex<Option<String>>>)> {
    let observed = Arc::new(StdMutex::new(None));
    let verifier = Arc::new(AirDropCertVerifier {
        expected_fingerprint,
        observed_fingerprint: Arc::clone(&observed),
    });

    let provider = Arc::new(ring_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to configure AirDrop client TLS versions: {e}"),
            )
        })?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();

    Ok((TlsConnector::from(Arc::new(config)), observed))
}

pub(crate) fn server_name_for_host(host: &str) -> ServerName<'static> {
    ServerName::try_from(host.to_string())
        .unwrap_or_else(|_| ServerName::try_from("localhost").expect("static localhost is valid"))
}

/// Local AirDrop host identity advertised via `/Discover` and `/Ask` responses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirDropLocalInfo {
    pub peer_id: String,
    pub display_name: String,
    pub model_name: String,
    pub device_kind: DeviceKind,
    pub flags: u16,
}

/// Inbound AirDrop `/Ask` transfer offer passed to [`AirDropServerHandler::on_ask`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirDropIncomingAsk {
    pub session_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub sender_model: String,
    pub peer_addr: SocketAddr,
    pub files: Vec<AirDropAskFileEntry>,
    pub items: Vec<AirDropAskItemEntry>,
}

/// Streaming sink invoked while extracting an accepted AirDrop `/Upload`
/// CPIO-gzip archive and inline text/link items.
#[async_trait]
pub trait AirDropUploadSink: Send + Sync {
    async fn on_directory(&mut self, relative_path: &str) -> CoreResult<()>;
    async fn on_file_start(&mut self, relative_path: &str, size_bytes: u64) -> CoreResult<()>;
    async fn on_file_chunk(&mut self, relative_path: &str, chunk: &[u8]) -> CoreResult<()>;
    async fn on_file_complete(&mut self, relative_path: &str) -> CoreResult<()>;
    async fn on_text_item(&mut self, name: &str, kind: ItemKind, text: String) -> CoreResult<()>;
    async fn on_cancel(&mut self);
}

/// Decision returned by [`AirDropServerHandler::on_ask`].
pub enum AirDropAskDecision {
    Accept {
        sink: Box<dyn AirDropUploadSink>,
        limits: CpioExtractLimits,
    },
    Reject(ErrorCode),
}

/// Application-layer callback handler wired into [`AirDropServer`].
#[async_trait]
pub trait AirDropServerHandler: Send + Sync {
    async fn local_info(&self) -> AirDropLocalInfo;
    async fn on_ask(&self, ask: AirDropIncomingAsk) -> AirDropAskDecision;
    async fn on_upload_finished(&self, session_id: &str, result: CoreResult<()>);
}

/// Configuration for [`AirDropServer`].
#[derive(Debug, Clone)]
pub struct AirDropServerConfig {
    pub bind_addr: SocketAddr,
    pub use_tls: bool,
    pub tls_identity: Option<AirDropTlsIdentity>,
    pub request_timeout: Duration,
    pub pending_session_ttl: Duration,
}

impl Default for AirDropServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::UNSPECIFIED,
                AIRDROP_DEFAULT_PORT,
            )),
            use_tls: true,
            tls_identity: None,
            request_timeout: DEFAULT_AIRDROP_REQUEST_TIMEOUT,
            pending_session_ttl: DEFAULT_AIRDROP_PENDING_SESSION_TTL,
        }
    }
}

struct PendingUploadSession {
    session_id: String,
    peer_ip: IpAddr,
    created_at: Instant,
    sink: Box<dyn AirDropUploadSink>,
    limits: CpioExtractLimits,
    inline_items: Vec<AirDropAskItemEntry>,
}

struct PendingSessionStore {
    sessions: HashMap<String, PendingUploadSession>,
    latest_by_ip: HashMap<IpAddr, String>,
}

impl PendingSessionStore {
    fn new() -> Self {
        Self {
            sessions: HashMap::new(),
            latest_by_ip: HashMap::new(),
        }
    }

    fn insert(&mut self, session: PendingUploadSession) {
        let id = session.session_id.clone();
        let ip = session.peer_ip;
        self.sessions.insert(id.clone(), session);
        self.latest_by_ip.insert(ip, id);
    }

    fn take_by_id(&mut self, session_id: &str) -> Option<PendingUploadSession> {
        let session = self.sessions.remove(session_id)?;
        if self
            .latest_by_ip
            .get(&session.peer_ip)
            .is_some_and(|latest| latest == session_id)
        {
            self.latest_by_ip.remove(&session.peer_ip);
        }
        Some(session)
    }

    fn take_by_ip(&mut self, peer_ip: IpAddr) -> Option<PendingUploadSession> {
        let id = self.latest_by_ip.remove(&peer_ip)?;
        self.sessions.remove(&id)
    }

    fn drain_expired(&mut self, ttl: Duration) -> Vec<PendingUploadSession> {
        let now = Instant::now();
        let expired_ids: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, s)| now.duration_since(s.created_at) >= ttl)
            .map(|(k, _)| k.clone())
            .collect();
        let mut drained = Vec::with_capacity(expired_ids.len());
        for id in expired_ids {
            if let Some(s) = self.take_by_id(&id) {
                drained.push(s);
            }
        }
        drained
    }

    fn drain_all(&mut self) -> Vec<PendingUploadSession> {
        self.latest_by_ip.clear();
        self.sessions.drain().map(|(_, s)| s).collect()
    }
}

/// Active AirDrop HTTPS/HTTP server handle.
pub struct AirDropServer {
    local_addr: SocketAddr,
    protocol: String,
    fingerprint: Option<String>,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Option<JoinHandle<()>>,
}

impl AirDropServer {
    /// Binds an [`AirDropServer`] using explicit `config` and dispatches
    /// `POST /Discover`, `POST /Ask`, and `POST /Upload` to `handler`.
    pub async fn bind(
        config: AirDropServerConfig,
        handler: Arc<dyn AirDropServerHandler>,
    ) -> CoreResult<Self> {
        let (protocol, fingerprint, tls_acceptor) = if config.use_tls {
            let identity = match config.tls_identity {
                Some(id) => id,
                None => AirDropTlsIdentity::generate_self_signed()?,
            };
            let acceptor = identity.server_acceptor()?;
            (
                "https".to_string(),
                Some(identity.fingerprint),
                Some(acceptor),
            )
        } else {
            ("http".to_string(), None, None)
        };

        let listener = TcpListener::bind(config.bind_addr).await.map_err(|e| {
            CoreError::new(
                ErrorCode::NetworkUnreachable,
                format!("failed to bind AirDrop server on {}: {e}", config.bind_addr),
            )
        })?;
        let local_addr = listener.local_addr().map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed to read AirDrop server local_addr: {e}"),
            )
        })?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let pending = Arc::new(Mutex::new(PendingSessionStore::new()));
        let request_timeout = config.request_timeout;
        let pending_ttl = config.pending_session_ttl;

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
                        let pending = Arc::clone(&pending);
                        let tls_acceptor = tls_acceptor.clone();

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
                                            pending,
                                            request_timeout,
                                            pending_ttl,
                                        )
                                        .await;
                                    }
                                }
                                None => {
                                    handle_connection(
                                        tcp_stream,
                                        peer_addr,
                                        handler,
                                        pending,
                                        request_timeout,
                                        pending_ttl,
                                    )
                                    .await;
                                }
                            }
                        });
                    }
                }
            }

            // Cancel any unconsumed pending sessions upon server shutdown.
            let stale = {
                let mut store = pending.lock().await;
                store.drain_all()
            };
            for mut sess in stale {
                sess.sink.on_cancel().await;
                handler
                    .on_upload_finished(
                        &sess.session_id,
                        Err(CoreError::new(
                            ErrorCode::TransferCancelledLocal,
                            "AirDrop server shut down before upload completed",
                        )),
                    )
                    .await;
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

    /// Convenience constructor binding an HTTPS (`protocol = "https"`) AirDrop server
    /// with a freshly generated self-signed X.509 certificate.
    pub async fn bind_https(
        bind_addr: SocketAddr,
        handler: Arc<dyn AirDropServerHandler>,
    ) -> CoreResult<Self> {
        Self::bind(
            AirDropServerConfig {
                bind_addr,
                use_tls: true,
                tls_identity: None,
                request_timeout: DEFAULT_AIRDROP_REQUEST_TIMEOUT,
                pending_session_ttl: DEFAULT_AIRDROP_PENDING_SESSION_TTL,
            },
            handler,
        )
        .await
    }

    /// Convenience constructor binding a plain HTTP (`protocol = "http"`) AirDrop server.
    pub async fn bind_http(
        bind_addr: SocketAddr,
        handler: Arc<dyn AirDropServerHandler>,
    ) -> CoreResult<Self> {
        Self::bind(
            AirDropServerConfig {
                bind_addr,
                use_tls: false,
                tls_identity: None,
                request_timeout: DEFAULT_AIRDROP_REQUEST_TIMEOUT,
                pending_session_ttl: DEFAULT_AIRDROP_PENDING_SESSION_TTL,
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

    /// Returns the server's lowercase SHA-256 X.509 certificate fingerprint when
    /// running over HTTPS, or `None` for plain HTTP.
    pub fn fingerprint(&self) -> Option<&str> {
        self.fingerprint.as_deref()
    }

    /// Idempotently shuts down the server accept loop.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for AirDropServer {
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
    handler: Arc<dyn AirDropServerHandler>,
    pending: Arc<Mutex<PendingSessionStore>>,
    request_timeout: Duration,
    pending_ttl: Duration,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = ConnReader::new(read_half);
    let mut conn_session_id: Option<String> = None;

    loop {
        // Opportunistically expire stale pending sessions.
        let expired = {
            let mut store = pending.lock().await;
            store.drain_expired(pending_ttl)
        };
        for mut sess in expired {
            sess.sink.on_cancel().await;
            handler
                .on_upload_finished(
                    &sess.session_id,
                    Err(CoreError::new(
                        ErrorCode::TimeoutOfferExpired,
                        "AirDrop pending upload session expired",
                    )),
                )
                .await;
        }

        let head = match tokio::time::timeout(request_timeout, reader.read_request_head()).await {
            Ok(Ok(Some(head))) => head,
            Ok(Ok(None)) => break, // Clean idle connection close
            Ok(Err(err)) => {
                let _ = write_error_response(&mut write_half, &err, false).await;
                break;
            }
            Err(_) => break,
        };

        let client_wants_close = head
            .headers
            .get("connection")
            .is_some_and(|v| v.to_ascii_lowercase().contains("close"));
        let keep_alive = !client_wants_close;

        if head
            .headers
            .get("expect")
            .is_some_and(|v| v.to_ascii_lowercase().contains("100-continue"))
            && (write_half
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                .await
                .is_err()
                || write_half.flush().await.is_err())
        {
            break;
        }

        match (head.method.as_str(), head.path.as_str()) {
            ("POST", "/Discover") => {
                let body = match tokio::time::timeout(
                    request_timeout,
                    reader.read_bounded_body(&head, AIRDROP_MAX_PLIST_BYTES),
                )
                .await
                {
                    Ok(Ok(bytes)) => bytes,
                    Ok(Err(err)) => {
                        let _ = write_error_response(&mut write_half, &err, false).await;
                        break;
                    }
                    Err(_) => {
                        let err = CoreError::new(
                            ErrorCode::TimeoutTransferIdle,
                            "timed out reading AirDrop /Discover body",
                        );
                        let _ = write_error_response(&mut write_half, &err, false).await;
                        break;
                    }
                };

                if !body.is_empty() {
                    if let Err(err) = decode_bplist::<AirDropDiscoverRequest>(&body) {
                        let _ = write_error_response(&mut write_half, &err, keep_alive).await;
                        if !keep_alive {
                            break;
                        }
                        continue;
                    }
                }

                let local = handler.local_info().await;
                let resp_dto = AirDropDiscoverResponse {
                    receiver_computer_name: local.display_name,
                    receiver_model_name: local.model_name,
                    receiver_media_capabilities: Some(br#"{"Version":1}"#.to_vec()),
                    receiver_record_data: None,
                };
                match encode_bplist(&resp_dto) {
                    Ok(resp_bytes) => {
                        let flags_str = local.flags.to_string();
                        let kind_str = device_kind_header_value(local.device_kind);
                        let extra = [
                            (HEADER_PEER_ID, local.peer_id.as_str()),
                            (HEADER_FLAGS, flags_str.as_str()),
                            (HEADER_DEVICE_KIND, kind_str),
                        ];
                        if write_http_response(
                            &mut write_half,
                            200,
                            Some("application/octet-stream"),
                            &extra,
                            &resp_bytes,
                            keep_alive,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = write_error_response(&mut write_half, &err, false).await;
                        break;
                    }
                }
            }
            ("POST", "/Ask") => {
                let body = match tokio::time::timeout(
                    request_timeout,
                    reader.read_bounded_body(&head, AIRDROP_MAX_PLIST_BYTES),
                )
                .await
                {
                    Ok(Ok(bytes)) => bytes,
                    Ok(Err(err)) => {
                        let _ = write_error_response(&mut write_half, &err, false).await;
                        break;
                    }
                    Err(_) => {
                        let err = CoreError::new(
                            ErrorCode::TimeoutTransferIdle,
                            "timed out reading AirDrop /Ask body",
                        );
                        let _ = write_error_response(&mut write_half, &err, false).await;
                        break;
                    }
                };

                let ask_req: AirDropAskRequest = match decode_bplist(&body) {
                    Ok(req) => req,
                    Err(err) => {
                        let _ = write_error_response(&mut write_half, &err, keep_alive).await;
                        if !keep_alive {
                            break;
                        }
                        continue;
                    }
                };

                if let Err(err) = validate_ask_request(&ask_req) {
                    let _ = write_error_response(&mut write_half, &err, keep_alive).await;
                    if !keep_alive {
                        break;
                    }
                    continue;
                }

                let session_id = Uuid::new_v4().to_string();
                let incoming = AirDropIncomingAsk {
                    session_id: session_id.clone(),
                    sender_id: ask_req.sender_id,
                    sender_name: ask_req.sender_computer_name,
                    sender_model: ask_req.sender_model_name,
                    peer_addr,
                    files: ask_req.files,
                    items: ask_req.items.clone(),
                };

                match handler.on_ask(incoming).await {
                    AirDropAskDecision::Accept { sink, limits } => {
                        {
                            let mut store = pending.lock().await;
                            store.insert(PendingUploadSession {
                                session_id: session_id.clone(),
                                peer_ip: peer_addr.ip(),
                                created_at: Instant::now(),
                                sink,
                                limits,
                                inline_items: ask_req.items,
                            });
                        }
                        conn_session_id = Some(session_id.clone());

                        let local = handler.local_info().await;
                        let resp_dto = AirDropAskResponse {
                            receiver_computer_name: local.display_name,
                            receiver_model_name: local.model_name,
                        };
                        match encode_bplist(&resp_dto) {
                            Ok(resp_bytes) => {
                                let extra = [(AIRDROP_SESSION_HEADER, session_id.as_str())];
                                if write_http_response(
                                    &mut write_half,
                                    200,
                                    Some("application/octet-stream"),
                                    &extra,
                                    &resp_bytes,
                                    keep_alive,
                                )
                                .await
                                .is_err()
                                {
                                    break;
                                }
                            }
                            Err(err) => {
                                let _ = write_error_response(&mut write_half, &err, false).await;
                                break;
                            }
                        }
                    }
                    AirDropAskDecision::Reject(code) => {
                        let err = CoreError::new(code, format!("AirDrop /Ask rejected: {}", code));
                        let _ = write_error_response(&mut write_half, &err, keep_alive).await;
                    }
                }
            }
            ("POST", "/Upload") => {
                let header_session = head
                    .headers
                    .get(&AIRDROP_SESSION_HEADER.to_ascii_lowercase())
                    .cloned();

                let pending_session = {
                    let mut store = pending.lock().await;
                    if let Some(ref sid) = header_session {
                        store.take_by_id(sid)
                    } else if let Some(ref sid) = conn_session_id {
                        store.take_by_id(sid)
                    } else {
                        store.take_by_ip(peer_addr.ip())
                    }
                };

                let Some(mut session) = pending_session else {
                    let err = CoreError::new(
                        ErrorCode::TransferNotFound,
                        "no accepted AirDrop /Ask session found for /Upload",
                    );
                    let _ = write_error_response(&mut write_half, &err, false).await;
                    break;
                };

                if conn_session_id.as_deref() == Some(session.session_id.as_str()) {
                    conn_session_id = None;
                }

                let (extract_res, stream_fully_drained) = {
                    let mut body_stream = reader.streaming_body(&head);
                    let res = extract_cpio_gzip_stream(
                        &mut body_stream,
                        session.limits,
                        session.sink.as_mut(),
                    )
                    .await;
                    (res, body_stream.is_eof())
                };

                let final_res: CoreResult<()> = match extract_res {
                    Ok(_entries) => {
                        let mut text_res = Ok(());
                        for item in session.inline_items {
                            if let Some(text) = item.inline_text {
                                if let Err(err) = session
                                    .sink
                                    .on_text_item(&item.name, item.item_kind, text)
                                    .await
                                {
                                    text_res = Err(err);
                                    break;
                                }
                            }
                        }
                        text_res
                    }
                    Err(err) => Err(err),
                };

                match final_res {
                    Ok(()) => {
                        handler
                            .on_upload_finished(&session.session_id, Ok(()))
                            .await;
                        let can_keep_alive = keep_alive && stream_fully_drained;
                        let _ = write_http_response(
                            &mut write_half,
                            200,
                            None,
                            &[],
                            b"",
                            can_keep_alive,
                        )
                        .await;
                        if !can_keep_alive {
                            break;
                        }
                    }
                    Err(err) => {
                        session.sink.on_cancel().await;
                        // Translate mid-stream peer disconnect to TransferCancelledRemote for
                        // receiver observability, while preserving explicit security/cancel codes.
                        let reported_err = if err.code == ErrorCode::ConnectionReset {
                            CoreError::new(
                                ErrorCode::TransferCancelledRemote,
                                format!(
                                    "AirDrop upload interrupted by remote peer: {}",
                                    err.message
                                ),
                            )
                        } else {
                            err.clone()
                        };
                        handler
                            .on_upload_finished(&session.session_id, Err(reported_err))
                            .await;

                        // When the receiver's own sink cancelled locally, tell the remote sender
                        // that the transfer was cancelled remotely.
                        let wire_err = if err.code == ErrorCode::TransferCancelledLocal {
                            CoreError::new(
                                ErrorCode::TransferCancelledRemote,
                                "AirDrop upload cancelled by receiver",
                            )
                        } else {
                            err
                        };
                        let _ = write_error_response(&mut write_half, &wire_err, false).await;
                        let _ = write_half.shutdown().await;
                        break;
                    }
                }
            }
            (_, "/Discover" | "/Ask" | "/Upload") => {
                let _ = write_http_response(
                    &mut write_half,
                    405,
                    None,
                    &[],
                    b"method not allowed",
                    keep_alive,
                )
                .await;
            }
            _ => {
                let _ = write_http_response(
                    &mut write_half,
                    404,
                    None,
                    &[],
                    b"endpoint not found",
                    keep_alive,
                )
                .await;
            }
        }

        if !keep_alive {
            break;
        }
    }
}

/// Maps a canonical DazzDrop [`ErrorCode`] to the corresponding AirDrop HTTP status code.
pub fn map_error_code_to_http_status(code: ErrorCode) -> u16 {
    match code {
        ErrorCode::TransferRejectedByUser => 401,
        ErrorCode::TransferRejectedByPolicy => 403,
        ErrorCode::TransferNotFound => 404,
        ErrorCode::TransferCancelledLocal
        | ErrorCode::TransferCancelledRemote
        | ErrorCode::InvalidStateTransition => 409,
        ErrorCode::RateLimited => 429,
        ErrorCode::StorageInsufficientSpace => 507,
        ErrorCode::PathTraversalRejected
        | ErrorCode::PathSymlinkRejected
        | ErrorCode::PathInvalidName
        | ErrorCode::InvalidArgument
        | ErrorCode::ManifestLimitExceeded
        | ErrorCode::AdapterProtocolIncompatible
        | ErrorCode::ProtocolMalformedFrame
        | ErrorCode::IntegritySizeMismatch
        | ErrorCode::IntegrityHashMismatch => 400,
        _ => 500,
    }
}

fn device_kind_header_value(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Mobile => "mobile",
        DeviceKind::WebGuest => "web_guest",
        DeviceKind::Desktop => "desktop",
    }
}

async fn write_error_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    err: &CoreError,
    keep_alive: bool,
) -> CoreResult<()> {
    let status = map_error_code_to_http_status(err.code);
    let extra = [(HEADER_ERROR_CODE, err.code.as_str())];
    write_http_response(
        writer,
        status,
        Some("text/plain; charset=utf-8"),
        &extra,
        err.message.as_bytes(),
        keep_alive,
    )
    .await
}

async fn write_http_response<W: AsyncWrite + Unpin>(
    writer: &mut W,
    status: u16,
    content_type: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: &[u8],
    keep_alive: bool,
) -> CoreResult<()> {
    let reason = status_reason(status);
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nConnection: {conn}\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(ct) = content_type {
        head.push_str(&format!("Content-Type: {ct}\r\n"));
    }
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");

    writer.write_all(head.as_bytes()).await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("write AirDrop response head: {e}"),
        )
    })?;
    if !body.is_empty() {
        writer.write_all(body).await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("write AirDrop response body: {e}"),
            )
        })?;
    }
    writer.flush().await.map_err(|e| {
        CoreError::new(
            ErrorCode::ConnectionReset,
            format!("flush AirDrop response: {e}"),
        )
    })?;
    Ok(())
}

// -----------------------------------------------------------------------------
// Keep-alive HTTP/1.1 connection reader + streaming request/response helpers
// -----------------------------------------------------------------------------

pub(crate) struct AirDropHttpHead {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub content_length: Option<u64>,
    pub chunked: bool,
}

pub(crate) struct AirDropHttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

pub(crate) struct ConnReader<R> {
    inner: R,
    buf: Vec<u8>,
    pos: usize,
}

impl<R: AsyncRead + Unpin> ConnReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            buf: Vec::with_capacity(4096),
            pos: 0,
        }
    }

    fn buffered(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    fn consume(&mut self, n: usize) {
        self.pos += n;
        if self.pos >= self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
    }

    async fn fill_buf(&mut self) -> CoreResult<usize> {
        if self.pos > 0 {
            if self.pos >= self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            } else if self.pos > 4096 {
                self.buf.drain(..self.pos);
                self.pos = 0;
            }
        }
        let mut tmp = vec![0u8; 8192];
        let n = self.inner.read(&mut tmp).await.map_err(|e| {
            CoreError::new(
                ErrorCode::ConnectionReset,
                format!("failed reading AirDrop HTTP stream: {e}"),
            )
        })?;
        if n > 0 {
            self.buf.extend_from_slice(&tmp[..n]);
        }
        Ok(n)
    }

    /// Reads the next HTTP/1.1 request head, returning `Ok(None)` on clean idle EOF.
    pub(crate) async fn read_request_head(&mut self) -> CoreResult<Option<AirDropHttpHead>> {
        let Some(header_bytes) = self.read_header_block(true).await? else {
            return Ok(None);
        };
        let header_str = std::str::from_utf8(&header_bytes).map_err(|_| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "AirDrop HTTP request headers are not valid UTF-8",
            )
        })?;
        let mut lines = header_str.split("\r\n");
        let request_line = lines.next().ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "missing AirDrop HTTP request line",
            )
        })?;
        let mut parts = request_line.split_whitespace();
        let method = parts
            .next()
            .ok_or_else(|| {
                CoreError::new(ErrorCode::ProtocolMalformedFrame, "missing HTTP method")
            })?
            .to_string();
        let target = parts.next().ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "missing HTTP request target",
            )
        })?;
        let version = parts.next().ok_or_else(|| {
            CoreError::new(ErrorCode::ProtocolMalformedFrame, "missing HTTP version")
        })?;
        if !version.starts_with("HTTP/1.") {
            return Err(CoreError::new(
                ErrorCode::ProtocolVersionUnsupported,
                format!("unsupported HTTP version '{version}'"),
            ));
        }

        let path = target.split('?').next().unwrap_or(target).to_string();
        let headers = parse_headers(lines)?;
        let chunked = headers
            .get("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        let content_length = match headers.get("content-length") {
            Some(v) => Some(v.trim().parse::<u64>().map_err(|_| {
                CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("invalid Content-Length header '{v}'"),
                )
            })?),
            None => None,
        };

        Ok(Some(AirDropHttpHead {
            method,
            path,
            headers,
            content_length,
            chunked,
        }))
    }

    /// Reads an HTTP/1.1 response (skipping any interim `100 Continue` responses).
    pub(crate) async fn read_response(
        &mut self,
        max_body_bytes: usize,
    ) -> CoreResult<AirDropHttpResponse> {
        loop {
            let header_bytes = self.read_header_block(false).await?.ok_or_else(|| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    "peer closed connection before sending AirDrop HTTP response",
                )
            })?;
            let header_str = std::str::from_utf8(&header_bytes).map_err(|_| {
                CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    "AirDrop HTTP response headers are not valid UTF-8",
                )
            })?;
            let mut lines = header_str.split("\r\n");
            let status_line = lines.next().ok_or_else(|| {
                CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    "missing AirDrop HTTP response status line",
                )
            })?;
            let mut parts = status_line.split_whitespace();
            let version = parts.next().unwrap_or("");
            if !version.starts_with("HTTP/1.") {
                return Err(CoreError::new(
                    ErrorCode::AdapterProtocolIncompatible,
                    format!("unexpected HTTP response version '{version}'"),
                ));
            }
            let status = parts
                .next()
                .and_then(|s| s.parse::<u16>().ok())
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!("invalid HTTP status line '{status_line}'"),
                    )
                })?;

            let headers = parse_headers(lines)?;
            if status == 100 {
                continue;
            }

            let chunked = headers
                .get("transfer-encoding")
                .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
            let content_length = match headers.get("content-length") {
                Some(v) => Some(v.trim().parse::<u64>().map_err(|_| {
                    CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!("invalid response Content-Length '{v}'"),
                    )
                })?),
                None => None,
            };

            let body = if status == 204 || status == 304 {
                Vec::new()
            } else if chunked || content_length.is_some() {
                let head = AirDropHttpHead {
                    method: String::new(),
                    path: String::new(),
                    headers: HashMap::new(),
                    content_length,
                    chunked,
                };
                self.read_bounded_body(&head, max_body_bytes).await?
            } else {
                // Connection: close without Content-Length -> read until EOF.
                let mut out = self.buffered().to_vec();
                self.buf.clear();
                self.pos = 0;
                if out.len() > max_body_bytes {
                    return Err(CoreError::new(
                        ErrorCode::ManifestLimitExceeded,
                        format!("AirDrop response body exceeds limit {max_body_bytes}"),
                    ));
                }
                let mut scratch = vec![0u8; 4096];
                loop {
                    let n = self.inner.read(&mut scratch).await.map_err(|e| {
                        CoreError::new(
                            ErrorCode::ConnectionReset,
                            format!("failed reading AirDrop response body: {e}"),
                        )
                    })?;
                    if n == 0 {
                        break;
                    }
                    if out.len().saturating_add(n) > max_body_bytes {
                        return Err(CoreError::new(
                            ErrorCode::ManifestLimitExceeded,
                            format!("AirDrop response body exceeds limit {max_body_bytes}"),
                        ));
                    }
                    out.extend_from_slice(&scratch[..n]);
                }
                out
            };

            return Ok(AirDropHttpResponse {
                status,
                headers,
                body,
            });
        }
    }

    pub(crate) fn streaming_body<'a>(&'a mut self, head: &AirDropHttpHead) -> StreamingBody<'a, R> {
        let mode = if head.chunked {
            BodyMode::Chunked(ChunkedState::ReadingSizeLine)
        } else {
            let len = head.content_length.unwrap_or(0);
            if len == 0 {
                BodyMode::Eof
            } else {
                BodyMode::Fixed { remaining: len }
            }
        };
        StreamingBody { reader: self, mode }
    }

    pub(crate) async fn read_bounded_body(
        &mut self,
        head: &AirDropHttpHead,
        max_bytes: usize,
    ) -> CoreResult<Vec<u8>> {
        if let Some(len) = head.content_length {
            if !head.chunked && len > max_bytes as u64 {
                return Err(CoreError::new(
                    ErrorCode::ManifestLimitExceeded,
                    format!("AirDrop HTTP body {len} exceeds limit {max_bytes}"),
                ));
            }
        }
        let mut body = self.streaming_body(head);
        let mut out = Vec::new();
        let mut scratch = vec![0u8; 8192];
        loop {
            let n = body.read(&mut scratch).await.map_err(|e| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    format!("failed reading AirDrop HTTP body: {e}"),
                )
            })?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > max_bytes {
                return Err(CoreError::new(
                    ErrorCode::ManifestLimitExceeded,
                    format!("AirDrop HTTP body exceeds limit {max_bytes}"),
                ));
            }
            out.extend_from_slice(&scratch[..n]);
        }
        Ok(out)
    }

    async fn read_header_block(&mut self, allow_clean_eof: bool) -> CoreResult<Option<Vec<u8>>> {
        loop {
            if let Some(idx) = find_header_end(self.buffered()) {
                let header = self.buffered()[..idx].to_vec();
                self.consume(idx + 4);
                return Ok(Some(header));
            }
            if self.buffered().len() >= MAX_HTTP_HEADER_BYTES {
                return Err(CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    "AirDrop HTTP headers exceed maximum allowed length",
                ));
            }
            let n = self.fill_buf().await?;
            if n == 0 {
                if allow_clean_eof && self.buffered().is_empty() {
                    return Ok(None);
                }
                return Err(CoreError::new(
                    ErrorCode::ConnectionReset,
                    "peer closed connection before sending complete HTTP headers",
                ));
            }
        }
    }
}

enum BodyMode {
    Fixed { remaining: u64 },
    Chunked(ChunkedState),
    Eof,
}

enum ChunkedState {
    ReadingSizeLine,
    ReadingData { remaining: u64 },
    ReadingDataCrlf { skipped: u8 },
    ReadingTrailers,
    Done,
}

pub(crate) struct StreamingBody<'a, R> {
    reader: &'a mut ConnReader<R>,
    mode: BodyMode,
}

impl<R> StreamingBody<'_, R> {
    pub(crate) fn is_eof(&self) -> bool {
        matches!(
            self.mode,
            BodyMode::Eof | BodyMode::Chunked(ChunkedState::Done)
        )
    }
}

impl<R: AsyncRead + Unpin> StreamingBody<'_, R> {
    fn poll_fill_inner(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        if self.reader.pos > 0 && self.reader.pos >= self.reader.buf.len() {
            self.reader.buf.clear();
            self.reader.pos = 0;
        } else if self.reader.pos > 4096 {
            self.reader.buf.drain(..self.reader.pos);
            self.reader.pos = 0;
        }

        let mut tmp = [0u8; 8192];
        let mut read_buf = ReadBuf::new(&mut tmp);
        match Pin::new(&mut self.reader.inner).poll_read(cx, &mut read_buf) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {
                let n = read_buf.filled().len();
                if n > 0 {
                    self.reader.buf.extend_from_slice(read_buf.filled());
                }
                Poll::Ready(Ok(n))
            }
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for StreamingBody<'_, R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }

        loop {
            match &mut this.mode {
                BodyMode::Eof => return Poll::Ready(Ok(())),
                BodyMode::Fixed { remaining } => {
                    if *remaining == 0 {
                        this.mode = BodyMode::Eof;
                        return Poll::Ready(Ok(()));
                    }
                    let available = this.reader.buffered().len();
                    if available > 0 {
                        let to_copy = (available as u64)
                            .min(*remaining)
                            .min(out.remaining() as u64)
                            as usize;
                        out.put_slice(&this.reader.buffered()[..to_copy]);
                        this.reader.consume(to_copy);
                        if let BodyMode::Fixed { remaining } = &mut this.mode {
                            *remaining -= to_copy as u64;
                            if *remaining == 0 {
                                this.mode = BodyMode::Eof;
                            }
                        }
                        return Poll::Ready(Ok(()));
                    }

                    let cap = (*remaining).min(out.remaining() as u64) as usize;
                    let mut limited = out.take(cap);
                    let before = limited.filled().len();
                    match Pin::new(&mut this.reader.inner).poll_read(cx, &mut limited) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Ready(Ok(())) => {
                            let n = limited.filled().len() - before;
                            if n == 0 {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "truncated fixed-length AirDrop HTTP body",
                                )));
                            }
                            out.advance(n);
                            if let BodyMode::Fixed { remaining } = &mut this.mode {
                                *remaining -= n as u64;
                                if *remaining == 0 {
                                    this.mode = BodyMode::Eof;
                                }
                            }
                            return Poll::Ready(Ok(()));
                        }
                    }
                }
                BodyMode::Chunked(state) => match state {
                    ChunkedState::Done => {
                        this.mode = BodyMode::Eof;
                        return Poll::Ready(Ok(()));
                    }
                    ChunkedState::ReadingSizeLine => {
                        if let Some(crlf_idx) = find_crlf(this.reader.buffered()) {
                            let line = std::str::from_utf8(&this.reader.buffered()[..crlf_idx])
                                .map_err(|_| {
                                    io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        "non-UTF8 chunk size line",
                                    )
                                })?
                                .trim();
                            let size_hex = line.split(';').next().unwrap_or("").trim();
                            let chunk_len = u64::from_str_radix(size_hex, 16).map_err(|_| {
                                io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    format!("invalid HTTP chunk size '{size_hex}'"),
                                )
                            })?;
                            this.reader.consume(crlf_idx + 2);
                            this.mode = if chunk_len == 0 {
                                BodyMode::Chunked(ChunkedState::ReadingTrailers)
                            } else {
                                BodyMode::Chunked(ChunkedState::ReadingData {
                                    remaining: chunk_len,
                                })
                            };
                            continue;
                        }
                        if this.reader.buffered().len() > 1024 {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "HTTP chunk size line too long",
                            )));
                        }
                        match this.poll_fill_inner(cx) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "unexpected EOF reading chunk size",
                                )));
                            }
                            Poll::Ready(Ok(_)) => continue,
                        }
                    }
                    ChunkedState::ReadingData { remaining } => {
                        let rem = *remaining;
                        if rem == 0 {
                            this.mode =
                                BodyMode::Chunked(ChunkedState::ReadingDataCrlf { skipped: 0 });
                            continue;
                        }
                        let available = this.reader.buffered().len();
                        if available > 0 {
                            let to_copy =
                                (available as u64).min(rem).min(out.remaining() as u64) as usize;
                            out.put_slice(&this.reader.buffered()[..to_copy]);
                            this.reader.consume(to_copy);
                            let next_rem = rem - to_copy as u64;
                            this.mode = if next_rem == 0 {
                                BodyMode::Chunked(ChunkedState::ReadingDataCrlf { skipped: 0 })
                            } else {
                                BodyMode::Chunked(ChunkedState::ReadingData {
                                    remaining: next_rem,
                                })
                            };
                            return Poll::Ready(Ok(()));
                        }
                        match this.poll_fill_inner(cx) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "unexpected EOF inside HTTP chunk",
                                )));
                            }
                            Poll::Ready(Ok(_)) => continue,
                        }
                    }
                    ChunkedState::ReadingDataCrlf { skipped } => {
                        let skipped_val = *skipped;
                        let need = 2usize.saturating_sub(skipped_val as usize);
                        let available = this.reader.buffered().len();
                        if available >= need {
                            let slice = &this.reader.buffered()[..need];
                            let valid =
                                matches!((skipped_val, slice), (0, [b'\r', b'\n']) | (1, [b'\n']));
                            if !valid {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "missing CRLF after HTTP chunk data",
                                )));
                            }
                            this.reader.consume(need);
                            this.mode = BodyMode::Chunked(ChunkedState::ReadingSizeLine);
                            continue;
                        } else if available == 1 && skipped_val == 0 {
                            if this.reader.buffered()[0] != b'\r' {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "expected CR after HTTP chunk data",
                                )));
                            }
                            this.reader.consume(1);
                            this.mode =
                                BodyMode::Chunked(ChunkedState::ReadingDataCrlf { skipped: 1 });
                        }
                        match this.poll_fill_inner(cx) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "unexpected EOF reading chunk terminator",
                                )));
                            }
                            Poll::Ready(Ok(_)) => continue,
                        }
                    }
                    ChunkedState::ReadingTrailers => {
                        if let Some(crlf_idx) = find_crlf(this.reader.buffered()) {
                            this.reader.consume(crlf_idx + 2);
                            if crlf_idx == 0 {
                                this.mode = BodyMode::Chunked(ChunkedState::Done);
                            }
                            continue;
                        }
                        if this.reader.buffered().len() > MAX_HTTP_HEADER_BYTES {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "HTTP chunk trailers too large",
                            )));
                        }
                        match this.poll_fill_inner(cx) {
                            Poll::Pending => return Poll::Pending,
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "unexpected EOF reading chunk trailers",
                                )));
                            }
                            Poll::Ready(Ok(_)) => continue,
                        }
                    }
                },
            }
        }
    }
}

fn parse_headers<'a>(lines: impl Iterator<Item = &'a str>) -> CoreResult<HashMap<String, String>> {
    let mut headers = HashMap::new();
    let mut count = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        count += 1;
        if count > MAX_HTTP_HEADERS {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "too many AirDrop HTTP headers",
            ));
        }
        let (name, value) = line.split_once(':').ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("malformed AirDrop HTTP header line '{line}'"),
            )
        })?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    Ok(headers)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\r\n")
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        507 => "Insufficient Storage",
        _ => "Status",
    }
}
