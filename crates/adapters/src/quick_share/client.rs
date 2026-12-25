//! Pure-Tokio Quick Share LAN TCP client implementing endpoint probing and
//! full Nearby Connections + UKEY2 + D2D + Quick Share streaming transfers
//! (`specs/adapters.md` §5.2).

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use dazzdrop_core::{CoreError, CoreResult, DeviceKind, ErrorCode, ItemKind};
use rand::rngs::OsRng;
use rand::RngCore;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

use crate::quick_share::d2d::{D2DChannel, D2DEncoder};
use crate::quick_share::discovery::{
    encode_endpoint_info, encode_endpoint_name, now_timestamp_ms, QuickSharePeer,
};
use crate::quick_share::proto::{
    decode_proto, encode_proto, file_type_from_mime, map_sharing_response_status,
    offline_bytes_payload, offline_v1, read_length_prefixed, wrap_sharing_frame,
    write_length_prefixed, ConnectionRequestFrame, ConnectionResponseFrame, DisconnectionFrame,
    FileMetadata, IntroductionFrame, NearbyConnectionResponseStatus, OfflineFrame, OsInfo, OsType,
    PacketType, PairedKeyEncryptionFrame, PairedKeyResultFrame, PairedKeyResultStatus,
    PayloadChunk, PayloadControlEvent, PayloadHeader, PayloadTransferFrame, PayloadType,
    SharingConnectionResponseStatus, SharingV1Frame, SharingV1FrameType, TextMetadata,
    TextMetadataType, V1Frame, V1FrameType, PAYLOAD_CHUNK_FLAG_LAST_CHUNK,
};
use crate::quick_share::server::{
    current_os_type, decode_responder_handshake_data, maybe_ack_keepalive, random_payload_id,
    send_cancel_frame, send_encrypted_offline, spawn_d2d_reader, QuickShareLocalInfo,
    DEFAULT_QS_HANDSHAKE_TIMEOUT, DEFAULT_QS_IO_TIMEOUT,
};
use crate::quick_share::ukey2::ukey2_handshake_initiator;

/// Nearby Connections `Medium.WIFI_LAN` enum value.
const NEARBY_MEDIUM_WIFI_LAN: i32 = 5;

/// Streaming file chunk size (`64 KiB`).
const QS_FILE_CHUNK_BYTES: usize = 64 * 1024;

/// Data source for an outgoing Quick Share transfer item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickShareOutgoingSource {
    /// Streams bytes directly from a file on disk without buffering in RAM.
    FilePath(PathBuf),
    /// Sends an in-memory file byte buffer.
    Bytes(Vec<u8>),
    /// Sends a UTF-8 text or URL string payload.
    Text(String),
}

/// Outgoing item descriptor submitted to [`QuickShareClient::send_transfer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickShareOutgoingItem {
    pub item_id: String,
    pub kind: ItemKind,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub source: QuickShareOutgoingSource,
}

impl QuickShareOutgoingItem {
    /// Creates an outgoing file item backed by a local file path.
    pub fn file_from_path(
        item_id: impl Into<String>,
        name: impl Into<String>,
        mime_type: impl Into<String>,
        size_bytes: u64,
        path: PathBuf,
    ) -> Self {
        Self {
            item_id: item_id.into(),
            kind: ItemKind::File,
            name: name.into(),
            mime_type: mime_type.into(),
            size_bytes,
            source: QuickShareOutgoingSource::FilePath(path),
        }
    }

    /// Creates an outgoing inline UTF-8 text item.
    pub fn text(
        item_id: impl Into<String>,
        title: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        let content = text.into();
        let size_bytes = content.len() as u64;
        Self {
            item_id: item_id.into(),
            kind: ItemKind::Text,
            name: title.into(),
            mime_type: "text/plain".to_string(),
            size_bytes,
            source: QuickShareOutgoingSource::Text(content),
        }
    }

