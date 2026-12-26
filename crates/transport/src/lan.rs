//! DazzDrop Protocol v1 end-to-end encrypted direct LAN TCP transport
//! (`specs/transport.md` §2, §3.4, §6; `specs/protocol.md` §4 & §6.1).
//!
//! Provides:
//! - Mutual Ed25519 + X25519 + HKDF-SHA256 + ChaCha20-Poly1305 authenticated
//!   streams ([`EncryptedPeerStream`], [`EncryptedPeerReader`], [`EncryptedPeerWriter`])
//! - Client dialing and active endpoint probing ([`connect_lan_peer`], [`probe_lan_peer`])
//! - Concurrent inbound TCP server ([`DazzDropLanServer`])
//! - Reusable chunked file and byte/text streaming helpers with incremental
//!   SHA-256 verification, size checking, progress ticks, and mid-stream cancellation.

use std::fmt;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use dazzdrop_core::{CoreError, CoreResult, DeviceKind, ErrorCode};
use dazzdrop_protocol::{
    compute_handshake_transcript_hash, compute_key_fingerprint, decode_chunk_body,
    decode_encrypted_frame, decode_encrypted_frame_header, decode_json_payload,
    decode_plain_frame_header, decode_public_key_b64, derive_session_keys, encode_chunk_body,
    encode_encrypted_frame, encode_json_payload, encode_plain_frame, AeadChannel, CancelPayload,
    EphemeralKeypair, HandshakePurpose, HandshakeRole, HelloAckPayload, HelloPayload,
    IdentityKeypair, ItemDonePayload, Sha256Hasher, WireErrorPayload, WireFrameKind,
    DEFAULT_CHUNK_SIZE, ENCRYPTED_FRAME_HEADER_LEN, PLAIN_FRAME_HEADER_LEN, PROTOCOL_VERSION,
};
use rand::rngs::OsRng;
use rand::RngCore as _;
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex, RwLock, Semaphore};
use tokio::task::{JoinHandle, JoinSet};

/// Default handshake timeout applied by [`DazzDropLanServer`] for incoming connections.
pub const DEFAULT_LAN_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

const MAX_CONCURRENT_SERVER_HANDSHAKES: usize = 64;

/// Local device metadata announced during an DazzDrop v1 LAN handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalLanPeerInfo {
    pub device_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
}

/// Cryptographically authenticated remote peer identity established by the
/// DazzDrop v1 Ed25519 + X25519 handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentityInfo {
    pub device_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
    pub identity_public_key: String,
    pub key_fingerprint: String,
    pub purpose: HandshakePurpose,
    pub peer_addr: SocketAddr,
}

/// Incremental transfer progress update emitted during file/text streaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferProgressTick {
    pub transfer_id: String,
    pub item_id: String,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
}

/// Authenticated, ChaCha20-Poly1305 AEAD-encrypted peer-to-peer TCP stream.
pub struct EncryptedPeerStream {
    stream: TcpStream,
    channel: AeadChannel,
    peer: PeerIdentityInfo,
}

impl fmt::Debug for EncryptedPeerStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncryptedPeerStream")
            .field("peer", &self.peer)
            .field("channel", &self.channel)
            .finish()
    }
}

impl EncryptedPeerStream {
    /// Performs the DazzDrop v1 Initiator handshake over an established `TcpStream`.
    pub async fn handshake_initiator(
        mut stream: TcpStream,
        peer_addr: SocketAddr,
        local_info: &LocalLanPeerInfo,
        keypair: &IdentityKeypair,
        purpose: HandshakePurpose,
    ) -> CoreResult<Self> {
        let _ = stream.set_nodelay(true);
        let local_eph = EphemeralKeypair::generate();

        let init_hello = HelloPayload {
            protocol_version: PROTOCOL_VERSION,
            device_id: local_info.device_id.clone(),
            display_name: local_info.display_name.clone(),
            device_kind: local_info.device_kind,
            identity_public_key: keypair.public_key_b64(),
            ephemeral_public_key: local_eph.public_key_b64(),
            nonce: generate_handshake_nonce(),
            purpose,
        };
        let init_hello_bytes = encode_json_payload(&init_hello)?;
        write_plain_frame(&mut stream, WireFrameKind::Hello, &init_hello_bytes).await?;

        let (resp_kind, resp_hello_bytes) = read_plain_frame(&mut stream).await?;
        match resp_kind {
            WireFrameKind::Hello => {}
            WireFrameKind::Error => {
                let err_payload: WireErrorPayload = decode_json_payload(&resp_hello_bytes)?;
                return Err(CoreError::new(err_payload.code, err_payload.message));
            }
            other => {
                return Err(CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("expected HELLO frame from responder, got {other}"),
                ));
            }
        }

        let resp_hello: HelloPayload = decode_json_payload(&resp_hello_bytes)?;
        if resp_hello.protocol_version != PROTOCOL_VERSION {
            let msg = format!(
                "unsupported protocol version {} (expected {})",
                resp_hello.protocol_version, PROTOCOL_VERSION
            );
            let _ =
                send_plain_error(&mut stream, ErrorCode::ProtocolVersionUnsupported, &msg).await;
            return Err(CoreError::new(ErrorCode::ProtocolVersionUnsupported, msg));
        }

        let (peer_id_pub_bytes, peer_eph_pub_bytes) = validate_hello_payload(&resp_hello)?;

        let transcript_hash =
            compute_handshake_transcript_hash(&init_hello_bytes, &resp_hello_bytes);
        let shared_secret = local_eph.diffie_hellman(peer_eph_pub_bytes);
        let session_keys =
            derive_session_keys(&shared_secret, &transcript_hash, HandshakeRole::Initiator)?;
        let mut channel = AeadChannel::new(&session_keys);

        let init_ack = HelloAckPayload {
            signature: keypair.sign_b64(&transcript_hash),
        };
        let init_ack_bytes = encode_json_payload(&init_ack)?;
        write_encrypted_frame(
            &mut stream,
            &mut channel,
            WireFrameKind::HelloAck,
            &init_ack_bytes,
        )
        .await?;

