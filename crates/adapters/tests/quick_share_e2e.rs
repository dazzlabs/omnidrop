use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dazzdrop_adapters::quick_share::{
    decode_endpoint_info, decode_endpoint_name, decode_txt_endpoint_info, encode_endpoint_info,
    encode_endpoint_name, encode_proto, encode_txt_endpoint_info, generate_endpoint_id,
    read_length_prefixed, ukey2_handshake_initiator, ukey2_handshake_responder,
    write_length_prefixed, CipherCommitment, QuickShareAcceptDecision, QuickShareClient,
    QuickShareIncomingOffer, QuickShareLocalInfo, QuickShareOutgoingItem, QuickShareOutgoingSource,
    QuickSharePayloadSink, QuickSharePeer, QuickShareServer, QuickShareServerHandler,
    Ukey2ClientFinished, Ukey2ClientInit, Ukey2HandshakeCipher, Ukey2Message, Ukey2MessageType,
    QUICK_SHARE_MDNS_SERVICE, QUICK_SHARE_SERVICE_ID, UKEY2_NEXT_PROTOCOL_AES_256_CBC_HMAC_SHA256,
    UKEY2_VERSION,
};
use dazzdrop_adapters::CorrelationSignal;
use dazzdrop_core::{
    ChannelKind, CoreError, CoreResult, DeviceKind, ErrorCode, ItemKind, ProtocolKind, TrustLevel,
};
use sha2::{Digest, Sha512};
use tempfile::TempDir;
use tokio::sync::{oneshot, watch};

// =============================================================================
// 1. UKEY2 P-256 Handshake & D2DChannel Security Tests
// =============================================================================

#[tokio::test]
async fn ukey2_handshake_and_d2d_roundtrip_tamper_and_replay_rejection() {
    let (mut client_stream, mut server_stream) = tokio::io::duplex(64 * 1024);

    let (client_res, server_res) = tokio::join!(
        ukey2_handshake_initiator(&mut client_stream),
        ukey2_handshake_responder(&mut server_stream),
    );
    let mut client_ch = client_res.expect("client UKEY2 handshake should succeed");
    let mut server_ch = server_res.expect("server UKEY2 handshake should succeed");

    // Both peers MUST derive the exact same 4-digit PIN and 32-byte auth_string.
    assert_eq!(client_ch.pin_code().len(), 4);
    assert!(client_ch.pin_code().chars().all(|c| c.is_ascii_digit()));
    assert_eq!(client_ch.pin_code(), server_ch.pin_code());
    assert_eq!(client_ch.auth_string(), server_ch.auth_string());

    // Debug output MUST redact keys.
    let debug_str = format!("{client_ch:?}");
    assert!(debug_str.contains("[redacted]"));

    // Bidirectional encrypt/decrypt round-trip with strictly monotonic sequences.
    let c2s_frame_1 = client_ch.encrypt(b"hello from initiator 1").unwrap();
    let c2s_frame_2 = client_ch.encrypt(b"hello from initiator 2").unwrap();
    let c2s_frame_3 = client_ch.encrypt(b"hello from initiator 3").unwrap();
    assert_eq!(client_ch.encode_seq(), 3);

    // Out-of-order frame (#2 before #1) MUST be rejected with AuthHandshakeFailed
    // without advancing decode_seq.
    let ooo_err = server_ch.decrypt(&c2s_frame_2).unwrap_err();
    assert_eq!(ooo_err.code, ErrorCode::AuthHandshakeFailed);
    assert_eq!(server_ch.decode_seq(), 0);

    // Valid in-order frame #1 succeeds.
    assert_eq!(
        server_ch.decrypt(&c2s_frame_1).unwrap(),
        b"hello from initiator 1"
    );
    assert_eq!(server_ch.decode_seq(), 1);

    // Replay of frame #1 MUST be rejected with AuthHandshakeFailed.
    let replay_err = server_ch.decrypt(&c2s_frame_1).unwrap_err();
    assert_eq!(replay_err.code, ErrorCode::AuthHandshakeFailed);
    assert_eq!(server_ch.decode_seq(), 1);

    // HMAC tamper on frame #2 MUST be rejected with AuthHandshakeFailed.
    let mut tampered = c2s_frame_2.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0xFF;
    let tamper_err = server_ch.decrypt(&tampered).unwrap_err();
    assert_eq!(tamper_err.code, ErrorCode::AuthHandshakeFailed);
    assert_eq!(server_ch.decode_seq(), 1);

    // Untampered frame #2 and #3 succeed after failed tamper/replay attempts.
    assert_eq!(
        server_ch.decrypt(&c2s_frame_2).unwrap(),
        b"hello from initiator 2"
    );
    assert_eq!(
        server_ch.decrypt(&c2s_frame_3).unwrap(),
        b"hello from initiator 3"
    );
    assert_eq!(server_ch.decode_seq(), 3);

    // Reverse direction (responder -> initiator) uses independent directional keys.
    let s2c_frame_1 = server_ch.encrypt(b"reply from responder").unwrap();
    assert_eq!(
        client_ch.decrypt(&s2c_frame_1).unwrap(),
        b"reply from responder"
    );
    assert_eq!(client_ch.decode_seq(), 1);
}

