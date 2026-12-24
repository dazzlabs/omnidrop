//! Pure-Tokio Quick Share LAN TCP server handling Nearby Connections,
//! UKEY2 P-256 handshake, D2D AES-256-CBC/HMAC-SHA256 channel, Quick Share
//! `IntroductionFrame` offers, streaming file/text payload sinks, and
//! bidirectional cancellation (`specs/adapters.md` §5.2).

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use omnidrop_core::{
    sanitize_relative_path, CoreError, CoreResult, DeviceKind, ErrorCode, ItemKind,
};
use rand::rngs::OsRng;
use rand::RngCore;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::quick_share::d2d::{D2DDecoder, D2DEncoder};
use crate::quick_share::discovery::{decode_endpoint_info, encode_endpoint_info};
use crate::quick_share::proto::{
    decode_proto, encode_proto, map_error_code_to_sharing_status, offline_v1, read_length_prefixed,
    wrap_sharing_frame, write_length_prefixed, CancelFrame, ConnectionResponseFrame,
    DisconnectionFrame, IntroductionFrame, KeepAliveFrame, NearbyConnectionResponseStatus,
    OfflineFrame, OsInfo, OsType, PacketType, PairedKeyEncryptionFrame, PairedKeyResultFrame,
    PairedKeyResultStatus, PayloadControlEvent, PayloadType, SharingConnectionResponseFrame,
    SharingConnectionResponseStatus, SharingFrame, SharingV1Frame, SharingV1FrameType,
    TextMetadataType, V1Frame, V1FrameType, MAX_QS_FRAME_BYTES, MAX_QS_MANIFEST_ITEMS,
    PAYLOAD_CHUNK_FLAG_LAST_CHUNK,
};
use crate::quick_share::ukey2::ukey2_handshake_responder;

/// Default handshake timeout for incoming Quick Share TCP connections.
pub const DEFAULT_QS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Default idle timeout for Quick Share transfer frames.
pub const DEFAULT_QS_IO_TIMEOUT: Duration = Duration::from_secs(60);

const ODQS_IDENTITY_MAGIC: &[u8; 4] = b"ODQS";
const NEARBY_CONNECTIONS_VERSION: i32 = 1;

/// Local Quick Share device metadata announced during handshakes and probes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickShareLocalInfo {
    pub endpoint_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
}

/// Single item advertised in an incoming Quick Share `IntroductionFrame`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickShareOfferItem {
    pub item_id: String,
    pub payload_id: i64,
    pub kind: ItemKind,
    pub name: String,
    pub size_bytes: u64,
    pub mime_type: String,
    pub text_title: Option<String>,
}

/// Verified incoming Quick Share transfer offer awaiting explicit user confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickShareIncomingOffer {
    pub session_id: String,
    pub peer_endpoint_id: String,
    pub peer_display_name: String,
    pub peer_device_kind: DeviceKind,
    pub peer_addr: SocketAddr,
    pub verification_code: String,
    pub items: Vec<QuickShareOfferItem>,
}

/// Streaming payload sink supplied by the receiver after accepting a Quick Share offer.
///
/// Designed so the runtime engine streams incoming file chunks directly into
/// same-volume `.part` staging files without buffering whole files in RAM.
#[async_trait]
pub trait QuickSharePayloadSink: Send + Sync {
    /// Writes a sequential chunk for file `payload_id` starting at `offset`.
    async fn on_file_chunk(&self, payload_id: i64, offset: u64, chunk: &[u8]) -> CoreResult<()>;

    /// Finalizes and commits file `payload_id` after all expected bytes arrive.
    async fn on_file_complete(&self, payload_id: i64) -> CoreResult<()>;

    /// Receives a completed UTF-8 text or URL item for `payload_id`.
    async fn on_text_payload(&self, payload_id: i64, text: String) -> CoreResult<()>;

    /// Invoked on cancellation or error so the sink can purge any uncommitted staging files.
    async fn on_cancel(&self);

    /// Optional receiver-side cancellation signal; when set to `true`, the server
    /// aborts the transfer, sends a `CancelFrame` to the sender, and calls `on_cancel`.
    fn cancel_receiver(&self) -> Option<watch::Receiver<bool>> {
        None
    }
}

/// Receiver decision returned from [`QuickShareServerHandler::on_incoming_offer`].
pub enum QuickShareAcceptDecision {
    /// User accepted the offer (and confirmed the 4-digit verification code);
    /// stream incoming payloads into `sink`.
    Accept {
        sink: Box<dyn QuickSharePayloadSink>,
    },
    /// Offer rejected or blocked (mapped to `SharingConnectionResponseStatus`).
    Reject(ErrorCode),
}