        let (ack_kind, ack_plaintext) = read_encrypted_frame(&mut stream, &mut channel).await?;
        match ack_kind {
            WireFrameKind::HelloAck => {}
            WireFrameKind::Error => {
                let err_payload: WireErrorPayload = decode_json_payload(&ack_plaintext)?;
                return Err(CoreError::new(err_payload.code, err_payload.message));
            }
            other => {
                return Err(CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("expected encrypted HELLO_ACK frame from responder, got {other}"),
                ));
            }
        }

        let resp_ack: HelloAckPayload = decode_json_payload(&ack_plaintext)?;
        IdentityKeypair::verify_signature_b64(
            &resp_hello.identity_public_key,
            &transcript_hash,
            &resp_ack.signature,
        )?;

        let peer = PeerIdentityInfo {
            device_id: resp_hello.device_id,
            display_name: resp_hello.display_name,
            device_kind: resp_hello.device_kind,
            identity_public_key: resp_hello.identity_public_key,
            key_fingerprint: compute_key_fingerprint(&peer_id_pub_bytes),
            purpose: resp_hello.purpose,
            peer_addr,
        };

        Ok(Self {
            stream,
            channel,
            peer,
        })
    }

    /// Performs the DazzDrop v1 Responder handshake over an accepted `TcpStream`.
    pub async fn handshake_responder(
        mut stream: TcpStream,
        peer_addr: SocketAddr,
        local_info: &LocalLanPeerInfo,
        keypair: &IdentityKeypair,
    ) -> CoreResult<Self> {
        let _ = stream.set_nodelay(true);

        let (init_kind, init_hello_bytes) = read_plain_frame(&mut stream).await?;
        if init_kind != WireFrameKind::Hello {
            let msg = format!("expected HELLO frame from initiator, got {init_kind}");
            let _ = send_plain_error(&mut stream, ErrorCode::ProtocolMalformedFrame, &msg).await;
            return Err(CoreError::new(ErrorCode::ProtocolMalformedFrame, msg));
        }

        let init_hello: HelloPayload = decode_json_payload(&init_hello_bytes)?;
        if init_hello.protocol_version != PROTOCOL_VERSION {
            let msg = format!(
                "unsupported protocol version {} (expected {})",
                init_hello.protocol_version, PROTOCOL_VERSION
            );
            let _ =
                send_plain_error(&mut stream, ErrorCode::ProtocolVersionUnsupported, &msg).await;
            return Err(CoreError::new(ErrorCode::ProtocolVersionUnsupported, msg));
        }

        let (peer_id_pub_bytes, peer_eph_pub_bytes) = validate_hello_payload(&init_hello)?;

        let local_eph = EphemeralKeypair::generate();
        let resp_hello = HelloPayload {
            protocol_version: PROTOCOL_VERSION,
            device_id: local_info.device_id.clone(),
            display_name: local_info.display_name.clone(),
            device_kind: local_info.device_kind,
            identity_public_key: keypair.public_key_b64(),
            ephemeral_public_key: local_eph.public_key_b64(),
            nonce: generate_handshake_nonce(),
            purpose: init_hello.purpose,
        };
        let resp_hello_bytes = encode_json_payload(&resp_hello)?;
        write_plain_frame(&mut stream, WireFrameKind::Hello, &resp_hello_bytes).await?;

        let transcript_hash =
            compute_handshake_transcript_hash(&init_hello_bytes, &resp_hello_bytes);
        let shared_secret = local_eph.diffie_hellman(peer_eph_pub_bytes);
        let session_keys =
            derive_session_keys(&shared_secret, &transcript_hash, HandshakeRole::Responder)?;
        let mut channel = AeadChannel::new(&session_keys);

        let (ack_kind, ack_plaintext) = read_encrypted_frame(&mut stream, &mut channel).await?;
        match ack_kind {
            WireFrameKind::HelloAck => {}
            WireFrameKind::Error => {
                let err_payload: WireErrorPayload = decode_json_payload(&ack_plaintext)?;
                return Err(CoreError::new(err_payload.code, err_payload.message));
            }
            other => {
                return Err(CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("expected encrypted HELLO_ACK frame from initiator, got {other}"),
                ));
            }
        }

        let init_ack: HelloAckPayload = decode_json_payload(&ack_plaintext)?;
        if let Err(err) = IdentityKeypair::verify_signature_b64(
            &init_hello.identity_public_key,
            &transcript_hash,
            &init_ack.signature,
        ) {
            let _ = write_encrypted_frame(
                &mut stream,
                &mut channel,
                WireFrameKind::Error,
                &encode_json_payload(&WireErrorPayload {
                    code: err.code,
                    message: err.message.clone(),
                })
                .unwrap_or_default(),
            )
            .await;
            return Err(err);
        }

        let resp_ack = HelloAckPayload {
            signature: keypair.sign_b64(&transcript_hash),
        };
        let resp_ack_bytes = encode_json_payload(&resp_ack)?;
        write_encrypted_frame(
            &mut stream,
            &mut channel,
            WireFrameKind::HelloAck,
            &resp_ack_bytes,
        )
        .await?;

        let peer = PeerIdentityInfo {
            device_id: init_hello.device_id,
            display_name: init_hello.display_name,
            device_kind: init_hello.device_kind,
            identity_public_key: init_hello.identity_public_key,
            key_fingerprint: compute_key_fingerprint(&peer_id_pub_bytes),
            purpose: init_hello.purpose,
            peer_addr,
        };

        Ok(Self {
            stream,
            channel,
            peer,
        })
    }

    /// Returns the authenticated peer identity metadata.
    pub fn peer(&self) -> &PeerIdentityInfo {
        &self.peer
    }

    /// Returns the 6-digit `"NNN-NNN"` Short Authentication String bound to this
    /// session's handshake transcript.
    pub fn sas_code(&self) -> &str {
        self.channel.sas_code()
    }

    /// Encrypts and writes a framed wire payload.
    pub async fn send_frame(&mut self, kind: WireFrameKind, payload: &[u8]) -> CoreResult<()> {
        write_encrypted_frame(&mut self.stream, &mut self.channel, kind, payload).await
    }

    /// Serializes `value` as compact JSON and sends it as an encrypted frame.
    pub async fn send_json<T: Serialize>(
        &mut self,
        kind: WireFrameKind,
        value: &T,
    ) -> CoreResult<()> {
        let payload = encode_json_payload(value)?;
        self.send_frame(kind, &payload).await
    }

    /// Reads and AEAD-decrypts the next wire frame from the peer.
    pub async fn recv_frame(&mut self) -> CoreResult<(WireFrameKind, Vec<u8>)> {
        read_encrypted_frame(&mut self.stream, &mut self.channel).await
    }

    /// Reads and AEAD-decrypts the next wire frame, returning
    /// [`ErrorCode::TimeoutTransferIdle`] if `timeout` elapses first.
    pub async fn recv_frame_with_timeout(
        &mut self,
        timeout: Duration,
    ) -> CoreResult<(WireFrameKind, Vec<u8>)> {
        tokio::time::timeout(timeout, self.recv_frame())
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutTransferIdle,
                    "timed out waiting for peer wire frame",
                )
            })?
    }

    /// Reads the next encrypted frame, asserts it has `expected_kind`, and
    /// deserializes its JSON payload into `T`.
    pub async fn recv_json<T: DeserializeOwned>(
        &mut self,
        expected_kind: WireFrameKind,
    ) -> CoreResult<T> {
        let (kind, payload) = self.recv_frame().await?;
        if kind == WireFrameKind::Error && expected_kind != WireFrameKind::Error {
            let err_payload: WireErrorPayload = decode_json_payload(&payload)?;
            return Err(CoreError::new(err_payload.code, err_payload.message));
        }
        if kind != expected_kind {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("expected {expected_kind} wire frame, got {kind}"),
            ));
        }
        decode_json_payload(&payload)
    }

    /// Sends an encrypted `CANCEL` frame for `transfer_id` with `reason`.
    pub async fn send_cancel(&mut self, transfer_id: &str, reason: ErrorCode) -> CoreResult<()> {
        let cancel = CancelPayload {
            transfer_id: transfer_id.to_owned(),
            reason_code: reason,
        };
        self.send_json(WireFrameKind::Cancel, &cancel).await
    }

    /// Sends an encrypted `ERROR` frame carrying a canonical [`ErrorCode`].
    pub async fn send_error(
        &mut self,
        code: ErrorCode,
        message: impl Into<String>,
    ) -> CoreResult<()> {
        let payload = WireErrorPayload {
            code,
            message: message.into(),
        };
        self.send_json(WireFrameKind::Error, &payload).await
    }

    /// Performs a clean TCP write shutdown on the underlying socket.
    pub async fn shutdown(&mut self) -> CoreResult<()> {
        self.stream.shutdown().await.map_err(map_io_error)
    }

    /// Splits this stream into independent concurrent reader and writer halves
    /// sharing the authenticated session state.
    pub fn into_split(self) -> (EncryptedPeerReader, EncryptedPeerWriter) {
        let sas_code = self.channel.sas_code().to_owned();
        let (read_half, write_half) = self.stream.into_split();
        let channel = Arc::new(StdMutex::new(self.channel));
        let peer = Arc::new(self.peer);

        (
            EncryptedPeerReader {
                reader: read_half,
                channel: Arc::clone(&channel),
                peer: Arc::clone(&peer),
                sas_code: sas_code.clone(),
            },
            EncryptedPeerWriter {
                writer: write_half,
                channel,
                peer,
                sas_code,
            },
        )
    }
}