    /// Creates an outgoing URL link item.
    pub fn link(
        item_id: impl Into<String>,
        title: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        let content = url.into();
        let size_bytes = content.len() as u64;
        Self {
            item_id: item_id.into(),
            kind: ItemKind::Link,
            name: title.into(),
            mime_type: "text/uri-list".to_string(),
            size_bytes,
            source: QuickShareOutgoingSource::Text(content),
        }
    }
}

/// Live streaming progress update emitted by [`QuickShareClient::send_transfer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickShareProgress {
    pub item_id: String,
    pub payload_id: i64,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
}

/// Pure-Tokio Quick Share LAN TCP client.
#[derive(Debug, Clone)]
pub struct QuickShareClient {
    connect_timeout: Duration,
    io_timeout: Duration,
}

impl Default for QuickShareClient {
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_QS_HANDSHAKE_TIMEOUT,
            io_timeout: DEFAULT_QS_IO_TIMEOUT,
        }
    }
}

impl QuickShareClient {
    /// Creates a [`QuickShareClient`] with default handshake and I/O timeouts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a [`QuickShareClient`] with explicit connect and I/O timeouts.
    pub fn with_timeouts(connect_timeout: Duration, io_timeout: Duration) -> Self {
        Self {
            connect_timeout,
            io_timeout,
        }
    }