/// Application-layer callback handler wired into [`QuickShareServer`].
#[async_trait]
pub trait QuickShareServerHandler: Send + Sync {
    /// Returns the local Quick Share identity advertised to connecting peers.
    async fn local_info(&self) -> QuickShareLocalInfo;

    /// Invoked when a remote peer completes UKEY2 and sends an `IntroductionFrame`.
    ///
    /// Must enforce mandatory `waiting_acceptance` user confirmation (never auto-accept).
    async fn on_incoming_offer(&self, offer: QuickShareIncomingOffer) -> QuickShareAcceptDecision;

    /// Invoked once an incoming transfer session reaches a terminal state (`Ok(())` or error).
    async fn on_transfer_finished(&self, session_id: &str, result: CoreResult<()>);
}

/// Active Quick Share LAN TCP server handle.
pub struct QuickShareServer {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Option<JoinHandle<()>>,
}

impl QuickShareServer {
    /// Binds a Quick Share TCP server on `bind_addr` and dispatches incoming
    /// Nearby Connections + UKEY2 + Quick Share sessions to `handler`.
    pub async fn bind(
        bind_addr: SocketAddr,
        handler: Arc<dyn QuickShareServerHandler>,
    ) -> CoreResult<Self> {
        let listener = TcpListener::bind(bind_addr).await.map_err(|e| {
            CoreError::new(
                ErrorCode::NetworkUnreachable,
                format!("failed to bind Quick Share server on {bind_addr}: {e}"),
            )
        })?;
        let local_addr = listener.local_addr().map_err(|e| {
            CoreError::new(
                ErrorCode::InternalError,
                format!("failed reading Quick Share server local_addr: {e}"),
            )
        })?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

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
                        let Ok((stream, peer_addr)) = accepted else {
                            continue;
                        };
                        let _ = stream.set_nodelay(true);
                        let handler = Arc::clone(&handler);
                        tokio::spawn(async move {
                            handle_incoming_connection(stream, peer_addr, handler).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            shutdown_tx,
            accept_task: Some(accept_task),
        })
    }

    /// Returns the actual bound TCP [`SocketAddr`].
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Idempotently shuts down the server accept loop.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for QuickShareServer {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(handle) = self.accept_task.take() {
            handle.abort();
        }
    }
}

/// Encodes local responder metadata into `ConnectionResponseFrame.handshake_data`
/// so OmniDrop probes recover exact `(endpoint_id, display_name, device_kind)`.
pub(crate) fn encode_responder_handshake_data(local: &QuickShareLocalInfo) -> Vec<u8> {
    let id_bytes = local.endpoint_id.as_bytes();
    let id_len = id_bytes.len().min(u8::MAX as usize);
    let endpoint_info = encode_endpoint_info(&local.display_name, local.device_kind);

    let mut out = Vec::with_capacity(4 + 1 + id_len + endpoint_info.len());
    out.extend_from_slice(ODQS_IDENTITY_MAGIC);
    out.push(id_len as u8);
    out.extend_from_slice(&id_bytes[..id_len]);
    out.extend_from_slice(&endpoint_info);
    out
}

/// Decodes responder metadata from `ConnectionResponseFrame.handshake_data`, if present.
pub(crate) fn decode_responder_handshake_data(data: &[u8]) -> Option<(String, String, DeviceKind)> {
    if data.len() < 5 || &data[..4] != ODQS_IDENTITY_MAGIC {
        return None;
    }
    let id_len = data[4] as usize;
    if data.len() < 5 + id_len {
        return None;
    }
    let endpoint_id = std::str::from_utf8(&data[5..5 + id_len]).ok()?.to_string();
    let (display_name, device_kind) = decode_endpoint_info(&data[5 + id_len..]).ok()?;
    Some((endpoint_id, display_name, device_kind))
}

/// Returns the current host's Nearby Connections `OsType`.
pub(crate) fn current_os_type() -> OsType {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        OsType::Apple
    }
    #[cfg(target_os = "windows")]
    {
        OsType::Windows
    }
    #[cfg(target_os = "android")]
    {
        OsType::Android
    }
    #[cfg(target_os = "linux")]
    {
        OsType::Linux
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "windows",
        target_os = "android",
        target_os = "linux"
    )))]
    {
        OsType::UnknownOsType
    }
}

/// Spawns a cancel-safe background reader that reads length-prefixed D2D-encrypted
/// [`OfflineFrame`]s from `read_half` and forwards them over an unbounded channel.
pub(crate) fn spawn_d2d_reader<R>(
    mut read_half: R,
    mut decoder: D2DDecoder,
) -> (
    mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
    JoinHandle<()>,
)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = tokio::spawn(async move {
        loop {
            match read_length_prefixed(&mut read_half).await {
                Ok(encrypted) => {
                    let frame = match decoder.decrypt(&encrypted) {
                        Ok(plain) => decode_proto::<OfflineFrame>(&plain, "OfflineFrame"),
                        Err(err) => Err(err),
                    };
                    let is_err = frame.is_err();
                    if tx.send(frame).is_err() || is_err {
                        break;
                    }
                }
                Err(err) => {
                    // Clean EOF closes channel without spurious error if peer already disconnected.
                    if err.code != ErrorCode::ConnectionReset {
                        let _ = tx.send(Err(err));
                    }
                    break;
                }
            }
        }
    });
    (rx, handle)
}