/// Owned read half returned by [`EncryptedPeerStream::into_split`].
pub struct EncryptedPeerReader {
    reader: OwnedReadHalf,
    channel: Arc<StdMutex<AeadChannel>>,
    peer: Arc<PeerIdentityInfo>,
    sas_code: String,
}

impl fmt::Debug for EncryptedPeerReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncryptedPeerReader")
            .field("peer", &self.peer)
            .field("sas_code", &self.sas_code)
            .finish()
    }
}

impl EncryptedPeerReader {
    /// Returns the authenticated peer identity metadata.
    pub fn peer(&self) -> &PeerIdentityInfo {
        &self.peer
    }

    /// Returns the 6-digit `"NNN-NNN"` Short Authentication String bound to this session.
    pub fn sas_code(&self) -> &str {
        &self.sas_code
    }

    /// Reads and AEAD-decrypts the next wire frame from the peer.
    pub async fn recv_frame(&mut self) -> CoreResult<(WireFrameKind, Vec<u8>)> {
        let frame_buf = read_encrypted_frame_raw(&mut self.reader).await?;
        let mut ch = self.channel.lock().unwrap_or_else(|e| e.into_inner());
        decode_encrypted_frame(&mut ch, &frame_buf)
    }

    /// Reads and AEAD-decrypts the next wire frame with an idle timeout.
    pub async fn recv_frame_with_timeout(
        &mut self,
        timeout: Duration,
    ) -> CoreResult<(WireFrameKind, Vec<u8>)> {
        tokio::time::timeout(timeout, self.recv_frame())
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutTransferIdle,
                    "timed out waiting for peer wire frame",
                )
            })?
    }
}

/// Owned write half returned by [`EncryptedPeerStream::into_split`].
pub struct EncryptedPeerWriter {
    writer: OwnedWriteHalf,
    channel: Arc<StdMutex<AeadChannel>>,
    peer: Arc<PeerIdentityInfo>,
    sas_code: String,
}

impl fmt::Debug for EncryptedPeerWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncryptedPeerWriter")
            .field("peer", &self.peer)
            .field("sas_code", &self.sas_code)
            .finish()
    }
}

impl EncryptedPeerWriter {
    /// Returns the authenticated peer identity metadata.
    pub fn peer(&self) -> &PeerIdentityInfo {
        &self.peer
    }

    /// Returns the 6-digit `"NNN-NNN"` Short Authentication String bound to this session.
    pub fn sas_code(&self) -> &str {
        &self.sas_code
    }

    /// Encrypts and writes a framed wire payload.
    pub async fn send_frame(&mut self, kind: WireFrameKind, payload: &[u8]) -> CoreResult<()> {
        let frame = {
            let mut ch = self.channel.lock().unwrap_or_else(|e| e.into_inner());
            encode_encrypted_frame(&mut ch, kind, payload)?
        };
        write_all_flushed(&mut self.writer, &frame).await
    }

    /// Serializes `value` as compact JSON and sends it as an encrypted frame.
    pub async fn send_json<T: Serialize>(
        &mut self,
        kind: WireFrameKind,
        value: &T,
    ) -> CoreResult<()> {
        let payload = encode_json_payload(value)?;
        self.send_frame(kind, &payload).await
    }

    /// Sends an encrypted `CANCEL` frame for `transfer_id` with `reason`.
    pub async fn send_cancel(&mut self, transfer_id: &str, reason: ErrorCode) -> CoreResult<()> {
        let cancel = CancelPayload {
            transfer_id: transfer_id.to_owned(),
            reason_code: reason,
        };
        self.send_json(WireFrameKind::Cancel, &cancel).await
    }

    /// Performs a clean TCP write shutdown on the underlying socket.
    pub async fn shutdown(&mut self) -> CoreResult<()> {
        self.writer.shutdown().await.map_err(map_io_error)
    }
}

/// Dials `addr` over TCP and completes the mutually authenticated DazzDrop v1
/// E2E handshake within `timeout`.
pub async fn connect_lan_peer(
    addr: SocketAddr,
    local_info: LocalLanPeerInfo,
    keypair: &IdentityKeypair,
    purpose: HandshakePurpose,
    timeout: Duration,
) -> CoreResult<EncryptedPeerStream> {
    tokio::time::timeout(timeout, async move {
        let stream = TcpStream::connect(addr)
            .await
            .map_err(map_connect_io_error)?;
        let peer_addr = stream.peer_addr().unwrap_or(addr);
        EncryptedPeerStream::handshake_initiator(stream, peer_addr, &local_info, keypair, purpose)
            .await
    })
    .await
    .map_err(|_| {
        CoreError::new(
            ErrorCode::TimeoutHandshake,
            format!("timed out completing DazzDrop handshake with {addr}"),
        )
    })?
}