    /// Actively probes a Quick Share LAN endpoint at `addr`: connects TCP,
    /// exchanges `ConnectionRequest` + UKEY2 P-256 + `ConnectionResponse`, and
    /// returns the discovered [`QuickSharePeer`] metadata without initiating an offer.
    pub async fn probe_endpoint(
        &self,
        addr: SocketAddr,
        local_info: QuickShareLocalInfo,
        timeout: Duration,
    ) -> CoreResult<QuickSharePeer> {
        tokio::time::timeout(timeout, async move {
            let (mut stream, channel, peer_info) =
                connect_and_handshake(addr, &local_info, timeout).await?;

            // Cleanly close via encrypted DisconnectionFrame so server does not treat as error
            let (mut encoder, _decoder) = channel.split();
            let disc = offline_v1(V1Frame {
                r#type: Some(V1FrameType::Disconnection as i32),
                connection_request: None,
                connection_response: None,
                payload_transfer: None,
                keep_alive: None,
                disconnection: Some(DisconnectionFrame {
                    request_safe_to_disconnect: Some(true),
                    ack_safe_to_disconnect: Some(false),
                }),
            });
            let _ = send_encrypted_offline(&mut stream, &mut encoder, &disc).await;
            Ok(peer_info)
        })
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutHandshake,
                format!("Quick Share probe to {addr} timed out"),
            )
        })?
    }

    /// Executes a complete Quick Share LAN transfer to `addr`:
    ///
    /// 1. Nearby Connections `ConnectionRequest` + UKEY2 P-256 handshake
    /// 2. Immediately invokes `on_pin(pin_code)` with the 4-digit verification code
    /// 3. Nearby Connections `ConnectionResponse` + Quick Share PairedKey exchange
    /// 4. Sends `IntroductionFrame` and waits for `SharingConnectionResponseFrame`
    ///    (`ACCEPT` / `REJECT` / `NOT_ENOUGH_SPACE` / `TIMED_OUT`)
    /// 5. Streams `FILE` chunks and `BYTES` text/URL payloads with progress &
    ///    bidirectional mid-stream `CancelFrame` handling.
    pub async fn send_transfer<FPin, FProg>(
        &self,
        addr: SocketAddr,
        local_info: QuickShareLocalInfo,
        items: Vec<QuickShareOutgoingItem>,
        mut cancel_rx: watch::Receiver<bool>,
        on_pin: FPin,
        mut on_progress: FProg,
    ) -> CoreResult<()>
    where
        FPin: FnOnce(String) + Send,
        FProg: FnMut(QuickShareProgress) + Send,
    {
        if *cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "Quick Share transfer cancelled before start",
            ));
        }

        let prepared = prepare_outgoing_items(items).await?;

        let (stream, channel, _peer) =
            connect_and_handshake(addr, &local_info, self.connect_timeout).await?;

        // Immediately expose the derived 4-digit PIN so the engine transitions
        // to `waiting_acceptance` with `verification_code`.
        let pin_code = channel.pin_code().to_string();
        on_pin(pin_code);

        if *cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "Quick Share transfer cancelled after UKEY2 handshake",
            ));
        }

        let (read_half, mut write_half) = stream.into_split();
        let (mut encoder, decoder) = channel.split();
        let (mut frame_rx, reader_handle) = spawn_d2d_reader(read_half, decoder);

        let transfer_res = self
            .run_transfer_session(
                &mut write_half,
                &mut encoder,
                &mut frame_rx,
                &prepared,
                &mut cancel_rx,
                &mut on_progress,
            )
            .await;

        reader_handle.abort();
        transfer_res
    }

    async fn run_transfer_session<W, FProg>(
        &self,
        write_half: &mut W,
        encoder: &mut D2DEncoder,
        frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
        prepared: &[PreparedOutgoingItem],
        cancel_rx: &mut watch::Receiver<bool>,
        on_progress: &mut FProg,
    ) -> CoreResult<()>
    where
        W: AsyncWrite + Unpin,
        FProg: FnMut(QuickShareProgress) + Send,
    {
        // 1. PairedKey exchange (anonymous local mode)
        let mut signed_data = vec![0u8; 72];
        let mut secret_id_hash = vec![0u8; 6];
        OsRng.fill_bytes(&mut signed_data);
        OsRng.fill_bytes(&mut secret_id_hash);

        let paired_enc = wrap_sharing_frame(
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
        send_encrypted_offline(write_half, encoder, &paired_enc).await?;

        let server_pk_enc = await_sharing_frame(
            write_half,
            encoder,
            frame_rx,
            cancel_rx,
            self.io_timeout,
            SharingV1FrameType::PairedKeyEncryption,
        )
        .await?;
        let _ = server_pk_enc;

        let paired_res = wrap_sharing_frame(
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
        send_encrypted_offline(write_half, encoder, &paired_res).await?;

        let _server_pk_res = await_sharing_frame(
            write_half,
            encoder,
            frame_rx,
            cancel_rx,
            self.io_timeout,
            SharingV1FrameType::PairedKeyResult,
        )
        .await?;

        // 2. Build and send IntroductionFrame
        let intro = build_introduction_frame(prepared);
        let intro_frame = wrap_sharing_frame(
            random_payload_id(),
            SharingV1Frame {
                r#type: Some(SharingV1FrameType::Introduction as i32),
                introduction: Some(intro),
                connection_response: None,
                paired_key_encryption: None,
                paired_key_result: None,
                cancel_frame: None,
            },
        );
        send_encrypted_offline(write_half, encoder, &intro_frame).await?;

        // 3. Await SharingConnectionResponseFrame (cancellable while waiting for user acceptance)
        let resp_sharing = await_sharing_frame(
            write_half,
            encoder,
            frame_rx,
            cancel_rx,
            self.io_timeout,
            SharingV1FrameType::Response,
        )
        .await?;

        let status = resp_sharing
            .connection_response
            .and_then(|r| r.status)
            .and_then(|raw| SharingConnectionResponseStatus::try_from(raw).ok())
            .unwrap_or(SharingConnectionResponseStatus::Unknown);
        map_sharing_response_status(status)?;

        // 4. Stream all items
        for item in prepared {
            check_local_or_remote_cancel(write_half, encoder, frame_rx, cancel_rx).await?;

            match &item.source {
                QuickShareOutgoingSource::Text(text) => {
                    let bytes = text.as_bytes().to_vec();
                    let total = bytes.len() as u64;
                    let frame = offline_bytes_payload(item.payload_id, bytes);
                    send_encrypted_offline(write_half, encoder, &frame).await?;
                    on_progress(QuickShareProgress {
                        item_id: item.item_id.clone(),
                        payload_id: item.payload_id,
                        bytes_transferred: total,
                        total_bytes: total,
                    });
                }
                QuickShareOutgoingSource::Bytes(data) => {
                    stream_file_bytes(
                        write_half,
                        encoder,
                        frame_rx,
                        cancel_rx,
                        item,
                        data,
                        on_progress,
                    )
                    .await?;
                }
                QuickShareOutgoingSource::FilePath(path) => {
                    stream_file_from_disk(
                        write_half,
                        encoder,
                        frame_rx,
                        cancel_rx,
                        item,
                        path,
                        on_progress,
                    )
                    .await?;
                }
            }
        }

        // 5. Wait for receiver confirmation (DisconnectionFrame or clean EOF) or remote CancelFrame
        loop {
            if *cancel_rx.borrow() {
                let _ = send_cancel_frame(write_half, encoder).await;
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "Quick Share transfer cancelled by local user",
                ));
            }
            tokio::select! {
                biased;
                changed = cancel_rx.changed() => {
                    if changed.is_ok() && *cancel_rx.borrow() {
                        let _ = send_cancel_frame(write_half, encoder).await;
                        return Err(CoreError::new(
                            ErrorCode::TransferCancelledLocal,
                            "Quick Share transfer cancelled by local user",
                        ));
                    }
                }
                res = tokio::time::timeout(self.io_timeout, frame_rx.recv()) => {
                    match res {
                        Ok(Some(Ok(frame))) => {
                            if let Some(v1) = frame.v1.as_ref() {
                                if v1.r#type == Some(V1FrameType::KeepAlive as i32) {
                                    let _ = maybe_ack_keepalive(write_half, encoder, v1).await;
                                    continue;
                                }
                                if v1.r#type == Some(V1FrameType::Disconnection as i32) {
                                    return Ok(());
                                }
                            }
                            check_incoming_frame_for_cancel(&frame)?;
                        }
                        Ok(Some(Err(err))) => return Err(err),
                        Ok(None) => {
                            // Peer closed cleanly after receiving all payloads
                            return Ok(());
                        }
                        Err(_) => {
                            return Err(CoreError::new(
                                ErrorCode::TimeoutTransferIdle,
                                "timed out waiting for Quick Share transfer completion",
                            ));
                        }
                    }
                }
            }
        }
    }
}