/// Encrypts and writes an [`OfflineFrame`] via `encoder` onto `write_half`.
pub(crate) async fn send_encrypted_offline<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    frame: &OfflineFrame,
) -> CoreResult<()> {
    let encoded = encode_proto(frame);
    let encrypted = encoder.encrypt(&encoded)?;
    write_length_prefixed(write_half, &encrypted).await
}

/// Helper to generate a positive random payload ID for Quick Share control frames.
pub(crate) fn random_payload_id() -> i64 {
    let mut bytes = [0u8; 8];
    OsRng.fill_bytes(&mut bytes);
    let val = i64::from_be_bytes(bytes) & i64::MAX;
    if val == 0 {
        1
    } else {
        val
    }
}

/// Extracts a [`SharingV1Frame`] if `offline` is a `PayloadTransfer(DATA, BYTES)`
/// containing a valid [`SharingFrame`].
pub(crate) fn extract_sharing_v1(offline: &OfflineFrame) -> Option<SharingV1Frame> {
    let v1 = offline.v1.as_ref()?;
    if v1.r#type != Some(V1FrameType::PayloadTransfer as i32) {
        return None;
    }
    let pt = v1.payload_transfer.as_ref()?;
    if pt.packet_type != Some(PacketType::Data as i32) {
        return None;
    }
    let header = pt.payload_header.as_ref()?;
    if header.r#type != Some(PayloadType::Bytes as i32) {
        return None;
    }
    let body = pt.payload_chunk.as_ref()?.body.as_deref()?;
    let sharing: SharingFrame = decode_proto(body, "SharingFrame").ok()?;
    sharing.v1
}

enum ExpectedPayload {
    File { expected_size: u64, received: u64 },
    Text { expected_size: u64, buf: Vec<u8> },
}

async fn handle_incoming_connection(
    mut stream: tokio::net::TcpStream,
    peer_addr: SocketAddr,
    handler: Arc<dyn QuickShareServerHandler>,
) {
    // 1. Read Nearby Connections `ConnectionRequest`
    let req_bytes = match tokio::time::timeout(
        DEFAULT_QS_HANDSHAKE_TIMEOUT,
        read_length_prefixed(&mut stream),
    )
    .await
    {
        Ok(Ok(bytes)) => bytes,
        _ => return,
    };
    let Ok(req_offline) = decode_proto::<OfflineFrame>(&req_bytes, "OfflineFrame") else {
        return;
    };
    let Some(req_v1) = req_offline.v1 else {
        return;
    };
    if req_v1.r#type != Some(V1FrameType::ConnectionRequest as i32) {
        return;
    }
    let Some(conn_req) = req_v1.connection_request else {
        return;
    };

    let peer_endpoint_id = conn_req
        .endpoint_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("qs-{}", peer_addr.ip()));

    let (peer_display_name, peer_device_kind) = conn_req
        .endpoint_info
        .as_deref()
        .and_then(|bytes| decode_endpoint_info(bytes).ok())
        .unwrap_or_else(|| {
            let fallback_name = conn_req
                .endpoint_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Quick Share {peer_endpoint_id}"));
            (fallback_name, DeviceKind::Desktop)
        });

    // 2. Run UKEY2 P-256 Responder handshake
    let channel = match tokio::time::timeout(
        DEFAULT_QS_HANDSHAKE_TIMEOUT,
        ukey2_handshake_responder(&mut stream),
    )
    .await
    {
        Ok(Ok(ch)) => ch,
        _ => return,
    };
    let verification_code = channel.pin_code().to_string();

    // 3. Exchange Nearby Connections `ConnectionResponse` (unencrypted, per spec)
    let client_resp_bytes = match tokio::time::timeout(
        DEFAULT_QS_HANDSHAKE_TIMEOUT,
        read_length_prefixed(&mut stream),
    )
    .await
    {
        Ok(Ok(bytes)) => bytes,
        _ => return,
    };
    let Ok(client_resp_offline) = decode_proto::<OfflineFrame>(&client_resp_bytes, "OfflineFrame")
    else {
        return;
    };
    let client_accepted = client_resp_offline
        .v1
        .as_ref()
        .filter(|v1| v1.r#type == Some(V1FrameType::ConnectionResponse as i32))
        .and_then(|v1| v1.connection_response.as_ref())
        .is_some_and(|r| {
            r.response == Some(NearbyConnectionResponseStatus::Accept as i32) || r.status == Some(0)
        });
    if !client_accepted {
        return;
    }

    let local_info = handler.local_info().await;
    let server_conn_resp = offline_v1(V1Frame {
        r#type: Some(V1FrameType::ConnectionResponse as i32),
        connection_request: None,
        connection_response: Some(ConnectionResponseFrame {
            status: Some(0),
            handshake_data: Some(encode_responder_handshake_data(&local_info)),
            response: Some(NearbyConnectionResponseStatus::Accept as i32),
            os_info: Some(OsInfo {
                r#type: Some(current_os_type() as i32),
            }),
            multiplex_socket_bitmask: None,
            nearby_connections_version: Some(NEARBY_CONNECTIONS_VERSION),
            safe_to_disconnect_version: Some(1),
        }),
        payload_transfer: None,
        keep_alive: None,
        disconnection: None,
    });
    if write_length_prefixed(&mut stream, &encode_proto(&server_conn_resp))
        .await
        .is_err()
    {
        return;
    }

    // 4. Switch to encrypted D2D full-duplex framing
    let (read_half, mut write_half) = stream.into_split();
    let (mut encoder, decoder) = channel.split();
    let (mut frame_rx, reader_handle) = spawn_d2d_reader(read_half, decoder);

    let session_result = run_sharing_session(
        &mut write_half,
        &mut encoder,
        &mut frame_rx,
        peer_addr,
        peer_endpoint_id,
        peer_display_name,
        peer_device_kind,
        verification_code,
        handler,
    )
    .await;

    reader_handle.abort();
    let _ = session_result;
}