/// Actively probes `addr` by completing a full authenticated DazzDrop v1
/// handshake, returning the verified [`PeerIdentityInfo`], and cleanly closing
/// the connection (`discovery.probe_endpoint`, `specs/transport.md` §3.4).
pub async fn probe_lan_peer(
    addr: SocketAddr,
    local_info: LocalLanPeerInfo,
    keypair: &IdentityKeypair,
    timeout: Duration,
) -> CoreResult<PeerIdentityInfo> {
    let mut stream = connect_lan_peer(
        addr,
        local_info,
        keypair,
        HandshakePurpose::Transfer,
        timeout,
    )
    .await?;
    let peer = stream.peer().clone();
    let _ = stream.shutdown().await;
    Ok(peer)
}

/// Concurrent DazzDrop v1 LAN TCP listener that authenticates incoming peers
/// and delivers verified [`EncryptedPeerStream`] connections over a channel.
pub struct DazzDropLanServer {
    local_addr: SocketAddr,
    local_info: Arc<RwLock<LocalLanPeerInfo>>,
    shutdown_tx: watch::Sender<bool>,
    accept_handle: AsyncMutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for DazzDropLanServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DazzDropLanServer")
            .field("local_addr", &self.local_addr)
            .field("shutting_down", &*self.shutdown_tx.borrow())
            .finish()
    }
}

impl DazzDropLanServer {
    /// Binds a TCP listener on `bind_addr` and spawns the concurrent accept &
    /// Responder handshake loop using [`DEFAULT_LAN_HANDSHAKE_TIMEOUT`].
    pub async fn bind(
        bind_addr: SocketAddr,
        local_info: Arc<RwLock<LocalLanPeerInfo>>,
        keypair: Arc<IdentityKeypair>,
    ) -> CoreResult<(Self, mpsc::UnboundedReceiver<EncryptedPeerStream>)> {
        Self::bind_with_handshake_timeout(
            bind_addr,
            local_info,
            keypair,
            DEFAULT_LAN_HANDSHAKE_TIMEOUT,
        )
        .await
    }

    /// Binds a TCP listener on `bind_addr` with an explicit per-connection
    /// responder handshake timeout.
    pub async fn bind_with_handshake_timeout(
        bind_addr: SocketAddr,
        local_info: Arc<RwLock<LocalLanPeerInfo>>,
        keypair: Arc<IdentityKeypair>,
        handshake_timeout: Duration,
    ) -> CoreResult<(Self, mpsc::UnboundedReceiver<EncryptedPeerStream>)> {
        let listener = TcpListener::bind(bind_addr).await.map_err(|err| {
            let code = match err.kind() {
                ErrorKind::AddrInUse | ErrorKind::PermissionDenied => ErrorCode::ChannelUnavailable,
                _ => ErrorCode::NetworkUnreachable,
            };
            CoreError::new(
                code,
                format!("failed to bind DazzDrop LAN TCP listener on {bind_addr}: {err}"),
            )
        })?;

        let local_addr = listener.local_addr().map_err(map_io_error)?;
        let (peer_tx, peer_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let accept_handle = tokio::spawn(run_lan_accept_loop(
            listener,
            Arc::clone(&local_info),
            keypair,
            handshake_timeout,
            peer_tx,
            shutdown_rx,
        ));

        Ok((
            Self {
                local_addr,
                local_info,
                shutdown_tx,
                accept_handle: AsyncMutex::new(Some(accept_handle)),
            },
            peer_rx,
        ))
    }

    /// Returns the actual bound local socket address (useful when binding `:0`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Atomically updates the `display_name` advertised in subsequent `HELLO` handshakes.
    pub async fn update_display_name(&self, display_name: String) {
        let mut guard = self.local_info.write().await;
        guard.display_name = display_name;
    }

    /// Stops accepting new connections and waits for in-flight handshakes to exit.
    pub async fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let handle = self.accept_handle.lock().await.take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }
}

impl Drop for DazzDropLanServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Ok(mut guard) = self.accept_handle.try_lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}

async fn run_lan_accept_loop(
    listener: TcpListener,
    local_info: Arc<RwLock<LocalLanPeerInfo>>,
    keypair: Arc<IdentityKeypair>,
    handshake_timeout: Duration,
    peer_tx: mpsc::UnboundedSender<EncryptedPeerStream>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let handshake_permits = Arc::new(Semaphore::new(MAX_CONCURRENT_SERVER_HANDSHAKES));
    let mut handshake_tasks: JoinSet<()> = JoinSet::new();

    loop {
        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => {
                break;
            }
            Some(_) = handshake_tasks.join_next(), if !handshake_tasks.is_empty() => {}
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((tcp_stream, peer_addr)) => {
                        let Ok(permit) = Arc::clone(&handshake_permits).try_acquire_owned() else {
                            drop(tcp_stream);
                            continue;
                        };
                        let info_lock = Arc::clone(&local_info);
                        let keypair = Arc::clone(&keypair);
                        let tx = peer_tx.clone();
                        let mut conn_shutdown = shutdown_rx.clone();

                        handshake_tasks.spawn(async move {
                            let _permit = permit;
                            let info_snapshot = info_lock.read().await.clone();
                            let hs_res = tokio::select! {
                                biased;
                                _ = wait_for_shutdown(&mut conn_shutdown) => return,
                                res = tokio::time::timeout(
                                    handshake_timeout,
                                    EncryptedPeerStream::handshake_responder(
                                        tcp_stream,
                                        peer_addr,
                                        &info_snapshot,
                                        &keypair,
                                    ),
                                ) => res,
                            };

                            if let Ok(Ok(peer_stream)) = hs_res {
                                let _ = tx.send(peer_stream);
                            }
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
            }
        }
    }

    drop(listener);
    while handshake_tasks.join_next().await.is_some() {}
}

/// Streams a local file over `stream` in [`DEFAULT_CHUNK_SIZE`] encrypted chunks,
/// computing a streaming SHA-256 digest, checking `cancel_rx` between chunks
/// (sending `CancelPayload` on cancellation), and finishing with `ItemDonePayload`.
///
/// Returns `(sha256_hex, bytes_sent)`.
#[allow(clippy::too_many_arguments)]
pub async fn stream_outgoing_file(
    stream: &mut EncryptedPeerStream,
    transfer_id: &str,
    item_id: &str,
    file_path: &Path,
    total_transfer_bytes: u64,
    base_transferred: u64,
    cancel_rx: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(TransferProgressTick) + Send),
) -> CoreResult<(String, u64)> {
    stream_outgoing_file_from_offset(
        stream,
        transfer_id,
        item_id,
        file_path,
        0,
        None,
        total_transfer_bytes,
        base_transferred,
        cancel_rx,
        on_progress,
    )
    .await
}