struct PreparedOutgoingItem {
    item_id: String,
    wire_id: i64,
    payload_id: i64,
    kind: ItemKind,
    name: String,
    mime_type: String,
    size_bytes: u64,
    source: QuickShareOutgoingSource,
}

async fn prepare_outgoing_items(
    items: Vec<QuickShareOutgoingItem>,
) -> CoreResult<Vec<PreparedOutgoingItem>> {
    if items.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "Quick Share transfer requires at least one item",
        ));
    }

    let mut prepared = Vec::with_capacity(items.len());
    for (idx, item) in items.into_iter().enumerate() {
        if item.kind == ItemKind::Directory {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                "Quick Share does not support native directory transfers",
            ));
        }

        let size_bytes = match &item.source {
            QuickShareOutgoingSource::FilePath(path) => {
                let meta = tokio::fs::metadata(path).await.map_err(|e| {
                    let code = if e.kind() == ErrorKind::NotFound {
                        ErrorCode::StorageItemNotFound
                    } else {
                        ErrorCode::StorageIoError
                    };
                    CoreError::new(
                        code,
                        format!("failed reading metadata for '{}': {e}", path.display()),
                    )
                })?;
                if meta.is_dir() {
                    return Err(CoreError::new(
                        ErrorCode::AdapterCapabilityUnsupported,
                        "Quick Share does not support native directory transfers",
                    ));
                }
                meta.len()
            }
            QuickShareOutgoingSource::Bytes(bytes) => bytes.len() as u64,
            QuickShareOutgoingSource::Text(text) => text.len() as u64,
        };

        let wire_id = (idx as i64) + 1;
        let payload_id = random_payload_id();
        prepared.push(PreparedOutgoingItem {
            item_id: item.item_id,
            wire_id,
            payload_id,
            kind: item.kind,
            name: item.name,
            mime_type: item.mime_type,
            size_bytes,
            source: item.source,
        });
    }

    Ok(prepared)
}