#[allow(clippy::too_many_arguments)]
async fn run_sharing_session<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
    peer_addr: SocketAddr,
    peer_endpoint_id: String,
    peer_display_name: String,
    peer_device_kind: DeviceKind,
    verification_code: String,
    handler: Arc<dyn QuickShareServerHandler>,
) -> CoreResult<()> {
    // 4a. PairedKey exchange + wait for IntroductionFrame.
    // Probes disconnect cleanly before IntroductionFrame; exit silently without notifying handler.
    let mut paired_key_sent = false;
    let introduction: IntroductionFrame = loop {
        let Some(frame) = recv_next_offline_handling_keepalive(
            write_half,
            encoder,
            frame_rx,
            DEFAULT_QS_IO_TIMEOUT,
        )
        .await?
        else {
            return Ok(());
        };

        let Some(v1) = frame.v1.as_ref() else {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "OfflineFrame missing V1Frame",
            ));
        };
        if v1.r#type == Some(V1FrameType::Disconnection as i32) {
            return Ok(());
        }

        let Some(sharing) = extract_sharing_v1(&frame) else {
            continue;
        };

        match SharingV1FrameType::try_from(sharing.r#type.unwrap_or(0)) {
            Ok(SharingV1FrameType::PairedKeyEncryption) => {
                if !paired_key_sent {
                    let mut signed_data = vec![0u8; 72];
                    let mut secret_id_hash = vec![0u8; 6];
                    OsRng.fill_bytes(&mut signed_data);
                    OsRng.fill_bytes(&mut secret_id_hash);
                    let reply = wrap_sharing_frame(
                        random_payload_id(),
                        SharingV1Frame {
                            r#type: Some(SharingV1FrameType::PairedKeyEncryption as i32),
                            introduction: None,
                            connection_response: None,
                            paired_key_encryption: Some(PairedKeyEncryptionFrame {
                                signed_data: Some(signed_data),
                                secret_id_hash: Some(secret_id_hash),
                                optional_signed_data: None,
                            }),
                            paired_key_result: None,
                            cancel_frame: None,
                        },
                    );
                    send_encrypted_offline(write_half, encoder, &reply).await?;
                    paired_key_sent = true;
                }
            }
            Ok(SharingV1FrameType::PairedKeyResult) => {
                let reply = wrap_sharing_frame(
                    random_payload_id(),
                    SharingV1Frame {
                        r#type: Some(SharingV1FrameType::PairedKeyResult as i32),
                        introduction: None,
                        connection_response: None,
                        paired_key_encryption: None,
                        paired_key_result: Some(PairedKeyResultFrame {
                            status: Some(PairedKeyResultStatus::Unable as i32),
                        }),
                        cancel_frame: None,
                    },
                );
                send_encrypted_offline(write_half, encoder, &reply).await?;
            }
            Ok(SharingV1FrameType::Introduction) => {
                if let Some(intro) = sharing.introduction {
                    break intro;
                }
                return Err(CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    "Quick Share Introduction frame missing body",
                ));
            }
            Ok(SharingV1FrameType::Cancel) => {
                return Ok(());
            }
            _ => {}
        }
    };

    // 4b. Parse and validate IntroductionFrame into QuickShareOfferItems
    let (items, mut expected) = match parse_introduction_frame(&introduction) {
        Ok(parsed) => parsed,
        Err(err) => {
            let _ = send_sharing_response(
                write_half,
                encoder,
                map_error_code_to_sharing_status(err.code),
            )
            .await;
            return Err(err);
        }
    };

    let session_id = Uuid::new_v4().to_string();
    let offer = QuickShareIncomingOffer {
        session_id: session_id.clone(),
        peer_endpoint_id,
        peer_display_name,
        peer_device_kind,
        peer_addr,
        verification_code,
        items,
    };

    // 4c. Await handler acceptance while concurrently listening for remote Cancel/Disconnection
    let offer_fut = handler.on_incoming_offer(offer);
    tokio::pin!(offer_fut);

    let decision = loop {
        tokio::select! {
            decision = &mut offer_fut => {
                break decision;
            }
            incoming = frame_rx.recv() => {
                match incoming {
                    Some(Ok(frame)) => {
                        if let Some(v1) = frame.v1.as_ref() {
                            if v1.r#type == Some(V1FrameType::KeepAlive as i32) {
                                let _ = maybe_ack_keepalive(write_half, encoder, v1).await;
                                continue;
                            }
                            if v1.r#type == Some(V1FrameType::Disconnection as i32) {
                                let err = CoreError::new(
                                    ErrorCode::TransferCancelledRemote,
                                    "Quick Share sender disconnected before offer acceptance",
                                );
                                handler.on_transfer_finished(&session_id, Err(err.clone())).await;
                                return Err(err);
                            }
                        }
                        if let Some(sharing) = extract_sharing_v1(&frame) {
                            if sharing.r#type == Some(SharingV1FrameType::Cancel as i32) {
                                let err = CoreError::new(
                                    ErrorCode::TransferCancelledRemote,
                                    "Quick Share sender cancelled offer during waiting_acceptance",
                                );
                                handler.on_transfer_finished(&session_id, Err(err.clone())).await;
                                return Err(err);
                            }
                        }
                    }
                    Some(Err(err)) => {
                        handler.on_transfer_finished(&session_id, Err(err.clone())).await;
                        return Err(err);
                    }
                    None => {
                        let err = CoreError::new(
                            ErrorCode::TransferCancelledRemote,
                            "Quick Share sender closed connection while waiting for acceptance",
                        );
                        handler.on_transfer_finished(&session_id, Err(err.clone())).await;
                        return Err(err);
                    }
                }
            }
        }
    };

    let sink = match decision {
        QuickShareAcceptDecision::Accept { sink } => {
            if let Err(err) =
                send_sharing_response(write_half, encoder, SharingConnectionResponseStatus::Accept)
                    .await
            {
                sink.on_cancel().await;
                handler
                    .on_transfer_finished(&session_id, Err(err.clone()))
                    .await;
                return Err(err);
            }
            sink
        }
        QuickShareAcceptDecision::Reject(code) => {
            let status = map_error_code_to_sharing_status(code);
            let _ = send_sharing_response(write_half, encoder, status).await;
            let err = CoreError::new(code, format!("Quick Share offer rejected ({code})"));
            handler
                .on_transfer_finished(&session_id, Err(err.clone()))
                .await;
            return Err(err);
        }
    };

    // 4d. Receive streaming FILE chunks and BYTES text/URL payloads
    let mut local_cancel_rx = sink.cancel_receiver();
    let transfer_res = receive_payloads_loop(
        write_half,
        encoder,
        frame_rx,
        &*sink,
        &mut expected,
        local_cancel_rx.as_mut(),
    )
    .await;

    match transfer_res {
        Ok(()) => {
            let disc = offline_v1(V1Frame {
                r#type: Some(V1FrameType::Disconnection as i32),
                connection_request: None,
                connection_response: None,
                payload_transfer: None,
                keep_alive: None,
                disconnection: Some(DisconnectionFrame {
                    request_safe_to_disconnect: Some(true),
                    ack_safe_to_disconnect: Some(true),
                }),
            });
            let _ = send_encrypted_offline(write_half, encoder, &disc).await;
            let _ = write_half.shutdown().await;
            handler.on_transfer_finished(&session_id, Ok(())).await;
            Ok(())
        }
        Err(err) => {
            if err.code != ErrorCode::TransferCancelledRemote {
                let _ = send_cancel_frame(write_half, encoder).await;
                let _ = write_half.shutdown().await;
                // Allow the peer to read the CancelFrame before dropping the socket
                // (prevents Windows Winsock from issuing an immediate TCP RST when
                // unread sender chunks remain in the receive buffer).
                let _ = tokio::time::timeout(Duration::from_millis(50), async {
                    while frame_rx.recv().await.is_some() {}
                })
                .await;
            }
            sink.on_cancel().await;
            handler
                .on_transfer_finished(&session_id, Err(err.clone()))
                .await;
            Err(err)
        }
    }
}