#[tokio::test]
async fn ukey2_responder_rejects_mismatched_sha512_commitment() {
    let (mut client_stream, mut server_stream) = tokio::io::duplex(16 * 1024);

    let server_task =
        tokio::spawn(async move { ukey2_handshake_responder(&mut server_stream).await });

    // Send a ClientInit committing to one ClientFinished, then transmit a DIFFERENT ClientFinished.
    let bad_commitment = Sha512::digest(b"different-client-finished").to_vec();
    let client_init = Ukey2Message {
        message_type: Some(Ukey2MessageType::ClientInit as i32),
        message_data: Some(encode_proto(&Ukey2ClientInit {
            version: Some(UKEY2_VERSION),
            random: Some(vec![0x11; 32]),
            cipher_commitments: vec![CipherCommitment {
                handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512 as i32),
                commitment: Some(bad_commitment),
            }],
            next_protocol: Some(UKEY2_NEXT_PROTOCOL_AES_256_CBC_HMAC_SHA256.to_string()),
        })),
    };
    write_length_prefixed(&mut client_stream, &encode_proto(&client_init))
        .await
        .unwrap();

    // Read ServerInit
    let _server_init = read_length_prefixed(&mut client_stream).await.unwrap();

    // Send non-matching ClientFinished
    let fake_finished = Ukey2Message {
        message_type: Some(Ukey2MessageType::ClientFinish as i32),
        message_data: Some(encode_proto(&Ukey2ClientFinished {
            public_key: Some(vec![1, 2, 3, 4]),
        })),
    };
    write_length_prefixed(&mut client_stream, &encode_proto(&fake_finished))
        .await
        .unwrap();

    let err = server_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, ErrorCode::AuthHandshakeFailed);
}

// =============================================================================
// 2. Quick Share mDNS Endpoint Name & TXT `n` Record Tests
// =============================================================================