fn build_introduction_frame(items: &[PreparedOutgoingItem]) -> IntroductionFrame {
    let mut file_metadata = Vec::new();
    let mut text_metadata = Vec::new();

    for item in items {
        match item.kind {
            ItemKind::File => {
                file_metadata.push(FileMetadata {
                    name: Some(item.name.clone()),
                    file_type: Some(file_type_from_mime(&item.mime_type) as i32),
                    payload_id: Some(item.payload_id),
                    size: Some(item.size_bytes as i64),
                    mime_type: Some(item.mime_type.clone()),
                    id: Some(item.wire_id),
                    parent_folder: None,
                });
            }
            ItemKind::Text => {
                text_metadata.push(TextMetadata {
                    text_title: Some(item.name.clone()),
                    text_type: Some(TextMetadataType::Text as i32),
                    payload_id: Some(item.payload_id),
                    size: Some(item.size_bytes as i64),
                    id: Some(item.wire_id),
                    sensitive_text: None,
                });
            }
            ItemKind::Link => {
                text_metadata.push(TextMetadata {
                    text_title: Some(item.name.clone()),
                    text_type: Some(TextMetadataType::Url as i32),
                    payload_id: Some(item.payload_id),
                    size: Some(item.size_bytes as i64),
                    id: Some(item.wire_id),
                    sensitive_text: None,
                });
            }
            ItemKind::Directory => {}
        }
    }

    IntroductionFrame {
        file_metadata,
        text_metadata,
        required_package: None,
    }
}

async fn connect_and_handshake(
    addr: SocketAddr,
    local_info: &QuickShareLocalInfo,
    timeout: Duration,
) -> CoreResult<(TcpStream, D2DChannel, QuickSharePeer)> {
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(addr))
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutHandshake,
                format!("timed out connecting to Quick Share peer at {addr}"),
            )
        })?
        .map_err(|e| {
            let code = match e.kind() {
                ErrorKind::ConnectionRefused => ErrorCode::ConnectionRefused,
                _ => ErrorCode::NetworkUnreachable,
            };
            CoreError::new(
                code,
                format!("failed connecting to Quick Share peer at {addr}: {e}"),
            )
        })?;
    let _ = stream.set_nodelay(true);

    // 1. Send Nearby Connections ConnectionRequest
    let endpoint_name = encode_endpoint_name(&local_info.endpoint_id)
        .unwrap_or_else(|_| local_info.endpoint_id.clone());
    let endpoint_info = encode_endpoint_info(&local_info.display_name, local_info.device_kind);
    let mut nonce_bytes = [0u8; 4];
    OsRng.fill_bytes(&mut nonce_bytes);

    let conn_req = offline_v1(V1Frame {
        r#type: Some(V1FrameType::ConnectionRequest as i32),
        connection_request: Some(ConnectionRequestFrame {
            endpoint_id: Some(local_info.endpoint_id.clone()),
            endpoint_name: Some(endpoint_name),
            handshake_data: None,
            nonce: Some(i32::from_be_bytes(nonce_bytes)),
            mediums: vec![NEARBY_MEDIUM_WIFI_LAN],
            endpoint_info: Some(endpoint_info),
            medium_metadata: None,
            keep_alive_interval_millis: Some(5_000),
            keep_alive_timeout_millis: Some(30_000),
        }),
        connection_response: None,
        payload_transfer: None,
        keep_alive: None,
        disconnection: None,
    });
    write_length_prefixed(&mut stream, &encode_proto(&conn_req)).await?;

    // 2. Run UKEY2 P-256 Initiator handshake
    let channel = tokio::time::timeout(timeout, ukey2_handshake_initiator(&mut stream))
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutHandshake,
                format!("UKEY2 handshake with Quick Share peer {addr} timed out"),
            )
        })??;

    // 3. Exchange Nearby Connections ConnectionResponse
    let client_conn_resp = offline_v1(V1Frame {
        r#type: Some(V1FrameType::ConnectionResponse as i32),
        connection_request: None,
        connection_response: Some(ConnectionResponseFrame {
            status: Some(0),
            handshake_data: None,
            response: Some(NearbyConnectionResponseStatus::Accept as i32),
            os_info: Some(OsInfo {
                r#type: Some(current_os_type() as i32),
            }),
            multiplex_socket_bitmask: None,
            nearby_connections_version: Some(1),
            safe_to_disconnect_version: Some(1),
        }),
        payload_transfer: None,
        keep_alive: None,
        disconnection: None,
    });
    write_length_prefixed(&mut stream, &encode_proto(&client_conn_resp)).await?;

    let server_resp_bytes = tokio::time::timeout(timeout, read_length_prefixed(&mut stream))
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::TimeoutHandshake,
                format!("timed out reading Quick Share ConnectionResponse from {addr}"),
            )
        })??;
    let server_resp_offline: OfflineFrame = decode_proto(&server_resp_bytes, "OfflineFrame")?;
    let server_resp = server_resp_offline
        .v1
        .filter(|v1| v1.r#type == Some(V1FrameType::ConnectionResponse as i32))
        .and_then(|v1| v1.connection_response)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                "expected Nearby Connections ConnectionResponse from Quick Share peer",
            )
        })?;

    let accepted = server_resp.response == Some(NearbyConnectionResponseStatus::Accept as i32)
        || server_resp.status == Some(0);
    if !accepted {
        return Err(CoreError::new(
            ErrorCode::TransferRejectedByUser,
            "Quick Share peer rejected Nearby Connections session",
        ));
    }

    let (peer_endpoint_id, peer_display_name, peer_device_kind) = server_resp
        .handshake_data
        .as_deref()
        .and_then(decode_responder_handshake_data)
        .unwrap_or_else(|| {
            let device_kind = match server_resp
                .os_info
                .and_then(|os| os.r#type)
                .and_then(|t| OsType::try_from(t).ok())
            {
                Some(OsType::Android) => DeviceKind::Mobile,
                _ => DeviceKind::Desktop,
            };
            (
                format!("qs-{}", addr.ip()),
                format!("Quick Share {}", addr.ip()),
                device_kind,
            )
        });

    let peer = QuickSharePeer {
        endpoint_id: peer_endpoint_id,
        display_name: peer_display_name,
        device_kind: peer_device_kind,
        ip: addr.ip(),
        port: addr.port(),
        last_seen_at: now_timestamp_ms(),
    };

    Ok((stream, channel, peer))
}