async fn receive_payloads_loop<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
    sink: &dyn QuickSharePayloadSink,
    expected: &mut HashMap<i64, ExpectedPayload>,
    mut local_cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> CoreResult<()> {
    while !expected.is_empty() {
        if local_cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "Quick Share receive cancelled by local user",
            ));
        }

        let frame_opt = match local_cancel_rx.as_mut() {
            Some(cancel_rx) => {
                tokio::select! {
                    biased;
                    changed = cancel_rx.changed() => {
                        if changed.is_ok() && *cancel_rx.borrow() {
                            return Err(CoreError::new(
                                ErrorCode::TransferCancelledLocal,
                                "Quick Share receive cancelled by local user",
                            ));
                        }
                        continue;
                    }
                    res = tokio::time::timeout(DEFAULT_QS_IO_TIMEOUT, frame_rx.recv()) => {
                        match res {
                            Ok(opt) => opt,
                            Err(_) => {
                                return Err(CoreError::new(
                                    ErrorCode::TimeoutTransferIdle,
                                    "timed out waiting for Quick Share payload chunk",
                                ));
                            }
                        }
                    }
                }
            }
            None => match tokio::time::timeout(DEFAULT_QS_IO_TIMEOUT, frame_rx.recv()).await {
                Ok(opt) => opt,
                Err(_) => {
                    return Err(CoreError::new(
                        ErrorCode::TimeoutTransferIdle,
                        "timed out waiting for Quick Share payload chunk",
                    ));
                }
            },
        };

        let Some(frame_res) = frame_opt else {
            return Err(CoreError::new(
                ErrorCode::ConnectionReset,
                "Quick Share peer disconnected before all payloads completed",
            ));
        };
        let frame = frame_res?;

        let Some(v1) = frame.v1.as_ref() else {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "OfflineFrame missing V1Frame during transfer",
            ));
        };

        match V1FrameType::try_from(v1.r#type.unwrap_or(0)) {
            Ok(V1FrameType::KeepAlive) => {
                maybe_ack_keepalive(write_half, encoder, v1).await?;
            }
            Ok(V1FrameType::Disconnection) => {
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledRemote,
                    "Quick Share peer disconnected before all payloads completed",
                ));
            }
            Ok(V1FrameType::PayloadTransfer) => {
                let Some(pt) = v1.payload_transfer.as_ref() else {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        "PayloadTransfer frame missing body",
                    ));
                };

                if pt.packet_type == Some(PacketType::Control as i32) {
                    if let Some(ctrl) = pt.control_message.as_ref() {
                        if ctrl.event == Some(PayloadControlEvent::PayloadCanceled as i32) {
                            return Err(CoreError::new(
                                ErrorCode::TransferCancelledRemote,
                                "Quick Share sender cancelled payload transfer",
                            ));
                        }
                        if ctrl.event == Some(PayloadControlEvent::PayloadError as i32) {
                            return Err(CoreError::new(
                                ErrorCode::ConnectionReset,
                                "Quick Share sender reported payload transfer error",
                            ));
                        }
                    }
                    continue;
                }

                let header = pt.payload_header.as_ref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        "PayloadTransfer DATA frame missing payload_header",
                    )
                })?;
                let payload_id = header.id.ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        "PayloadHeader missing payload id",
                    )
                })?;

                // Check if this is a Quick Share control frame (such as CancelFrame)
                if !expected.contains_key(&payload_id) {
                    if let Some(sharing) = extract_sharing_v1(&frame) {
                        if sharing.r#type == Some(SharingV1FrameType::Cancel as i32) {
                            return Err(CoreError::new(
                                ErrorCode::TransferCancelledRemote,
                                "Quick Share sender sent CancelFrame",
                            ));
                        }
                    }
                    continue;
                }

                let chunk = pt.payload_chunk.as_ref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        "PayloadTransfer DATA frame missing payload_chunk",
                    )
                })?;
                let flags = chunk.flags.unwrap_or(0);
                let is_last = (flags & PAYLOAD_CHUNK_FLAG_LAST_CHUNK) != 0;
                let offset_i64 = chunk.offset.unwrap_or(0);
                if offset_i64 < 0 {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!("negative Quick Share chunk offset {offset_i64}"),
                    ));
                }
                let offset = offset_i64 as u64;
                let body = chunk.body.as_deref().unwrap_or(&[]);

                let mut finished_payload_text: Option<Vec<u8>> = None;
                let mut finished_file = false;

                match expected.get_mut(&payload_id) {
                    Some(ExpectedPayload::File {
                        expected_size,
                        received,
                    }) => {
                        if !body.is_empty() {
                            if offset != *received {
                                return Err(CoreError::new(
                                    ErrorCode::IntegritySizeMismatch,
                                    format!(
                                        "Quick Share file payload {payload_id} chunk offset {offset} != expected {}",
                                        *received
                                    ),
                                ));
                            }
                            let next_received =
                                received.checked_add(body.len() as u64).ok_or_else(|| {
                                    CoreError::new(
                                        ErrorCode::IntegritySizeMismatch,
                                        "Quick Share file payload byte count overflow",
                                    )
                                })?;
                            if next_received > *expected_size {
                                return Err(CoreError::new(
                                    ErrorCode::IntegritySizeMismatch,
                                    format!(
                                        "Quick Share file payload {payload_id} exceeded declared size {} bytes",
                                        *expected_size
                                    ),
                                ));
                            }
                            sink.on_file_chunk(payload_id, offset, body).await?;
                            *received = next_received;
                        }

                        if is_last {
                            if *received != *expected_size {
                                return Err(CoreError::new(
                                    ErrorCode::IntegritySizeMismatch,
                                    format!(
                                        "Quick Share file payload {payload_id} ended at {} bytes (expected {})",
                                        *received, *expected_size
                                    ),
                                ));
                            }
                            finished_file = true;
                        }
                    }
                    Some(ExpectedPayload::Text { expected_size, buf }) => {
                        if !body.is_empty() {
                            if offset != buf.len() as u64 {
                                return Err(CoreError::new(
                                    ErrorCode::IntegritySizeMismatch,
                                    format!(
                                        "Quick Share text payload {payload_id} chunk offset {offset} != expected {}",
                                        buf.len()
                                    ),
                                ));
                            }
                            let next_len = buf.len() + body.len();
                            if next_len as u64 > *expected_size || next_len > MAX_QS_FRAME_BYTES {
                                return Err(CoreError::new(
                                    ErrorCode::IntegritySizeMismatch,
                                    format!(
                                        "Quick Share text payload {payload_id} exceeded declared size {} bytes",
                                        *expected_size
                                    ),
                                ));
                            }
                            buf.extend_from_slice(body);
                        }
                        if is_last {
                            if buf.len() as u64 != *expected_size {
                                return Err(CoreError::new(
                                    ErrorCode::IntegritySizeMismatch,
                                    format!(
                                        "Quick Share text payload {payload_id} ended at {} bytes (expected {})",
                                        buf.len(),
                                        *expected_size
                                    ),
                                ));
                            }
                            finished_payload_text = Some(std::mem::take(buf));
                        }
                    }
                    None => {}
                }

                if finished_file {
                    sink.on_file_complete(payload_id).await?;
                    expected.remove(&payload_id);
                } else if let Some(text_bytes) = finished_payload_text {
                    let text = String::from_utf8(text_bytes).map_err(|e| {
                        CoreError::new(
                            ErrorCode::ProtocolMalformedFrame,
                            format!(
                                "Quick Share text payload {payload_id} is not valid UTF-8: {e}"
                            ),
                        )
                    })?;
                    sink.on_text_payload(payload_id, text).await?;
                    expected.remove(&payload_id);
                }
            }
            _ => {}
        }
    }

    Ok(())
}