#[test]
fn quick_share_mdns_endpoint_name_and_txt_n_roundtrip() {
    assert_eq!(QUICK_SHARE_MDNS_SERVICE, "_FC9F5ED42C8A._tcp.local.");
    assert_eq!(QUICK_SHARE_SERVICE_ID, "NearbySharing");

    let endpoint_id = generate_endpoint_id();
    assert_eq!(endpoint_id.len(), 4);
    assert!(endpoint_id.is_ascii());

    let encoded_name = encode_endpoint_name(&endpoint_id).unwrap();
    let decoded_id = decode_endpoint_name(&encoded_name).unwrap();
    assert_eq!(decoded_id, endpoint_id);

    // Invalid endpoint ID length is rejected.
    assert_eq!(
        encode_endpoint_name("TOO_LONG").unwrap_err().code,
        ErrorCode::InvalidArgument
    );

    // Desktop + Unicode display name round-trip (raw bytes and TXT 'n' base64).
    let desktop_name = "Alice's MacBook Pro 🍎";
    let raw_desktop = encode_endpoint_info(desktop_name, DeviceKind::Desktop);
    let (dec_name, dec_kind) = decode_endpoint_info(&raw_desktop).unwrap();
    assert_eq!(dec_name, desktop_name);
    assert_eq!(dec_kind, DeviceKind::Desktop);

    // Mobile + CJK display name round-trip via TXT 'n'.
    let mobile_name = "小明的 Pixel 9 Pro 🚀";
    let txt_n = encode_txt_endpoint_info(mobile_name, DeviceKind::Mobile);
    let (dec_mobile_name, dec_mobile_kind) = decode_txt_endpoint_info(&txt_n).unwrap();
    assert_eq!(dec_mobile_name, mobile_name);
    assert_eq!(dec_mobile_kind, DeviceKind::Mobile);

    // Canonical DeviceEndpoint / DiscoveredEndpoint conversion enforces zero DazzDrop trust state.
    let peer = QuickSharePeer {
        endpoint_id: "QS99".to_string(),
        display_name: mobile_name.to_string(),
        device_kind: DeviceKind::Mobile,
        ip: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)),
        port: 41234,
        last_seen_at: 1_700_000_000_000,
    };
    let dev_ep = peer.to_device_endpoint();
    assert_eq!(dev_ep.protocol, ProtocolKind::QuickShare);
    assert_eq!(dev_ep.protocol_peer_id, "QS99");
    assert_eq!(dev_ep.available_channels, vec![ChannelKind::LanDirect]);
    assert_eq!(dev_ep.address_hint.as_deref(), Some("192.168.1.77:41234"));

    let discovered = peer.to_discovered_endpoint();
    assert_eq!(
        discovered.correlation,
        Some(CorrelationSignal::LocalUnicastIp("192.168.1.77".into()))
    );
    assert_eq!(discovered.trust_level, TrustLevel::Untrusted);
    assert_eq!(discovered.public_key, None);
    assert_eq!(discovered.key_fingerprint, None);
    assert!(!discovered.key_mismatch);
}

// =============================================================================
// 3. Full Quick Share TCP Server + Client E2E Tests
// =============================================================================

#[derive(Default)]
struct RecordedReceiveState {
    offers: Mutex<Vec<QuickShareIncomingOffer>>,
    file_chunks: Mutex<HashMap<i64, Vec<u8>>>,
    completed_files: Mutex<Vec<i64>>,
    texts: Mutex<HashMap<i64, String>>,
    cancelled: AtomicBool,
    finished: Mutex<Vec<(String, CoreResult<()>)>>,
    finished_notify: Mutex<Option<oneshot::Sender<CoreResult<()>>>>,
}

struct RecordingSink {
    state: Arc<RecordedReceiveState>,
    cancel_after_chunks: Option<usize>,
    chunks_seen: AtomicUsize,
    local_cancel_tx: Option<watch::Sender<bool>>,
    local_cancel_rx: Option<watch::Receiver<bool>>,
}

#[async_trait]
impl QuickSharePayloadSink for RecordingSink {
    async fn on_file_chunk(&self, payload_id: i64, offset: u64, chunk: &[u8]) -> CoreResult<()> {
        {
            let mut map = self.state.file_chunks.lock().unwrap();
            let entry = map.entry(payload_id).or_default();
            assert_eq!(
                entry.len() as u64,
                offset,
                "chunks must arrive sequentially"
            );
            entry.extend_from_slice(chunk);
        }
        let count = self.chunks_seen.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(limit) = self.cancel_after_chunks {
            if count >= limit {
                if let Some(tx) = &self.local_cancel_tx {
                    let _ = tx.send(true);
                }
            }
        }
        Ok(())
    }

    async fn on_file_complete(&self, payload_id: i64) -> CoreResult<()> {
        self.state.completed_files.lock().unwrap().push(payload_id);
        Ok(())
    }

    async fn on_text_payload(&self, payload_id: i64, text: String) -> CoreResult<()> {
        self.state.texts.lock().unwrap().insert(payload_id, text);
        Ok(())
    }

    async fn on_cancel(&self) {
        self.state.cancelled.store(true, Ordering::SeqCst);
    }

    fn cancel_receiver(&self) -> Option<watch::Receiver<bool>> {
        self.local_cancel_rx.clone()
    }
}