async fn await_sharing_frame<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
    cancel_rx: &mut watch::Receiver<bool>,
    timeout: Duration,
    expected_type: SharingV1FrameType,
) -> CoreResult<SharingV1Frame> {
    loop {
        if *cancel_rx.borrow() {
            let _ = send_cancel_frame(write_half, encoder).await;
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "Quick Share transfer cancelled by local user",
            ));
        }

        let next = tokio::select! {
            biased;
            changed = cancel_rx.changed() => {
                if changed.is_ok() && *cancel_rx.borrow() {
                    let _ = send_cancel_frame(write_half, encoder).await;
                    return Err(CoreError::new(
                        ErrorCode::TransferCancelledLocal,
                        "Quick Share transfer cancelled by local user",
                    ));
                }
                continue;
            }
            res = tokio::time::timeout(timeout, frame_rx.recv()) => {
                match res {
                    Ok(opt) => opt,
                    Err(_) => {
                        return Err(CoreError::new(
                            ErrorCode::TimeoutOfferExpired,
                            format!("timed out waiting for Quick Share {expected_type:?} frame"),
                        ));
                    }
                }
            }
        };

        let Some(frame_res) = next else {
            return Err(CoreError::new(
                ErrorCode::ConnectionReset,
                format!("Quick Share peer closed connection before {expected_type:?}"),
            ));
        };
        let frame = frame_res?;

        if let Some(v1) = frame.v1.as_ref() {
            if v1.r#type == Some(V1FrameType::KeepAlive as i32) {
                maybe_ack_keepalive(write_half, encoder, v1).await?;
                continue;
            }
            if v1.r#type == Some(V1FrameType::Disconnection as i32) {
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledRemote,
                    "Quick Share peer disconnected unexpectedly",
                ));
            }
        }

        check_incoming_frame_for_cancel(&frame)?;

        if let Some(sharing) = crate::quick_share::server::extract_sharing_v1(&frame) {
            if sharing.r#type == Some(expected_type as i32) {
                return Ok(sharing);
            }
        }
    }
}