fn parse_introduction_frame(
    intro: &IntroductionFrame,
) -> CoreResult<(Vec<QuickShareOfferItem>, HashMap<i64, ExpectedPayload>)> {
    let total_items = intro.file_metadata.len() + intro.text_metadata.len();
    if total_items == 0 {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "Quick Share IntroductionFrame contains no items",
        ));
    }
    if total_items > MAX_QS_MANIFEST_ITEMS {
        return Err(CoreError::new(
            ErrorCode::ManifestLimitExceeded,
            format!(
                "Quick Share IntroductionFrame has {total_items} items (max {MAX_QS_MANIFEST_ITEMS})"
            ),
        ));
    }

    let mut items = Vec::with_capacity(total_items);
    let mut expected = HashMap::with_capacity(total_items);
    let mut seen_payload_ids = HashSet::with_capacity(total_items);

    for (idx, file_meta) in intro.file_metadata.iter().enumerate() {
        let raw_name = file_meta.name.as_deref().unwrap_or("");
        let sanitized = sanitize_relative_path(raw_name)?;
        if sanitized.contains('/') {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!("Quick Share file name '{raw_name}' contains nested directory path"),
            ));
        }

        let size_i64 = file_meta.size.ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "Quick Share FileMetadata missing size",
            )
        })?;
        if size_i64 < 0 {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("Quick Share FileMetadata has negative size {size_i64}"),
            ));
        }
        let payload_id = file_meta.payload_id.ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "Quick Share FileMetadata missing payload_id",
            )
        })?;
        if !seen_payload_ids.insert(payload_id) {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("duplicate Quick Share payload_id {payload_id}"),
            ));
        }

        let item_id = file_meta
            .id
            .map(|id| format!("qs-file-{id}"))
            .unwrap_or_else(|| format!("qs-file-{idx}"));
        let mime_type = file_meta
            .mime_type
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "application/octet-stream".to_string());

        items.push(QuickShareOfferItem {
            item_id,
            payload_id,
            kind: ItemKind::File,
            name: sanitized,
            size_bytes: size_i64 as u64,
            mime_type,
            text_title: None,
        });
        expected.insert(
            payload_id,
            ExpectedPayload::File {
                expected_size: size_i64 as u64,
                received: 0,
            },
        );
    }

    for (idx, text_meta) in intro.text_metadata.iter().enumerate() {
        let size_i64 = text_meta.size.ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "Quick Share TextMetadata missing size",
            )
        })?;
        if size_i64 < 0 || size_i64 as usize > MAX_QS_FRAME_BYTES {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("invalid Quick Share TextMetadata size {size_i64}"),
            ));
        }
        let payload_id = text_meta.payload_id.ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "Quick Share TextMetadata missing payload_id",
            )
        })?;
        if !seen_payload_ids.insert(payload_id) {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("duplicate Quick Share payload_id {payload_id}"),
            ));
        }

        let (kind, default_name, mime_type) = match TextMetadataType::try_from(
            text_meta.text_type.unwrap_or(TextMetadataType::Text as i32),
        ) {
            Ok(TextMetadataType::Url) => (ItemKind::Link, "Link", "text/uri-list"),
            _ => (ItemKind::Text, "Text", "text/plain"),
        };

        let text_title = text_meta
            .text_title
            .clone()
            .filter(|s| !s.trim().is_empty());
        let name = text_title
            .clone()
            .unwrap_or_else(|| default_name.to_string());
        let item_id = text_meta
            .id
            .map(|id| format!("qs-text-{id}"))
            .unwrap_or_else(|| format!("qs-text-{idx}"));

        items.push(QuickShareOfferItem {
            item_id,
            payload_id,
            kind,
            name,
            size_bytes: size_i64 as u64,
            mime_type: mime_type.to_string(),
            text_title,
        });
        expected.insert(
            payload_id,
            ExpectedPayload::Text {
                expected_size: size_i64 as u64,
                buf: Vec::with_capacity(size_i64 as usize),
            },
        );
    }

    Ok((items, expected))
}