enum TestServerMode {
    AcceptAll,
    RejectWith(ErrorCode),
    CancelAfterChunks(usize),
}

struct TestQuickShareHandler {
    local_info: QuickShareLocalInfo,
    mode: TestServerMode,
    state: Arc<RecordedReceiveState>,
}

#[async_trait]
impl QuickShareServerHandler for TestQuickShareHandler {
    async fn local_info(&self) -> QuickShareLocalInfo {
        self.local_info.clone()
    }

    async fn on_incoming_offer(&self, offer: QuickShareIncomingOffer) -> QuickShareAcceptDecision {
        self.state.offers.lock().unwrap().push(offer);
        match self.mode {
            TestServerMode::AcceptAll => QuickShareAcceptDecision::Accept {
                sink: Box::new(RecordingSink {
                    state: Arc::clone(&self.state),
                    cancel_after_chunks: None,
                    chunks_seen: AtomicUsize::new(0),
                    local_cancel_tx: None,
                    local_cancel_rx: None,
                }),
            },
            TestServerMode::RejectWith(code) => QuickShareAcceptDecision::Reject(code),
            TestServerMode::CancelAfterChunks(limit) => {
                let (tx, rx) = watch::channel(false);
                QuickShareAcceptDecision::Accept {
                    sink: Box::new(RecordingSink {
                        state: Arc::clone(&self.state),
                        cancel_after_chunks: Some(limit),
                        chunks_seen: AtomicUsize::new(0),
                        local_cancel_tx: Some(tx),
                        local_cancel_rx: Some(rx),
                    }),
                }
            }
        }
    }

    async fn on_transfer_finished(&self, session_id: &str, result: CoreResult<()>) {
        self.state
            .finished
            .lock()
            .unwrap()
            .push((session_id.to_string(), result.clone()));
        if let Some(tx) = self.state.finished_notify.lock().unwrap().take() {
            let _ = tx.send(result);
        }
    }
}

fn sender_local_info() -> QuickShareLocalInfo {
    QuickShareLocalInfo {
        endpoint_id: "SND1".to_string(),
        display_name: "Sender MacBook".to_string(),
        device_kind: DeviceKind::Desktop,
    }
}

fn receiver_local_info() -> QuickShareLocalInfo {
    QuickShareLocalInfo {
        endpoint_id: "RCV2".to_string(),
        display_name: "Receiver Pixel 📱".to_string(),
        device_kind: DeviceKind::Mobile,
    }
}

#[tokio::test]
async fn e2e_probe_endpoint_returns_peer_metadata_without_creating_offer() {
    let state = Arc::new(RecordedReceiveState::default());
    let handler = Arc::new(TestQuickShareHandler {
        local_info: receiver_local_info(),
        mode: TestServerMode::AcceptAll,
        state: Arc::clone(&state),
    });

    let server = QuickShareServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), handler)
        .await
        .unwrap();

    let client = QuickShareClient::new();
    let peer = client
        .probe_endpoint(
            server.local_addr(),
            sender_local_info(),
            Duration::from_secs(5),
        )
        .await
        .unwrap();

    assert_eq!(peer.endpoint_id, "RCV2");
    assert_eq!(peer.display_name, "Receiver Pixel 📱");
    assert_eq!(peer.device_kind, DeviceKind::Mobile);
    assert_eq!(peer.ip, IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_eq!(peer.port, server.local_addr().port());

    // Probing must NEVER trigger an incoming transfer offer!
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(state.offers.lock().unwrap().is_empty());

    server.shutdown();
}