async fn stream_file_from_disk<W, FProg>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
    cancel_rx: &mut watch::Receiver<bool>,
    item: &PreparedOutgoingItem,
    path: &PathBuf,
    on_progress: &mut FProg,
) -> CoreResult<()>
where
    W: AsyncWrite + Unpin,
    FProg: FnMut(QuickShareProgress) + Send,
{
    let mut file = File::open(path).await.map_err(|e| {
        let code = if e.kind() == ErrorKind::NotFound {
            ErrorCode::StorageItemNotFound
        } else {
            ErrorCode::StorageIoError
        };
        CoreError::new(
            code,
            format!("failed opening Quick Share file '{}': {e}", path.display()),
        )
    })?;

    if item.size_bytes == 0 {
        let frame = build_file_chunk_frame(item, 0, Vec::new(), true);
        send_encrypted_offline(write_half, encoder, &frame).await?;
        on_progress(QuickShareProgress {
            item_id: item.item_id.clone(),
            payload_id: item.payload_id,
            bytes_transferred: 0,
            total_bytes: 0,
        });
        return Ok(());
    }

    let mut buf = vec![0u8; QS_FILE_CHUNK_BYTES];
    let mut offset: u64 = 0;

    while offset < item.size_bytes {
        check_local_or_remote_cancel(write_half, encoder, frame_rx, cancel_rx).await?;

        let remaining = (item.size_bytes - offset) as usize;
        let to_read = remaining.min(buf.len());
        let read_n = file.read(&mut buf[..to_read]).await.map_err(|e| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed reading Quick Share file '{}': {e}", path.display()),
            )
        })?;
        if read_n == 0 {
            return Err(CoreError::new(
                ErrorCode::IntegritySizeMismatch,
                format!(
                    "Quick Share source file '{}' shrank during transfer",
                    path.display()
                ),
            ));
        }

        let next_offset = offset + read_n as u64;
        let is_last = next_offset >= item.size_bytes;
        let frame = build_file_chunk_frame(item, offset, buf[..read_n].to_vec(), is_last);
        if let Err(err) = send_encrypted_offline(write_half, encoder, &frame).await {
            return Err(resolve_write_error_against_peer_cancel(err, frame_rx).await);
        }

        offset = next_offset;
        on_progress(QuickShareProgress {
            item_id: item.item_id.clone(),
            payload_id: item.payload_id,
            bytes_transferred: offset,
            total_bytes: item.size_bytes,
        });
    }

    Ok(())
}

async fn stream_file_bytes<W, FProg>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
    cancel_rx: &mut watch::Receiver<bool>,
    item: &PreparedOutgoingItem,
    data: &[u8],
    on_progress: &mut FProg,
) -> CoreResult<()>
where
    W: AsyncWrite + Unpin,
    FProg: FnMut(QuickShareProgress) + Send,
{
    if data.is_empty() {
        let frame = build_file_chunk_frame(item, 0, Vec::new(), true);
        send_encrypted_offline(write_half, encoder, &frame).await?;
        on_progress(QuickShareProgress {
            item_id: item.item_id.clone(),
            payload_id: item.payload_id,
            bytes_transferred: 0,
            total_bytes: 0,
        });
        return Ok(());
    }

    let mut offset: u64 = 0;
    for chunk in data.chunks(QS_FILE_CHUNK_BYTES) {
        check_local_or_remote_cancel(write_half, encoder, frame_rx, cancel_rx).await?;
        let next_offset = offset + chunk.len() as u64;
        let is_last = next_offset >= data.len() as u64;
        let frame = build_file_chunk_frame(item, offset, chunk.to_vec(), is_last);
        if let Err(err) = send_encrypted_offline(write_half, encoder, &frame).await {
            return Err(resolve_write_error_against_peer_cancel(err, frame_rx).await);
        }
        offset = next_offset;
        on_progress(QuickShareProgress {
            item_id: item.item_id.clone(),
            payload_id: item.payload_id,
            bytes_transferred: offset,
            total_bytes: item.size_bytes,
        });
    }

    Ok(())
}