async fn recv_next_offline_handling_keepalive<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
    timeout: Duration,
) -> CoreResult<Option<OfflineFrame>> {
    loop {
        let next = tokio::time::timeout(timeout, frame_rx.recv())
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::TimeoutHandshake,
                    "timed out waiting for Quick Share session frame",
                )
            })?;
        let Some(frame_res) = next else {
            return Ok(None);
        };
        let frame = frame_res?;
        if let Some(v1) = frame.v1.as_ref() {
            if v1.r#type == Some(V1FrameType::KeepAlive as i32) {
                maybe_ack_keepalive(write_half, encoder, v1).await?;
                continue;
            }
        }
        return Ok(Some(frame));
    }
}

pub(crate) async fn maybe_ack_keepalive<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    v1: &V1Frame,
) -> CoreResult<()> {
    if let Some(ka) = v1.keep_alive.as_ref() {
        if ka.ack != Some(true) {
            let ack = offline_v1(V1Frame {
                r#type: Some(V1FrameType::KeepAlive as i32),
                connection_request: None,
                connection_response: None,
                payload_transfer: None,
                keep_alive: Some(KeepAliveFrame {
                    ack: Some(true),
                    seq_num: ka.seq_num,
                }),
                disconnection: None,
            });
            send_encrypted_offline(write_half, encoder, &ack).await?;
        }
    }
    Ok(())
}

async fn send_sharing_response<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    status: SharingConnectionResponseStatus,
) -> CoreResult<()> {
    let frame = wrap_sharing_frame(
        random_payload_id(),
        SharingV1Frame {
            r#type: Some(SharingV1FrameType::Response as i32),
            introduction: None,
            connection_response: Some(SharingConnectionResponseFrame {
                status: Some(status as i32),
            }),
            paired_key_encryption: None,
            paired_key_result: None,
            cancel_frame: None,
        },
    );
    send_encrypted_offline(write_half, encoder, &frame).await
}

pub(crate) async fn send_cancel_frame<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
) -> CoreResult<()> {
    let frame = wrap_sharing_frame(
        random_payload_id(),
        SharingV1Frame {
            r#type: Some(SharingV1FrameType::Cancel as i32),
            introduction: None,
            connection_response: None,
            paired_key_encryption: None,
            paired_key_result: None,
            cancel_frame: Some(CancelFrame {}),
        },
    );
    send_encrypted_offline(write_half, encoder, &frame).await
}