#[tokio::test]
async fn e2e_multi_file_text_and_url_transfer_verifies_pin_and_bytes() {
    let temp_dir = TempDir::new().unwrap();
    let big_file_path = temp_dir.path().join("payload.bin");
    let big_file_bytes: Vec<u8> = (0..(220 * 1024)).map(|i| (i % 251) as u8).collect();
    std::fs::write(&big_file_path, &big_file_bytes).unwrap();

    let empty_file_path = temp_dir.path().join("empty.txt");
    std::fs::write(&empty_file_path, b"").unwrap();

    let (finished_tx, finished_rx) = oneshot::channel();
    let state = Arc::new(RecordedReceiveState::default());
    *state.finished_notify.lock().unwrap() = Some(finished_tx);

    let handler = Arc::new(TestQuickShareHandler {
        local_info: receiver_local_info(),
        mode: TestServerMode::AcceptAll,
        state: Arc::clone(&state),
    });
    let server = QuickShareServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), handler)
        .await
        .unwrap();

    let utf8_text = "你好 Quick Share 🎉\nMulti-line UTF-8 note!";
    let link_url = "https://dazzdrop.dazzlabs.io/drop/abc123?mode=lan";

    let items = vec![
        QuickShareOutgoingItem::file_from_path(
            "item-big",
            "payload.bin",
            "application/octet-stream",
            big_file_bytes.len() as u64,
            big_file_path,
        ),
        QuickShareOutgoingItem::file_from_path(
            "item-empty",
            "empty.txt",
            "text/plain",
            0,
            empty_file_path,
        ),
        QuickShareOutgoingItem::text("item-text", "Clipboard Note", utf8_text),
        QuickShareOutgoingItem::link("item-url", "DazzDrop Link", link_url),
    ];

    let client = QuickShareClient::new();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let sender_pin = Arc::new(Mutex::new(None::<String>));
    let sender_pin_clone = Arc::clone(&sender_pin);
    let progress_events = Arc::new(Mutex::new(Vec::new()));
    let progress_clone = Arc::clone(&progress_events);

    client
        .send_transfer(
            server.local_addr(),
            sender_local_info(),
            items,
            cancel_rx,
            move |pin| {
                *sender_pin_clone.lock().unwrap() = Some(pin);
            },
            move |prog| {
                progress_clone.lock().unwrap().push(prog);
            },
        )
        .await
        .expect("multi-item Quick Share transfer should succeed");

    let server_finish = tokio::time::timeout(Duration::from_secs(5), finished_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(server_finish.is_ok());

    // Verify identical 4-digit PIN on sender and receiver.
    let offers = state.offers.lock().unwrap();
    assert_eq!(offers.len(), 1);
    let offer = &offers[0];
    assert_eq!(offer.peer_endpoint_id, "SND1");
    assert_eq!(offer.peer_display_name, "Sender MacBook");
    assert_eq!(offer.peer_device_kind, DeviceKind::Desktop);
    let client_pin = sender_pin
        .lock()
        .unwrap()
        .clone()
        .expect("on_pin must fire");
    assert_eq!(client_pin.len(), 4);
    assert!(client_pin.chars().all(|c| c.is_ascii_digit()));
    assert_eq!(offer.verification_code, client_pin);

    // Verify manifest item kinds & byte-for-byte streamed contents.
    assert_eq!(offer.items.len(), 4);
    let big_offer = offer
        .items
        .iter()
        .find(|i| i.name == "payload.bin")
        .unwrap();
    let empty_offer = offer.items.iter().find(|i| i.name == "empty.txt").unwrap();
    let text_offer = offer
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Text)
        .unwrap();
    let link_offer = offer
        .items
        .iter()
        .find(|i| i.kind == ItemKind::Link)
        .unwrap();

    assert_eq!(big_offer.kind, ItemKind::File);
    assert_eq!(big_offer.size_bytes, big_file_bytes.len() as u64);
    assert_eq!(empty_offer.kind, ItemKind::File);
    assert_eq!(empty_offer.size_bytes, 0);

    let file_chunks = state.file_chunks.lock().unwrap();
    assert_eq!(
        file_chunks.get(&big_offer.payload_id).unwrap(),
        &big_file_bytes
    );
    assert!(file_chunks.get(&empty_offer.payload_id).is_none()); // 0 bytes chunked

    let completed = state.completed_files.lock().unwrap();
    assert!(completed.contains(&big_offer.payload_id));
    assert!(completed.contains(&empty_offer.payload_id));

    let texts = state.texts.lock().unwrap();
    assert_eq!(texts.get(&text_offer.payload_id).unwrap(), utf8_text);
    assert_eq!(texts.get(&link_offer.payload_id).unwrap(), link_url);

    // Verify progress ticks occurred (multi-chunk for big_file + 1 each for empty/text/url).
    let progs = progress_events.lock().unwrap();
    let big_progs: Vec<_> = progs.iter().filter(|p| p.item_id == "item-big").collect();
    assert!(
        big_progs.len() >= 4,
        "220 KiB file should stream in >=4 chunks"
    );
    assert_eq!(
        big_progs.last().unwrap().bytes_transferred,
        big_file_bytes.len() as u64
    );

    server.shutdown();
}