/// Streams a local file over `stream`, optionally resuming from `resume_offset`
/// after verifying that bytes `[0..resume_offset]` match `expected_prefix_sha256`.
///
/// If the prefix digest does not match (or `resume_offset` exceeds file length),
/// transparently rewinds to offset `0` and streams the complete file.
#[allow(clippy::too_many_arguments)]
pub async fn stream_outgoing_file_from_offset(
    stream: &mut EncryptedPeerStream,
    transfer_id: &str,
    item_id: &str,
    file_path: &Path,
    resume_offset: u64,
    expected_prefix_sha256: Option<&str>,
    total_transfer_bytes: u64,
    base_transferred: u64,
    cancel_rx: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(TransferProgressTick) + Send),
) -> CoreResult<(String, u64)> {
    use tokio::io::AsyncSeekExt;

    if *cancel_rx.borrow() {
        let _ = stream
            .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
            .await;
        return Err(CoreError::new(
            ErrorCode::TransferCancelledLocal,
            "transfer cancelled locally",
        ));
    }

    let mut file = File::open(file_path).await.map_err(|err| {
        let code = if err.kind() == ErrorKind::NotFound {
            ErrorCode::StorageItemNotFound
        } else {
            ErrorCode::StorageIoError
        };
        CoreError::new(
            code,
            format!("failed to open source file {}: {err}", file_path.display()),
        )
    })?;

    let mut buf = vec![0u8; DEFAULT_CHUNK_SIZE];
    let mut hasher = Sha256Hasher::new();
    let mut offset: u64 = 0;

    if resume_offset > 0 {
        if let Some(expected_prefix) = expected_prefix_sha256 {
            let mut prefix_hasher = Sha256Hasher::new();
            let mut remaining = resume_offset;
            let mut prefix_ok = true;
            while remaining > 0 {
                let to_read = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
                let n = file.read(&mut buf[..to_read]).await.map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!("failed to read source file {}: {err}", file_path.display()),
                    )
                })?;
                if n == 0 {
                    prefix_ok = false;
                    break;
                }
                prefix_hasher.update(&buf[..n]);
                hasher.update(&buf[..n]);
                remaining -= n as u64;
            }
            if prefix_ok
                && prefix_hasher
                    .finalize_hex()
                    .eq_ignore_ascii_case(expected_prefix)
            {
                offset = resume_offset;
                on_progress(TransferProgressTick {
                    transfer_id: transfer_id.to_owned(),
                    item_id: item_id.to_owned(),
                    bytes_transferred: base_transferred.saturating_add(offset),
                    total_bytes: total_transfer_bytes,
                });
            } else {
                file.seek(std::io::SeekFrom::Start(0))
                    .await
                    .map_err(|err| {
                        CoreError::new(
                            ErrorCode::StorageIoError,
                            format!(
                                "failed to rewind source file {}: {err}",
                                file_path.display()
                            ),
                        )
                    })?;
                hasher = Sha256Hasher::new();
                offset = 0;
            }
        }
    }

    loop {
        if *cancel_rx.borrow() {
            let _ = stream
                .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
                .await;
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "transfer cancelled locally",
            ));
        }

        let bytes_read = tokio::select! {
            biased;
            _ = wait_for_cancel(cancel_rx) => {
                let _ = stream
                    .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
                    .await;
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "transfer cancelled locally",
                ));
            }
            res = file.read(&mut buf) => {
                res.map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!("failed to read source file {}: {err}", file_path.display()),
                    )
                })?
            }
        };

        if bytes_read == 0 {
            break;
        }

        let chunk_slice = &buf[..bytes_read];
        hasher.update(chunk_slice);
        let body = encode_chunk_body(transfer_id, item_id, offset, chunk_slice);
        stream.send_frame(WireFrameKind::Chunk, &body).await?;

        offset = offset
            .checked_add(bytes_read as u64)
            .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "file byte offset overflow"))?;

        on_progress(TransferProgressTick {
            transfer_id: transfer_id.to_owned(),
            item_id: item_id.to_owned(),
            bytes_transferred: base_transferred.saturating_add(offset),
            total_bytes: total_transfer_bytes,
        });
    }

    if *cancel_rx.borrow() {
        let _ = stream
            .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
            .await;
        return Err(CoreError::new(
            ErrorCode::TransferCancelledLocal,
            "transfer cancelled locally",
        ));
    }

    let sha256 = hasher.finalize_hex();
    let done = ItemDonePayload {
        transfer_id: transfer_id.to_owned(),
        item_id: item_id.to_owned(),
        sha256: sha256.clone(),
        size_bytes: offset,
    };
    stream.send_json(WireFrameKind::ItemDone, &done).await?;

    Ok((sha256, offset))
}

/// Receives encrypted `Chunk` frames for a single file item, validating strict
/// offset continuity and size bounds, writing incrementally to `dest_file` while
/// computing SHA-256, handling remote/local cancellation, and verifying both
/// `size_bytes` ([`ErrorCode::IntegritySizeMismatch`]) and `sha256`
/// ([`ErrorCode::IntegrityHashMismatch`]) upon `ItemDone`.
///
/// Returns `(verified_sha256_hex, bytes_received)`.
#[allow(clippy::too_many_arguments)]
pub async fn receive_incoming_file(
    stream: &mut EncryptedPeerStream,
    transfer_id: &str,
    item_id: &str,
    expected_size: u64,
    dest_file: &mut File,
    total_transfer_bytes: u64,
    base_transferred: u64,
    cancel_rx: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(TransferProgressTick) + Send),
) -> CoreResult<(String, u64)> {
    receive_incoming_file_with_resume(
        stream,
        transfer_id,
        item_id,
        expected_size,
        dest_file,
        0,
        None,
        total_transfer_bytes,
        base_transferred,
        cancel_rx,
        on_progress,
    )
    .await
}