fn build_file_chunk_frame(
    item: &PreparedOutgoingItem,
    offset: u64,
    body: Vec<u8>,
    is_last: bool,
) -> OfflineFrame {
    offline_v1(V1Frame {
        r#type: Some(V1FrameType::PayloadTransfer as i32),
        connection_request: None,
        connection_response: None,
        payload_transfer: Some(PayloadTransferFrame {
            packet_type: Some(PacketType::Data as i32),
            payload_header: Some(PayloadHeader {
                id: Some(item.payload_id),
                r#type: Some(PayloadType::File as i32),
                total_size: Some(item.size_bytes as i64),
                is_sensitive: None,
                file_name: Some(item.name.clone()),
                parent_folder: None,
            }),
            payload_chunk: Some(PayloadChunk {
                flags: Some(if is_last {
                    PAYLOAD_CHUNK_FLAG_LAST_CHUNK
                } else {
                    0
                }),
                offset: Some(offset as i64),
                body: Some(body),
            }),
            control_message: None,
        }),
        keep_alive: None,
        disconnection: None,
    })
}

async fn check_local_or_remote_cancel<W: AsyncWrite + Unpin>(
    write_half: &mut W,
    encoder: &mut D2DEncoder,
    frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> CoreResult<()> {
    if *cancel_rx.borrow() {
        let _ = send_cancel_frame(write_half, encoder).await;
        return Err(CoreError::new(
            ErrorCode::TransferCancelledLocal,
            "Quick Share transfer cancelled by local user",
        ));
    }

    while let Ok(frame_res) = frame_rx.try_recv() {
        let frame = frame_res?;
        if let Some(v1) = frame.v1.as_ref() {
            if v1.r#type == Some(V1FrameType::KeepAlive as i32) {
                let _ = maybe_ack_keepalive(write_half, encoder, v1).await;
                continue;
            }
            if v1.r#type == Some(V1FrameType::Disconnection as i32) {
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledRemote,
                    "Quick Share receiver disconnected mid-transfer",
                ));
            }
        }
        check_incoming_frame_for_cancel(&frame)?;
    }
    Ok(())
}

fn check_incoming_frame_for_cancel(frame: &OfflineFrame) -> CoreResult<()> {
    if let Some(v1) = frame.v1.as_ref() {
        if let Some(pt) = v1.payload_transfer.as_ref() {
            if pt.packet_type == Some(PacketType::Control as i32) {
                if let Some(ctrl) = pt.control_message.as_ref() {
                    if ctrl.event == Some(PayloadControlEvent::PayloadCanceled as i32) {
                        return Err(CoreError::new(
                            ErrorCode::TransferCancelledRemote,
                            "Quick Share receiver cancelled transfer",
                        ));
                    }
                }
            }
        }
    }
    if let Some(sharing) = crate::quick_share::server::extract_sharing_v1(frame) {
        if sharing.r#type == Some(SharingV1FrameType::Cancel as i32) {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledRemote,
                "Quick Share receiver sent CancelFrame",
            ));
        }
    }
    Ok(())
}

/// When a streaming write encounters `ConnectionReset`, checks whether the
/// receiver had already sent a `CancelFrame` before closing the TCP socket.
async fn resolve_write_error_against_peer_cancel(
    err: CoreError,
    frame_rx: &mut mpsc::UnboundedReceiver<CoreResult<OfflineFrame>>,
) -> CoreError {
    if err.code != ErrorCode::ConnectionReset {
        return err;
    }

    let deadline = tokio::time::Instant::now() + Duration::from_millis(150);
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return err;
        }
        match tokio::time::timeout(deadline - now, frame_rx.recv()).await {
            Ok(Some(Ok(frame))) => {
                if let Err(cancel_err) = check_incoming_frame_for_cancel(&frame) {
                    return cancel_err;
                }
            }
            _ => return err,
        }
    }
}