#[tokio::test]
async fn e2e_receiver_reject_and_not_enough_space_error_mapping() {
    for (reject_code, expected_client_code) in [
        (
            ErrorCode::TransferRejectedByUser,
            ErrorCode::TransferRejectedByUser,
        ),
        (
            ErrorCode::StorageInsufficientSpace,
            ErrorCode::StorageInsufficientSpace,
        ),
        (
            ErrorCode::TimeoutOfferExpired,
            ErrorCode::TimeoutOfferExpired,
        ),
    ] {
        let state = Arc::new(RecordedReceiveState::default());
        let handler = Arc::new(TestQuickShareHandler {
            local_info: receiver_local_info(),
            mode: TestServerMode::RejectWith(reject_code),
            state: Arc::clone(&state),
        });
        let server = QuickShareServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), handler)
            .await
            .unwrap();

        let client = QuickShareClient::new();
        let (_tx, cancel_rx) = watch::channel(false);
        let err = client
            .send_transfer(
                server.local_addr(),
                sender_local_info(),
                vec![QuickShareOutgoingItem::text("t1", "Note", "hello")],
                cancel_rx,
                |_| {},
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, expected_client_code);
        server.shutdown();
    }
}

#[tokio::test]
async fn e2e_mid_stream_cancellation_from_sender() {
    let (finished_tx, finished_rx) = oneshot::channel();
    let state = Arc::new(RecordedReceiveState::default());
    *state.finished_notify.lock().unwrap() = Some(finished_tx);

    let handler = Arc::new(TestQuickShareHandler {
        local_info: receiver_local_info(),
        mode: TestServerMode::AcceptAll,
        state: Arc::clone(&state),
    });
    let server = QuickShareServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), handler)
        .await
        .unwrap();

    // 512 KiB in-memory file (8 chunks of 64 KiB); cancel right after chunk 1.
    let big_data = vec![0xABu8; 512 * 1024];
    let item = QuickShareOutgoingItem {
        item_id: "cancel-me".to_string(),
        kind: ItemKind::File,
        name: "large.bin".to_string(),
        mime_type: "application/octet-stream".to_string(),
        size_bytes: big_data.len() as u64,
        source: QuickShareOutgoingSource::Bytes(big_data),
    };

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let client = QuickShareClient::new();
    let err = client
        .send_transfer(
            server.local_addr(),
            sender_local_info(),
            vec![item],
            cancel_rx,
            |_| {},
            move |prog| {
                if prog.bytes_transferred > 0 {
                    let _ = cancel_tx.send(true);
                }
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::TransferCancelledLocal);

    let server_res = tokio::time::timeout(Duration::from_secs(5), finished_rx)
        .await
        .unwrap()
        .unwrap();
    let server_err = server_res.unwrap_err();
    assert_eq!(server_err.code, ErrorCode::TransferCancelledRemote);
    assert!(state.cancelled.load(Ordering::SeqCst));
    assert!(state.completed_files.lock().unwrap().is_empty());

    server.shutdown();
}