/// Receives encrypted `Chunk` frames for a single file item, optionally resuming
/// from `initial_offset` with a pre-seeded `Sha256Hasher` covering bytes `[0..initial_offset]`.
///
/// If the sender falls back to `chunk.offset == 0` (e.g., source file changed),
/// truncates `dest_file` to 0 and restarts hashing from scratch.
#[allow(clippy::too_many_arguments)]
pub async fn receive_incoming_file_with_resume(
    stream: &mut EncryptedPeerStream,
    transfer_id: &str,
    item_id: &str,
    expected_size: u64,
    dest_file: &mut File,
    initial_offset: u64,
    initial_hasher: Option<Sha256Hasher>,
    total_transfer_bytes: u64,
    base_transferred: u64,
    cancel_rx: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(TransferProgressTick) + Send),
) -> CoreResult<(String, u64)> {
    use tokio::io::AsyncSeekExt;

    let mut hasher = initial_hasher.unwrap_or_else(Sha256Hasher::new);
    let mut received: u64 = initial_offset;
    let mut received_any_chunk = false;

    loop {
        if *cancel_rx.borrow() {
            let _ = stream
                .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
                .await;
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "transfer cancelled locally",
            ));
        }

        let (kind, payload) = tokio::select! {
            biased;
            _ = wait_for_cancel(cancel_rx) => {
                let _ = stream
                    .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
                    .await;
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "transfer cancelled locally",
                ));
            }
            res = stream.recv_frame() => res?,
        };

        match kind {
            WireFrameKind::Chunk => {
                let chunk = decode_chunk_body(&payload)?;
                if chunk.transfer_id != transfer_id || chunk.item_id != item_id {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!(
                            "chunk belongs to ({}, {}), expected ({transfer_id}, {item_id})",
                            chunk.transfer_id, chunk.item_id
                        ),
                    ));
                }
                if chunk.offset == 0 && received > 0 && !received_any_chunk {
                    dest_file.set_len(0).await.map_err(|err| {
                        CoreError::new(
                            ErrorCode::StorageIoError,
                            format!("failed resetting staging file for offset-0 restart: {err}"),
                        )
                    })?;
                    dest_file
                        .seek(std::io::SeekFrom::Start(0))
                        .await
                        .map_err(|err| {
                            CoreError::new(
                                ErrorCode::StorageIoError,
                                format!("failed seeking staging file for offset-0 restart: {err}"),
                            )
                        })?;
                    hasher = Sha256Hasher::new();
                    received = 0;
                }
                if chunk.offset != received {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!(
                            "non-contiguous chunk offset {} (expected {received})",
                            chunk.offset
                        ),
                    ));
                }
                received_any_chunk = true;
                let next_received =
                    received
                        .checked_add(chunk.data.len() as u64)
                        .ok_or_else(|| {
                            CoreError::new(
                                ErrorCode::IntegritySizeMismatch,
                                "received byte counter overflow",
                            )
                        })?;
                if next_received > expected_size {
                    return Err(CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        format!(
                            "received bytes {next_received} exceed expected size {expected_size}"
                        ),
                    ));
                }

                if !chunk.data.is_empty() {
                    dest_file.write_all(&chunk.data).await.map_err(|err| {
                        CoreError::new(
                            ErrorCode::StorageIoError,
                            format!("failed writing received chunk to staging file: {err}"),
                        )
                    })?;
                    hasher.update(&chunk.data);
                    received = next_received;

                    on_progress(TransferProgressTick {
                        transfer_id: transfer_id.to_owned(),
                        item_id: item_id.to_owned(),
                        bytes_transferred: base_transferred.saturating_add(received),
                        total_bytes: total_transfer_bytes,
                    });
                }
            }
            WireFrameKind::ItemDone => {
                let done: ItemDonePayload = decode_json_payload(&payload)?;
                if done.transfer_id != transfer_id || done.item_id != item_id {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!(
                            "ITEM_DONE belongs to ({}, {}), expected ({transfer_id}, {item_id})",
                            done.transfer_id, done.item_id
                        ),
                    ));
                }

                dest_file.flush().await.map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!("failed flushing staging file: {err}"),
                    )
                })?;

                if received != expected_size || done.size_bytes != received {
                    return Err(CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        format!(
                            "item {item_id} size mismatch: received {received}, expected {expected_size}, declared {}",
                            done.size_bytes
                        ),
                    ));
                }

                let actual_sha256 = hasher.finalize_hex();
                if !actual_sha256.eq_ignore_ascii_case(&done.sha256) {
                    return Err(CoreError::new(
                        ErrorCode::IntegrityHashMismatch,
                        format!(
                            "item {item_id} SHA-256 mismatch: computed {actual_sha256}, declared {}",
                            done.sha256
                        ),
                    ));
                }

                return Ok((actual_sha256, received));
            }
            WireFrameKind::Cancel => {
                let cancel: CancelPayload = decode_json_payload(&payload)?;
                if cancel.transfer_id != transfer_id {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!(
                            "CANCEL belongs to transfer {}, expected {transfer_id}",
                            cancel.transfer_id
                        ),
                    ));
                }
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledRemote,
                    format!("remote peer cancelled transfer {transfer_id}"),
                ));
            }
            WireFrameKind::Error => {
                let err_payload: WireErrorPayload = decode_json_payload(&payload)?;
                return Err(CoreError::new(err_payload.code, err_payload.message));
            }
            other => {
                return Err(CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("unexpected wire frame {other} while receiving item {item_id}"),
                ));
            }
        }
    }
}

/// Streams an in-memory byte slice (e.g. UTF-8 text or link payload) over
/// `stream` using the same encrypted chunking, SHA-256, cancellation, and
/// `ItemDone` framing as [`stream_outgoing_file`].
///
/// Returns `(sha256_hex, bytes_sent)`.
#[allow(clippy::too_many_arguments)]
pub async fn stream_outgoing_bytes(
    stream: &mut EncryptedPeerStream,
    transfer_id: &str,
    item_id: &str,
    bytes: &[u8],
    total_transfer_bytes: u64,
    base_transferred: u64,
    cancel_rx: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(TransferProgressTick) + Send),
) -> CoreResult<(String, u64)> {
    let mut hasher = Sha256Hasher::new();
    let mut offset: u64 = 0;

    for chunk_slice in bytes.chunks(DEFAULT_CHUNK_SIZE) {
        if *cancel_rx.borrow() {
            let _ = stream
                .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
                .await;
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "transfer cancelled locally",
            ));
        }

        hasher.update(chunk_slice);
        let body = encode_chunk_body(transfer_id, item_id, offset, chunk_slice);
        stream.send_frame(WireFrameKind::Chunk, &body).await?;

        offset = offset
            .checked_add(chunk_slice.len() as u64)
            .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "byte offset overflow"))?;

        on_progress(TransferProgressTick {
            transfer_id: transfer_id.to_owned(),
            item_id: item_id.to_owned(),
            bytes_transferred: base_transferred.saturating_add(offset),
            total_bytes: total_transfer_bytes,
        });
    }

    if *cancel_rx.borrow() {
        let _ = stream
            .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
            .await;
        return Err(CoreError::new(
            ErrorCode::TransferCancelledLocal,
            "transfer cancelled locally",
        ));
    }

    let sha256 = hasher.finalize_hex();
    let done = ItemDonePayload {
        transfer_id: transfer_id.to_owned(),
        item_id: item_id.to_owned(),
        sha256: sha256.clone(),
        size_bytes: offset,
    };
    stream.send_json(WireFrameKind::ItemDone, &done).await?;

    Ok((sha256, offset))
}

/// Receives an in-memory byte item (e.g. UTF-8 text or link payload) streamed
/// via `Chunk` + `ItemDone` frames with strict size, SHA-256, and cancellation checks.
///
/// Returns `(payload_bytes, verified_sha256_hex)`.
#[allow(clippy::too_many_arguments)]
pub async fn receive_incoming_bytes(
    stream: &mut EncryptedPeerStream,
    transfer_id: &str,
    item_id: &str,
    expected_size: u64,
    max_bytes: usize,
    total_transfer_bytes: u64,
    base_transferred: u64,
    cancel_rx: &mut watch::Receiver<bool>,
    on_progress: &mut (dyn FnMut(TransferProgressTick) + Send),
) -> CoreResult<(Vec<u8>, String)> {
    if expected_size > max_bytes as u64 {
        return Err(CoreError::new(
            ErrorCode::ManifestLimitExceeded,
            format!("in-memory item {item_id} size {expected_size} exceeds limit {max_bytes}"),
        ));
    }

    let mut out = Vec::with_capacity(expected_size as usize);
    let mut hasher = Sha256Hasher::new();
    let mut received: u64 = 0;

    loop {
        if *cancel_rx.borrow() {
            let _ = stream
                .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
                .await;
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "transfer cancelled locally",
            ));
        }

        let (kind, payload) = tokio::select! {
            biased;
            _ = wait_for_cancel(cancel_rx) => {
                let _ = stream
                    .send_cancel(transfer_id, ErrorCode::TransferCancelledLocal)
                    .await;
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "transfer cancelled locally",
                ));
            }
            res = stream.recv_frame() => res?,
        };

        match kind {
            WireFrameKind::Chunk => {
                let chunk = decode_chunk_body(&payload)?;
                if chunk.transfer_id != transfer_id || chunk.item_id != item_id {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!(
                            "chunk belongs to ({}, {}), expected ({transfer_id}, {item_id})",
                            chunk.transfer_id, chunk.item_id
                        ),
                    ));
                }
                if chunk.offset != received {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!(
                            "non-contiguous chunk offset {} (expected {received})",
                            chunk.offset
                        ),
                    ));
                }
                let next_received =
                    received
                        .checked_add(chunk.data.len() as u64)
                        .ok_or_else(|| {
                            CoreError::new(
                                ErrorCode::IntegritySizeMismatch,
                                "received byte counter overflow",
                            )
                        })?;
                if next_received > expected_size {
                    return Err(CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        format!(
                            "received bytes {next_received} exceed expected size {expected_size}"
                        ),
                    ));
                }

                if !chunk.data.is_empty() {
                    out.extend_from_slice(&chunk.data);
                    hasher.update(&chunk.data);
                    received = next_received;

                    on_progress(TransferProgressTick {
                        transfer_id: transfer_id.to_owned(),
                        item_id: item_id.to_owned(),
                        bytes_transferred: base_transferred.saturating_add(received),
                        total_bytes: total_transfer_bytes,
                    });
                }
            }
            WireFrameKind::ItemDone => {
                let done: ItemDonePayload = decode_json_payload(&payload)?;
                if done.transfer_id != transfer_id || done.item_id != item_id {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!(
                            "ITEM_DONE belongs to ({}, {}), expected ({transfer_id}, {item_id})",
                            done.transfer_id, done.item_id
                        ),
                    ));
                }
                if received != expected_size || done.size_bytes != received {
                    return Err(CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        format!(
                            "item {item_id} size mismatch: received {received}, expected {expected_size}, declared {}",
                            done.size_bytes
                        ),
                    ));
                }
                let actual_sha256 = hasher.finalize_hex();
                if !actual_sha256.eq_ignore_ascii_case(&done.sha256) {
                    return Err(CoreError::new(
                        ErrorCode::IntegrityHashMismatch,
                        format!(
                            "item {item_id} SHA-256 mismatch: computed {actual_sha256}, declared {}",
                            done.sha256
                        ),
                    ));
                }
                return Ok((out, actual_sha256));
            }
            WireFrameKind::Cancel => {
                let cancel: CancelPayload = decode_json_payload(&payload)?;
                if cancel.transfer_id != transfer_id {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!(
                            "CANCEL belongs to transfer {}, expected {transfer_id}",
                            cancel.transfer_id
                        ),
                    ));
                }
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledRemote,
                    format!("remote peer cancelled transfer {transfer_id}"),
                ));
            }
            WireFrameKind::Error => {
                let err_payload: WireErrorPayload = decode_json_payload(&payload)?;
                return Err(CoreError::new(err_payload.code, err_payload.message));
            }
            other => {
                return Err(CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("unexpected wire frame {other} while receiving item {item_id}"),
                ));
            }
        }
    }
}

fn generate_handshake_nonce() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    BASE64_STANDARD.encode(bytes)
}

fn validate_hello_payload(hello: &HelloPayload) -> CoreResult<([u8; 32], [u8; 32])> {
    if hello.device_id.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "HELLO payload device_id must not be empty",
        ));
    }
    if hello.nonce.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            "HELLO payload nonce must not be empty",
        ));
    }
    let id_pub = decode_public_key_b64(&hello.identity_public_key)?;
    let eph_pub = decode_public_key_b64(&hello.ephemeral_public_key)?;
    Ok((id_pub, eph_pub))
}

async fn write_plain_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    kind: WireFrameKind,
    payload: &[u8],
) -> CoreResult<()> {
    let frame = encode_plain_frame(kind, payload)?;
    write_all_flushed(writer, &frame).await
}

async fn read_plain_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> CoreResult<(WireFrameKind, Vec<u8>)> {
    let mut header = [0u8; PLAIN_FRAME_HEADER_LEN];
    reader.read_exact(&mut header).await.map_err(map_io_error)?;
    let (kind, len) = decode_plain_frame_header(&header)?;
    let mut payload = vec![0u8; len];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(map_io_error)?;
    Ok((kind, payload))
}

async fn send_plain_error<W: AsyncWrite + Unpin>(
    writer: &mut W,
    code: ErrorCode,
    message: &str,
) -> CoreResult<()> {
    let payload = encode_json_payload(&WireErrorPayload {
        code,
        message: message.to_owned(),
    })?;
    write_plain_frame(writer, WireFrameKind::Error, &payload).await
}

async fn write_encrypted_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    channel: &mut AeadChannel,
    kind: WireFrameKind,
    plaintext: &[u8],
) -> CoreResult<()> {
    let frame = encode_encrypted_frame(channel, kind, plaintext)?;
    write_all_flushed(writer, &frame).await
}