#[tokio::test]
async fn e2e_mid_stream_cancellation_from_receiver() {
    let (finished_tx, finished_rx) = oneshot::channel();
    let state = Arc::new(RecordedReceiveState::default());
    *state.finished_notify.lock().unwrap() = Some(finished_tx);

    let handler = Arc::new(TestQuickShareHandler {
        local_info: receiver_local_info(),
        mode: TestServerMode::CancelAfterChunks(1),
        state: Arc::clone(&state),
    });
    let server = QuickShareServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), handler)
        .await
        .unwrap();

    // 2 MiB file so receiver's CancelFrame reaches sender well before EOF.
    let big_data = vec![0xCDu8; 2 * 1024 * 1024];
    let item = QuickShareOutgoingItem {
        item_id: "recv-cancel".to_string(),
        kind: ItemKind::File,
        name: "huge.bin".to_string(),
        mime_type: "application/octet-stream".to_string(),
        size_bytes: big_data.len() as u64,
        source: QuickShareOutgoingSource::Bytes(big_data),
    };

    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let client = QuickShareClient::new();
    let client_err = client
        .send_transfer(
            server.local_addr(),
            sender_local_info(),
            vec![item],
            cancel_rx,
            |_| {},
            |_| {},
        )
        .await
        .unwrap_err();
    assert_eq!(client_err.code, ErrorCode::TransferCancelledRemote);

    let server_res = tokio::time::timeout(Duration::from_secs(5), finished_rx)
        .await
        .unwrap()
        .unwrap();
    let server_err: CoreError = server_res.unwrap_err();
    assert_eq!(server_err.code, ErrorCode::TransferCancelledLocal);
    assert!(state.cancelled.load(Ordering::SeqCst));

    server.shutdown();
}

#[tokio::test]
async fn client_rejects_directory_items_pre_connect() {
    let client = QuickShareClient::new();
    let (_tx, cancel_rx) = watch::channel(false);
    let err = client
        .send_transfer(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 1)),
            sender_local_info(),
            vec![QuickShareOutgoingItem {
                item_id: "dir-1".to_string(),
                kind: ItemKind::Directory,
                name: "photos".to_string(),
                mime_type: "inode/directory".to_string(),
                size_bytes: 0,
                source: QuickShareOutgoingSource::Bytes(Vec::new()),
            }],
            cancel_rx,
            |_| {},
            |_| {},
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::AdapterCapabilityUnsupported);
}

#[tokio::test]
async fn quick_share_mdns_advertises_clean_ipv4_and_refresh_browse_rediscovers_peer() {
    use dazzdrop_adapters::quick_share::{QuickShareDiscoveryEvent, QuickShareMdnsDiscovery};

    let Ok((advertiser, _adv_rx)) = QuickShareMdnsDiscovery::start(
        "QSA1".to_string(),
        "QuickShare Refresh Mac".to_string(),
        DeviceKind::Desktop,
        49162,
        true,
    ) else {
        return;
    };
    let Ok((browser, mut browse_rx)) = QuickShareMdnsDiscovery::start(
        "QSB2".to_string(),
        "QuickShare Browser Mac".to_string(),
        DeviceKind::Desktop,
        0,
        false,
    ) else {
        advertiser.shutdown();
        return;
    };

    let first = tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(ev) = browse_rx.recv().await {
            if let QuickShareDiscoveryEvent::PeerDiscovered(peer) = ev {
                if peer.endpoint_id == "QSA1" {
                    return Some(peer);
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten();

    if let Some(peer) = first {
        assert!(!dazzdrop_transport::is_loopback_link_local_v6(peer.ip));
        let expected_addrs = dazzdrop_transport::detect_mdns_advertise_addrs();
        if expected_addrs.iter().any(|ip| ip.is_ipv4()) {
            assert!(peer.ip.is_ipv4(), "expected IPv4, got {}", peer.ip);
        }

        while browse_rx.try_recv().is_ok() {}
        browser
            .refresh_browse()
            .expect("Quick Share refresh_browse should succeed");

        let refreshed = tokio::time::timeout(Duration::from_secs(4), async {
            while let Some(ev) = browse_rx.recv().await {
                if let QuickShareDiscoveryEvent::PeerDiscovered(peer) = ev {
                    if peer.endpoint_id == "QSA1" {
                        return Some(peer);
                    }
                }
            }
            None
        })
        .await
        .ok()
        .flatten();

        let refreshed_peer =
            refreshed.expect("Quick Share refresh_browse must re-discover live peer");
        assert_eq!(refreshed_peer.port, 49162);
        assert!(!dazzdrop_transport::is_loopback_link_local_v6(
            refreshed_peer.ip
        ));
    }

    browser.shutdown();
    advertiser.shutdown();
}