async fn read_encrypted_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    channel: &mut AeadChannel,
) -> CoreResult<(WireFrameKind, Vec<u8>)> {
    let frame_buf = read_encrypted_frame_raw(reader).await?;
    decode_encrypted_frame(channel, &frame_buf)
}

async fn read_encrypted_frame_raw<R: AsyncRead + Unpin>(reader: &mut R) -> CoreResult<Vec<u8>> {
    let mut header = [0u8; ENCRYPTED_FRAME_HEADER_LEN];
    reader.read_exact(&mut header).await.map_err(map_io_error)?;
    let (_kind, _seq, ct_len) = decode_encrypted_frame_header(&header)?;
    let mut frame_buf = vec![0u8; ENCRYPTED_FRAME_HEADER_LEN + ct_len];
    frame_buf[..ENCRYPTED_FRAME_HEADER_LEN].copy_from_slice(&header);
    reader
        .read_exact(&mut frame_buf[ENCRYPTED_FRAME_HEADER_LEN..])
        .await
        .map_err(map_io_error)?;
    Ok(frame_buf)
}

async fn write_all_flushed<W: AsyncWrite + Unpin>(writer: &mut W, data: &[u8]) -> CoreResult<()> {
    writer.write_all(data).await.map_err(map_io_error)?;
    writer.flush().await.map_err(map_io_error)?;
    Ok(())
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

async fn wait_for_cancel(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

fn map_connect_io_error(err: std::io::Error) -> CoreError {
    let code = match err.kind() {
        ErrorKind::ConnectionRefused => ErrorCode::ConnectionRefused,
        ErrorKind::TimedOut => ErrorCode::TimeoutHandshake,
        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe => {
            ErrorCode::ConnectionReset
        }
        _ => ErrorCode::NetworkUnreachable,
    };
    CoreError::new(code, format!("LAN TCP connect failed: {err}"))
}

/// Default DazzDrop LAN TCP port used when expanding `#<last-octet>` shorthand
/// without an explicit `:port`.
pub const DEFAULT_DAZZDROP_LAN_PORT: u16 = 49200;

/// Expands a `#<last-octet>` (or `#<last-octet>:<port>`) IPv4 shorthand using
/// the first active non-loopback local IPv4 interface address (`specs/transport.md`, Issue #5).
///
/// Returns `Ok(None)` when `raw` does not start with `#`.
pub fn expand_last_octet_host(raw: &str, default_port: u16) -> CoreResult<Option<(String, u16)>> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix('#') else {
        return Ok(None);
    };
    let (octet_str, port) = match rest.split_once(':') {
        Some((o, p)) => {
            let parsed_port = p.trim().parse::<u16>().map_err(|_| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("invalid port in shorthand endpoint '{trimmed}'"),
                )
            })?;
            if parsed_port == 0 {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "port must be in 1..=65535",
                ));
            }
            (o.trim(), parsed_port)
        }
        None => (rest.trim(), default_port),
    };
    let octet = octet_str.parse::<u8>().map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid IPv4 last octet '{octet_str}' in '{trimmed}' (expected 0..=255)"),
        )
    })?;

    let prefix = active_local_ipv4_prefix().ok_or_else(|| {
        CoreError::new(
            ErrorCode::NetworkUnreachable,
            "no active local IPv4 interface found to expand #<last-octet> shorthand",
        )
    })?;
    Ok(Some((
        format!("{}.{}.{}.{}", prefix[0], prefix[1], prefix[2], octet),
        port,
    )))
}

pub(crate) fn is_rfc1918_lan(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
}

pub(crate) fn is_virtual_iface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("utun")
        || lower.starts_with("tun")
        || lower.starts_with("tap")
        || lower.starts_with("docker")
        || lower.starts_with("br-")
        || lower.starts_with("veth")
        || lower.starts_with("virbr")
        || lower.starts_with("meta")
        || lower.contains("mihomo")
        || lower.contains("warp")
        || lower.contains("vmware")
        || lower.contains("vmnet")
        || lower.contains("vethernet")
        || lower.contains("wsl")
        || lower.contains("tailscale")
}

/// Selects the host's preferred non-TUN local IPv4 address for LAN advertisements,
/// QR pairing hints, and local WebSession URLs.
///
/// Enumerates OS interfaces directly so active VPN/TUN default routes (e.g. `198.18.0.0/15`
/// fake-IP TUNs or `100.64.0.0/10` CGNAT overlays) never shadow the host's physical LAN address.
pub fn detect_preferred_lan_ipv4() -> Option<std::net::Ipv4Addr> {
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        let mut rfc1918_physical: Option<std::net::Ipv4Addr> = None;
        let mut rfc1918_any: Option<std::net::Ipv4Addr> = None;
        let mut other_non_tun: Option<std::net::Ipv4Addr> = None;

        for iface in ifaces {
            if let std::net::IpAddr::V4(ip) = iface.ip() {
                if ip.is_unspecified() || ip.is_loopback() || ip.is_link_local() {
                    continue;
                }
                let o = ip.octets();
                // Skip RFC 2544 (198.18.0.0/15) fake-IP TUNs and CGNAT (100.64.0.0/10).
                if (o[0] == 198 && (18..=19).contains(&o[1]))
                    || (o[0] == 100 && (64..=127).contains(&o[1]))
                {
                    continue;
                }
                if is_rfc1918_lan(ip) {
                    if !is_virtual_iface_name(&iface.name) && rfc1918_physical.is_none() {
                        rfc1918_physical = Some(ip);
                    } else if rfc1918_any.is_none() {
                        rfc1918_any = Some(ip);
                    }
                } else if !is_virtual_iface_name(&iface.name) && other_non_tun.is_none() {
                    other_non_tun = Some(ip);
                }
            }
        }

        if let Some(ip) = rfc1918_physical.or(rfc1918_any).or(other_non_tun) {
            return Some(ip);
        }
    }
    None
}

fn active_local_ipv4_prefix() -> Option<[u8; 3]> {
    if let Some(ip) = detect_preferred_lan_ipv4() {
        let o = ip.octets();
        return Some([o[0], o[1], o[2]]);
    }
    Some([127, 0, 0])
}

fn map_io_error(err: std::io::Error) -> CoreError {
    let code = match err.kind() {
        ErrorKind::ConnectionRefused => ErrorCode::ConnectionRefused,
        ErrorKind::TimedOut => ErrorCode::TimeoutTransferIdle,
        ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::BrokenPipe
        | ErrorKind::UnexpectedEof => ErrorCode::ConnectionReset,
        _ => ErrorCode::NetworkUnreachable,
    };
    CoreError::new(code, format!("LAN TCP stream I/O error: {err}"))
}
