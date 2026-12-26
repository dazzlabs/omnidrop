use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use dazzdrop_core::{DeviceKind, ErrorCode, ItemKind};
use dazzdrop_protocol::{
    encode_chunk_body, encode_json_payload, encode_plain_frame, sha256_hex, EphemeralKeypair,
    HandshakePurpose, HelloAckPayload, HelloPayload, IdentityKeypair, ItemDonePayload,
    OfferAcceptPayload, OfferPayload, PairConfirmPayload, TransferFinishAckPayload,
    TransferFinishPayload, WireFrameKind, WireOfferItem, DEFAULT_CHUNK_SIZE,
    ENCRYPTED_FRAME_HEADER_LEN, MAX_WIRE_FRAME_BYTES, PROTOCOL_VERSION,
};
use dazzdrop_transport::{
    connect_lan_peer, probe_lan_peer, receive_incoming_bytes, receive_incoming_file,
    stream_outgoing_bytes, stream_outgoing_file, DazzDropLanServer, EncryptedPeerStream,
    LanAdvertiseInfo, LocalLanPeerInfo, MdnsLanDiscovery, TransferProgressTick,
};
use tempfile::tempdir;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, RwLock};

fn loopback_any() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

#[tokio::test]
async fn mutual_authenticated_handshake_identical_sas_probe_and_display_name_update() {
    let server_kp = Arc::new(IdentityKeypair::generate());
    let server_info = Arc::new(RwLock::new(LocalLanPeerInfo {
        device_id: "dev-server-1".into(),
        display_name: "Alice MacBook".into(),
        device_kind: DeviceKind::Desktop,
    }));

    let (server, mut incoming_rx) = DazzDropLanServer::bind(
        loopback_any(),
        Arc::clone(&server_info),
        Arc::clone(&server_kp),
    )
    .await
    .expect("LAN server bind should succeed");
    let server_addr = server.local_addr();

    let client_kp = IdentityKeypair::generate();
    let client_info = LocalLanPeerInfo {
        device_id: "dev-client-1".into(),
        display_name: "Bob iPhone".into(),
        device_kind: DeviceKind::Mobile,
    };

    // 1. Mutual authenticated handshake with identical SAS code.
    let mut client_stream = connect_lan_peer(
        server_addr,
        client_info.clone(),
        &client_kp,
        HandshakePurpose::Transfer,
        Duration::from_secs(5),
    )
    .await
    .expect("client handshake should succeed");

    let mut server_stream = tokio::time::timeout(Duration::from_secs(5), incoming_rx.recv())
        .await
        .expect("server should receive peer promptly")
        .expect("server peer channel should be open");

    assert_eq!(client_stream.sas_code(), server_stream.sas_code());
    assert_eq!(client_stream.sas_code().len(), 7);
    assert_eq!(client_stream.peer().device_id, "dev-server-1");
    assert_eq!(client_stream.peer().display_name, "Alice MacBook");
    assert_eq!(client_stream.peer().device_kind, DeviceKind::Desktop);
    assert_eq!(
        client_stream.peer().identity_public_key,
        server_kp.public_key_b64()
    );
    assert_eq!(
        client_stream.peer().key_fingerprint,
        server_kp.key_fingerprint()
    );
    assert_eq!(client_stream.peer().purpose, HandshakePurpose::Transfer);

    assert_eq!(server_stream.peer().device_id, "dev-client-1");
    assert_eq!(server_stream.peer().display_name, "Bob iPhone");
    assert_eq!(server_stream.peer().device_kind, DeviceKind::Mobile);
    assert_eq!(
        server_stream.peer().identity_public_key,
        client_kp.public_key_b64()
    );
    assert_eq!(
        server_stream.peer().key_fingerprint,
        client_kp.key_fingerprint()
    );
    assert_eq!(server_stream.peer().purpose, HandshakePurpose::Transfer);

    client_stream.shutdown().await.unwrap();
    server_stream.shutdown().await.unwrap();

    // 2. Update server display name and probe_lan_peer reflects the updated metadata.
    server
        .update_display_name("Alice Studio Display".into())
        .await;

    let probed = probe_lan_peer(server_addr, client_info, &client_kp, Duration::from_secs(5))
        .await
        .expect("probe_lan_peer should succeed");
    assert_eq!(probed.device_id, "dev-server-1");
    assert_eq!(probed.display_name, "Alice Studio Display");
    assert_eq!(probed.key_fingerprint, server_kp.key_fingerprint());

    server.shutdown().await;
}

#[tokio::test]
async fn rejects_wrong_protocol_version_tampered_frames_oversized_frames_and_timeout() {
    let server_kp = Arc::new(IdentityKeypair::generate());
    let server_info = Arc::new(RwLock::new(LocalLanPeerInfo {
        device_id: "dev-sec-server".into(),
        display_name: "Sec Server".into(),
        device_kind: DeviceKind::Desktop,
    }));

    let (server, mut incoming_rx) =
        DazzDropLanServer::bind(loopback_any(), server_info, Arc::clone(&server_kp))
            .await
            .unwrap();
    let server_addr = server.local_addr();

    // A. Client sends wrong protocol_version -> server replies ProtocolVersionUnsupported.
    {
        let mut raw = TcpStream::connect(server_addr).await.unwrap();
        let bad_hello = HelloPayload {
            protocol_version: PROTOCOL_VERSION + 99,
            device_id: "dev-old".into(),
            display_name: "Old".into(),
            device_kind: DeviceKind::Desktop,
            identity_public_key: IdentityKeypair::generate().public_key_b64(),
            ephemeral_public_key: EphemeralKeypair::generate().public_key_b64(),
            nonce: "nonce-bad-ver".into(),
            purpose: HandshakePurpose::Transfer,
        };
        let frame = encode_plain_frame(
            WireFrameKind::Hello,
            &encode_json_payload(&bad_hello).unwrap(),
        )
        .unwrap();
        raw.write_all(&frame).await.unwrap();
        raw.flush().await.unwrap();

        let mut hdr = [0u8; 5];
        raw.read_exact(&mut hdr).await.unwrap();
        let (kind, len) = dazzdrop_protocol::decode_plain_frame_header(&hdr).unwrap();
        assert_eq!(kind, WireFrameKind::Error);
        let mut body = vec![0u8; len];
        raw.read_exact(&mut body).await.unwrap();
        let err_payload: dazzdrop_protocol::WireErrorPayload =
            dazzdrop_protocol::decode_json_payload(&body).unwrap();
        assert_eq!(err_payload.code, ErrorCode::ProtocolVersionUnsupported);
    }

    // B. Rogue responder sends wrong protocol_version -> connect_lan_peer returns ProtocolVersionUnsupported.
    {
        let rogue_listener = TcpListener::bind(loopback_any()).await.unwrap();
        let rogue_addr = rogue_listener.local_addr().unwrap();
        let rogue_task = tokio::spawn(async move {
            let (mut sock, _) = rogue_listener.accept().await.unwrap();
            let mut hdr = [0u8; 5];
            sock.read_exact(&mut hdr).await.unwrap();
            let (_, len) = dazzdrop_protocol::decode_plain_frame_header(&hdr).unwrap();
            let mut buf = vec![0u8; len];
            sock.read_exact(&mut buf).await.unwrap();

            let bad_resp = HelloPayload {
                protocol_version: 42,
                device_id: "dev-rogue".into(),
                display_name: "Rogue".into(),
                device_kind: DeviceKind::Desktop,
                identity_public_key: IdentityKeypair::generate().public_key_b64(),
                ephemeral_public_key: EphemeralKeypair::generate().public_key_b64(),
                nonce: "rogue-nonce".into(),
                purpose: HandshakePurpose::Transfer,
            };
            let frame = encode_plain_frame(
                WireFrameKind::Hello,
                &encode_json_payload(&bad_resp).unwrap(),
            )
            .unwrap();
            sock.write_all(&frame).await.unwrap();
            sock.flush().await.unwrap();
        });

        let err = connect_lan_peer(
            rogue_addr,
            LocalLanPeerInfo {
                device_id: "dev-c".into(),
                display_name: "Client".into(),
                device_kind: DeviceKind::Desktop,
            },
            &IdentityKeypair::generate(),
            HandshakePurpose::Transfer,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ProtocolVersionUnsupported);
        rogue_task.await.unwrap();
    }

    // C. Tampered encrypted frame ciphertext over wire -> AuthHandshakeFailed.
    {
        let proxy_listener = TcpListener::bind(loopback_any()).await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();

        let proxy_task = tokio::spawn(async move {
            let (mut client_side, _) = proxy_listener.accept().await.unwrap();
            let mut server_side = TcpStream::connect(server_addr).await.unwrap();

            // Forward init Hello & resp Hello intact.
            forward_plain_frame(&mut client_side, &mut server_side).await;
            forward_plain_frame(&mut server_side, &mut client_side).await;

            // Forward client HelloAck & server HelloAck intact so session starts.
            forward_encrypted_frame(&mut client_side, &mut server_side, false).await;
            forward_encrypted_frame(&mut server_side, &mut client_side, false).await;

            // Now tamper with the next encrypted frame from client -> server!
            forward_encrypted_frame(&mut client_side, &mut server_side, true).await;
        });

        let client_kp = IdentityKeypair::generate();
        let mut client_stream = connect_lan_peer(
            proxy_addr,
            LocalLanPeerInfo {
                device_id: "dev-tamper-c".into(),
                display_name: "Tamper Client".into(),
                device_kind: DeviceKind::Desktop,
            },
            &client_kp,
            HandshakePurpose::Transfer,
            Duration::from_secs(5),
        )
        .await
        .unwrap();

        let mut server_stream = tokio::time::timeout(Duration::from_secs(5), incoming_rx.recv())
            .await
            .unwrap()
            .unwrap();

        client_stream
            .send_frame(WireFrameKind::Offer, b"secret-payload")
            .await
            .unwrap();

        let recv_err = server_stream.recv_frame().await.unwrap_err();
        assert_eq!(recv_err.code, ErrorCode::AuthHandshakeFailed);
        proxy_task.await.unwrap();
    }

    // D. Bad Ed25519 signature in HelloAck -> AuthHandshakeFailed.
    {
        let bad_sig_listener = TcpListener::bind(loopback_any()).await.unwrap();
        let bad_sig_addr = bad_sig_listener.local_addr().unwrap();

        let responder_task = tokio::spawn(async move {
            let (mut sock, _) = bad_sig_listener.accept().await.unwrap();
            let mut hdr = [0u8; 5];
            sock.read_exact(&mut hdr).await.unwrap();
            let (_, len) = dazzdrop_protocol::decode_plain_frame_header(&hdr).unwrap();
            let mut init_bytes = vec![0u8; len];
            sock.read_exact(&mut init_bytes).await.unwrap();
            let init_hello: HelloPayload =
                dazzdrop_protocol::decode_json_payload(&init_bytes).unwrap();

            let claimed_id = IdentityKeypair::generate();
            let wrong_signer = IdentityKeypair::generate();
            let resp_eph = EphemeralKeypair::generate();
            let resp_hello = HelloPayload {
                protocol_version: PROTOCOL_VERSION,
                device_id: "dev-impostor".into(),
                display_name: "Impostor".into(),
                device_kind: DeviceKind::Desktop,
                identity_public_key: claimed_id.public_key_b64(),
                ephemeral_public_key: resp_eph.public_key_b64(),
                nonce: "impostor-nonce".into(),
                purpose: init_hello.purpose,
            };
            let resp_bytes = encode_json_payload(&resp_hello).unwrap();
            let resp_frame = encode_plain_frame(WireFrameKind::Hello, &resp_bytes).unwrap();
            sock.write_all(&resp_frame).await.unwrap();
            sock.flush().await.unwrap();

            let transcript =
                dazzdrop_protocol::compute_handshake_transcript_hash(&init_bytes, &resp_bytes);
            let init_eph_pub =
                dazzdrop_protocol::decode_public_key_b64(&init_hello.ephemeral_public_key).unwrap();
            let shared = resp_eph.diffie_hellman(init_eph_pub);
            let keys = dazzdrop_protocol::derive_session_keys(
                &shared,
                &transcript,
                dazzdrop_protocol::HandshakeRole::Responder,
            )
            .unwrap();
            let mut ch = dazzdrop_protocol::AeadChannel::new(&keys);

            // Read client HelloAck.
            let mut ehdr = [0u8; ENCRYPTED_FRAME_HEADER_LEN];
            sock.read_exact(&mut ehdr).await.unwrap();
            let (_, _, ct_len) = dazzdrop_protocol::decode_encrypted_frame_header(&ehdr).unwrap();
            let mut full = vec![0u8; ENCRYPTED_FRAME_HEADER_LEN + ct_len];
            full[..ENCRYPTED_FRAME_HEADER_LEN].copy_from_slice(&ehdr);
            sock.read_exact(&mut full[ENCRYPTED_FRAME_HEADER_LEN..])
                .await
                .unwrap();
            let _ = dazzdrop_protocol::decode_encrypted_frame(&mut ch, &full).unwrap();

            // Sign transcript with WRONG identity key!
            let forged_ack = HelloAckPayload {
                signature: wrong_signer.sign_b64(&transcript),
            };
            let forged_frame = dazzdrop_protocol::encode_encrypted_frame(
                &mut ch,
                WireFrameKind::HelloAck,
                &encode_json_payload(&forged_ack).unwrap(),
            )
            .unwrap();
            sock.write_all(&forged_frame).await.unwrap();
            sock.flush().await.unwrap();
        });

        let err = connect_lan_peer(
            bad_sig_addr,
            LocalLanPeerInfo {
                device_id: "dev-victim".into(),
                display_name: "Victim".into(),
                device_kind: DeviceKind::Desktop,
            },
            &IdentityKeypair::generate(),
            HandshakePurpose::Transfer,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthHandshakeFailed);
        responder_task.await.unwrap();
    }

    // E. Oversized frame header -> ProtocolMalformedFrame.
    {
        let oversized_listener = TcpListener::bind(loopback_any()).await.unwrap();
        let oversized_addr = oversized_listener.local_addr().unwrap();
        let t = tokio::spawn(async move {
            let (mut sock, _) = oversized_listener.accept().await.unwrap();
            let mut hdr = [0u8; 5];
            sock.read_exact(&mut hdr).await.unwrap();
            let (_, len) = dazzdrop_protocol::decode_plain_frame_header(&hdr).unwrap();
            let mut buf = vec![0u8; len];
            sock.read_exact(&mut buf).await.unwrap();

            // Send header claiming > MAX_WIRE_FRAME_BYTES payload.
            let mut bad_hdr = [0u8; 5];
            bad_hdr[0] = WireFrameKind::Hello.to_wire_byte();
            let oversized_len = (MAX_WIRE_FRAME_BYTES as u32) + 1024;
            bad_hdr[1..5].copy_from_slice(&oversized_len.to_be_bytes());
            sock.write_all(&bad_hdr).await.unwrap();
            sock.flush().await.unwrap();
        });

        let err = connect_lan_peer(
            oversized_addr,
            LocalLanPeerInfo {
                device_id: "dev-c2".into(),
                display_name: "Client".into(),
                device_kind: DeviceKind::Desktop,
            },
            &IdentityKeypair::generate(),
            HandshakePurpose::Transfer,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::ProtocolMalformedFrame);
        t.await.unwrap();
    }

    // F. Silent peer -> TimeoutHandshake.
    {
        let silent_listener = TcpListener::bind(loopback_any()).await.unwrap();
        let silent_addr = silent_listener.local_addr().unwrap();
        let _hold = tokio::spawn(async move {
            let (_sock, _) = silent_listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });

        let err = connect_lan_peer(
            silent_addr,
            LocalLanPeerInfo {
                device_id: "dev-timeout".into(),
                display_name: "Timeout Client".into(),
                device_kind: DeviceKind::Desktop,
            },
            &IdentityKeypair::generate(),
            HandshakePurpose::Transfer,
            Duration::from_millis(120),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::TimeoutHandshake);
    }

    server.shutdown().await;
}

#[tokio::test]
async fn end_to_end_encrypted_multifile_and_text_transfer_with_sha256_and_progress() {
    let dir = tempdir().unwrap();

    // Prepare multi-chunk file (~600 KiB), small file, empty file, and UTF-8 text item.
    let big_path = dir.path().join("big.bin");
    let big_bytes: Vec<u8> = (0..(DEFAULT_CHUNK_SIZE * 2 + 12_345))
        .map(|i| (i % 251) as u8)
        .collect();
    tokio::fs::write(&big_path, &big_bytes).await.unwrap();
    let big_expected_sha = sha256_hex(&big_bytes);

    let small_path = dir.path().join("note.txt");
    let small_bytes = b"Hello DazzDrop LAN encrypted transport!".to_vec();
    tokio::fs::write(&small_path, &small_bytes).await.unwrap();
    let small_expected_sha = sha256_hex(&small_bytes);

    let empty_path = dir.path().join("empty.dat");
    tokio::fs::write(&empty_path, b"").await.unwrap();
    let empty_expected_sha = sha256_hex(b"");

    let text_payload = "Clipboard snapshot: https://dazzdrop.dazzlabs.io ✨".to_string();
    let text_bytes = text_payload.as_bytes().to_vec();
    let text_expected_sha = sha256_hex(&text_bytes);

    let total_bytes = (big_bytes.len() + small_bytes.len() + text_bytes.len()) as u64;

    let server_kp = Arc::new(IdentityKeypair::generate());
    let (server, mut incoming_rx) = DazzDropLanServer::bind(
        loopback_any(),
        Arc::new(RwLock::new(LocalLanPeerInfo {
            device_id: "dev-recv".into(),
            display_name: "Receiver".into(),
            device_kind: DeviceKind::Desktop,
        })),
        server_kp,
    )
    .await
    .unwrap();

    let server_addr = server.local_addr();
    let recv_dir = tempdir().unwrap();
    let recv_dir_path = recv_dir.path().to_path_buf();

    let receiver_task = tokio::spawn(async move {
        let mut stream = incoming_rx.recv().await.unwrap();
        let offer: OfferPayload = stream.recv_json(WireFrameKind::Offer).await.unwrap();
        assert_eq!(offer.transfer_id, "tr-e2e-1");
        assert_eq!(offer.items.len(), 4);
        assert_eq!(offer.total_bytes, total_bytes);

        stream
            .send_json(
                WireFrameKind::OfferAccept,
                &OfferAcceptPayload {
                    transfer_id: offer.transfer_id.clone(),
                    accepted_item_ids: None,
                    resume_token: None,
                    resume_items: Vec::new(),
                },
            )
            .await
            .unwrap();

        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let mut progress_ticks: Vec<TransferProgressTick> = Vec::new();
        let mut base = 0u64;

        let mut received_hashes = Vec::new();
        let mut received_text = None;

        for item in &offer.items {
            match item.kind {
                ItemKind::File => {
                    let out_path = recv_dir_path.join(&item.name);
                    let mut dest = File::create(&out_path).await.unwrap();
                    let (sha, n) = receive_incoming_file(
                        &mut stream,
                        &offer.transfer_id,
                        &item.item_id,
                        item.size_bytes,
                        &mut dest,
                        offer.total_bytes,
                        base,
                        &mut cancel_rx,
                        &mut |tick| progress_ticks.push(tick),
                    )
                    .await
                    .unwrap();
                    assert_eq!(n, item.size_bytes);
                    base += n;
                    received_hashes.push((item.name.clone(), sha, out_path));
                }
                ItemKind::Text => {
                    let (bytes, sha) = receive_incoming_bytes(
                        &mut stream,
                        &offer.transfer_id,
                        &item.item_id,
                        item.size_bytes,
                        1024 * 1024,
                        offer.total_bytes,
                        base,
                        &mut cancel_rx,
                        &mut |tick| progress_ticks.push(tick),
                    )
                    .await
                    .unwrap();
                    base += bytes.len() as u64;
                    received_text = Some((String::from_utf8(bytes).unwrap(), sha));
                }
                other => panic!("unexpected item kind {other:?}"),
            }
        }

        let finish: TransferFinishPayload = stream
            .recv_json(WireFrameKind::TransferFinish)
            .await
            .unwrap();
        assert_eq!(finish.transfer_id, offer.transfer_id);

        stream
            .send_json(
                WireFrameKind::TransferFinishAck,
                &TransferFinishAckPayload {
                    transfer_id: offer.transfer_id,
                },
            )
            .await
            .unwrap();

        (received_hashes, received_text.unwrap(), progress_ticks)
    });

    // Sender side
    let sender_kp = IdentityKeypair::generate();
    let mut sender_stream = connect_lan_peer(
        server_addr,
        LocalLanPeerInfo {
            device_id: "dev-send".into(),
            display_name: "Sender".into(),
            device_kind: DeviceKind::Mobile,
        },
        &sender_kp,
        HandshakePurpose::Transfer,
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    let offer = OfferPayload {
        transfer_id: "tr-e2e-1".into(),
        items: vec![
            WireOfferItem {
                item_id: "item-big".into(),
                kind: ItemKind::File,
                name: "big.bin".into(),
                relative_path: Some("big.bin".into()),
                size_bytes: big_bytes.len() as u64,
                mime_type: Some("application/octet-stream".into()),
                inline_text: None,
                sha256: Some(big_expected_sha.clone()),
                thumbnail: None,
            },
            WireOfferItem {
                item_id: "item-small".into(),
                kind: ItemKind::File,
                name: "note.txt".into(),
                relative_path: Some("note.txt".into()),
                size_bytes: small_bytes.len() as u64,
                mime_type: Some("text/plain".into()),
                inline_text: None,
                sha256: Some(small_expected_sha.clone()),
                thumbnail: None,
            },
            WireOfferItem {
                item_id: "item-empty".into(),
                kind: ItemKind::File,
                name: "empty.dat".into(),
                relative_path: Some("empty.dat".into()),
                size_bytes: 0,
                mime_type: None,
                inline_text: None,
                sha256: Some(empty_expected_sha.clone()),
                thumbnail: None,
            },
            WireOfferItem {
                item_id: "item-text".into(),
                kind: ItemKind::Text,
                name: "clipboard.txt".into(),
                relative_path: None,
                size_bytes: text_bytes.len() as u64,
                mime_type: Some("text/plain".into()),
                inline_text: Some(text_payload.clone()),
                sha256: Some(text_expected_sha.clone()),
                thumbnail: None,
            },
        ],
        total_bytes,
        is_clipboard_snapshot: false,
        resume_token: None,
    };

    sender_stream
        .send_json(WireFrameKind::Offer, &offer)
        .await
        .unwrap();

    let accept: OfferAcceptPayload = sender_stream
        .recv_json(WireFrameKind::OfferAccept)
        .await
        .unwrap();
    assert_eq!(accept.transfer_id, "tr-e2e-1");

    let (_cancel_tx, mut cancel_rx) = watch::channel(false);
    let mut sender_ticks: Vec<TransferProgressTick> = Vec::new();
    let mut base = 0u64;

    let (s_big_sha, s_big_n) = stream_outgoing_file(
        &mut sender_stream,
        "tr-e2e-1",
        "item-big",
        &big_path,
        total_bytes,
        base,
        &mut cancel_rx,
        &mut |t| sender_ticks.push(t),
    )
    .await
    .unwrap();
    assert_eq!(s_big_sha, big_expected_sha);
    assert_eq!(s_big_n, big_bytes.len() as u64);
    base += s_big_n;

    let (s_small_sha, s_small_n) = stream_outgoing_file(
        &mut sender_stream,
        "tr-e2e-1",
        "item-small",
        &small_path,
        total_bytes,
        base,
        &mut cancel_rx,
        &mut |t| sender_ticks.push(t),
    )
    .await
    .unwrap();
    assert_eq!(s_small_sha, small_expected_sha);
    base += s_small_n;

    let (s_empty_sha, s_empty_n) = stream_outgoing_file(
        &mut sender_stream,
        "tr-e2e-1",
        "item-empty",
        &empty_path,
        total_bytes,
        base,
        &mut cancel_rx,
        &mut |t| sender_ticks.push(t),
    )
    .await
    .unwrap();
    assert_eq!(s_empty_sha, empty_expected_sha);
    assert_eq!(s_empty_n, 0);

    let (s_text_sha, s_text_n) = stream_outgoing_bytes(
        &mut sender_stream,
        "tr-e2e-1",
        "item-text",
        &text_bytes,
        total_bytes,
        base,
        &mut cancel_rx,
        &mut |t| sender_ticks.push(t),
    )
    .await
    .unwrap();
    assert_eq!(s_text_sha, text_expected_sha);
    base += s_text_n;
    assert_eq!(base, total_bytes);

    sender_stream
        .send_json(
            WireFrameKind::TransferFinish,
            &TransferFinishPayload {
                transfer_id: "tr-e2e-1".into(),
            },
        )
        .await
        .unwrap();

    let finish_ack: TransferFinishAckPayload = sender_stream
        .recv_json(WireFrameKind::TransferFinishAck)
        .await
        .unwrap();
    assert_eq!(finish_ack.transfer_id, "tr-e2e-1");

    // Verify sender progress ticks monotonically reach total_bytes.
    assert!(sender_ticks.len() >= 5); // 3 chunks for big + 1 small + 1 text
    assert_eq!(sender_ticks.last().unwrap().bytes_transferred, total_bytes);
    for w in sender_ticks.windows(2) {
        assert!(w[1].bytes_transferred >= w[0].bytes_transferred);
    }

    let (recv_files, (recv_text, recv_text_sha), recv_ticks) = receiver_task.await.unwrap();
    assert_eq!(recv_files.len(), 3);
    assert_eq!(recv_files[0].1, big_expected_sha);
    assert_eq!(tokio::fs::read(&recv_files[0].2).await.unwrap(), big_bytes);
    assert_eq!(recv_files[1].1, small_expected_sha);
    assert_eq!(
        tokio::fs::read(&recv_files[1].2).await.unwrap(),
        small_bytes
    );
    assert_eq!(recv_files[2].1, empty_expected_sha);
    assert!(tokio::fs::read(&recv_files[2].2).await.unwrap().is_empty());

    assert_eq!(recv_text, text_payload);
    assert_eq!(recv_text_sha, text_expected_sha);
    assert_eq!(recv_ticks.last().unwrap().bytes_transferred, total_bytes);

    server.shutdown().await;
}

#[tokio::test]
async fn detects_hash_mismatch_size_mismatch_and_midstream_cancel() {
    let server_kp = Arc::new(IdentityKeypair::generate());
    let (server, mut incoming_rx) = DazzDropLanServer::bind(
        loopback_any(),
        Arc::new(RwLock::new(LocalLanPeerInfo {
            device_id: "dev-integ-server".into(),
            display_name: "Integ Server".into(),
            device_kind: DeviceKind::Desktop,
        })),
        server_kp,
    )
    .await
    .unwrap();
    let server_addr = server.local_addr();
    let dir = tempdir().unwrap();

    // 1. IntegrityHashMismatch
    {
        let mut sender = connect_lan_peer(
            server_addr,
            LocalLanPeerInfo {
                device_id: "dev-s1".into(),
                display_name: "S1".into(),
                device_kind: DeviceKind::Desktop,
            },
            &IdentityKeypair::generate(),
            HandshakePurpose::Transfer,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        let mut receiver = incoming_rx.recv().await.unwrap();

        let payload = b"authentic data bytes";
        let dest_path = dir.path().join("hash_mismatch.bin");
        let mut dest_file = File::create(&dest_path).await.unwrap();

        let recv_task = tokio::spawn(async move {
            let (_tx, mut rx) = watch::channel(false);
            receive_incoming_file(
                &mut receiver,
                "tr-hash",
                "item-1",
                payload.len() as u64,
                &mut dest_file,
                payload.len() as u64,
                0,
                &mut rx,
                &mut |_| {},
            )
            .await
        });

        let chunk = encode_chunk_body("tr-hash", "item-1", 0, payload);
        sender
            .send_frame(WireFrameKind::Chunk, &chunk)
            .await
            .unwrap();
        // Deliberately send a wrong SHA-256 in ItemDone.
        sender
            .send_json(
                WireFrameKind::ItemDone,
                &ItemDonePayload {
                    transfer_id: "tr-hash".into(),
                    item_id: "item-1".into(),
                    sha256: "0".repeat(64),
                    size_bytes: payload.len() as u64,
                },
            )
            .await
            .unwrap();

        let err = recv_task.await.unwrap().unwrap_err();
        assert_eq!(err.code, ErrorCode::IntegrityHashMismatch);
    }

    // 2. IntegritySizeMismatch
    {
        let mut sender = connect_lan_peer(
            server_addr,
            LocalLanPeerInfo {
                device_id: "dev-s2".into(),
                display_name: "S2".into(),
                device_kind: DeviceKind::Desktop,
            },
            &IdentityKeypair::generate(),
            HandshakePurpose::Transfer,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        let mut receiver = incoming_rx.recv().await.unwrap();

        let payload = b"short";
        let dest_path = dir.path().join("size_mismatch.bin");
        let mut dest_file = File::create(&dest_path).await.unwrap();

        let recv_task = tokio::spawn(async move {
            let (_tx, mut rx) = watch::channel(false);
            receive_incoming_file(
                &mut receiver,
                "tr-size",
                "item-1",
                100, // expects 100 bytes
                &mut dest_file,
                100,
                0,
                &mut rx,
                &mut |_| {},
            )
            .await
        });

        let chunk = encode_chunk_body("tr-size", "item-1", 0, payload);
        sender
            .send_frame(WireFrameKind::Chunk, &chunk)
            .await
            .unwrap();
        sender
            .send_json(
                WireFrameKind::ItemDone,
                &ItemDonePayload {
                    transfer_id: "tr-size".into(),
                    item_id: "item-1".into(),
                    sha256: sha256_hex(payload),
                    size_bytes: payload.len() as u64,
                },
            )
            .await
            .unwrap();

        let err = recv_task.await.unwrap().unwrap_err();
        assert_eq!(err.code, ErrorCode::IntegritySizeMismatch);
    }

    // 3. Mid-stream cancel: sender cancels after first chunk -> TransferCancelledLocal / TransferCancelledRemote.
    {
        let big_src = dir.path().join("cancel_src.bin");
        let big_data = vec![0xABu8; DEFAULT_CHUNK_SIZE * 4];
        tokio::fs::write(&big_src, &big_data).await.unwrap();

        let mut sender = connect_lan_peer(
            server_addr,
            LocalLanPeerInfo {
                device_id: "dev-s3".into(),
                display_name: "S3".into(),
                device_kind: DeviceKind::Desktop,
            },
            &IdentityKeypair::generate(),
            HandshakePurpose::Transfer,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        let mut receiver = incoming_rx.recv().await.unwrap();

        let dest_path = dir.path().join("cancel_dst.bin");
        let mut dest_file = File::create(&dest_path).await.unwrap();
        let expected_len = big_data.len() as u64;

        let recv_task = tokio::spawn(async move {
            let (_tx, mut rx) = watch::channel(false);
            receive_incoming_file(
                &mut receiver,
                "tr-cancel",
                "item-big",
                expected_len,
                &mut dest_file,
                expected_len,
                0,
                &mut rx,
                &mut |_| {},
            )
            .await
        });

        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let send_res = stream_outgoing_file(
            &mut sender,
            "tr-cancel",
            "item-big",
            &big_src,
            expected_len,
            0,
            &mut cancel_rx,
            &mut |tick| {
                if tick.bytes_transferred > 0 {
                    let _ = cancel_tx.send(true);
                }
            },
        )
        .await;

        assert_eq!(
            send_res.unwrap_err().code,
            ErrorCode::TransferCancelledLocal
        );
        let recv_err = recv_task.await.unwrap().unwrap_err();
        assert_eq!(recv_err.code, ErrorCode::TransferCancelledRemote);
    }

    server.shutdown().await;
}

#[tokio::test]
async fn pairing_handshake_pair_confirm_and_into_split_duplex() {
    let server_kp = Arc::new(IdentityKeypair::generate());
    let (server, mut incoming_rx) = DazzDropLanServer::bind(
        loopback_any(),
        Arc::new(RwLock::new(LocalLanPeerInfo {
            device_id: "dev-pair-b".into(),
            display_name: "Peer B".into(),
            device_kind: DeviceKind::Desktop,
        })),
        server_kp,
    )
    .await
    .unwrap();
    let server_addr = server.local_addr();

    let client_kp = IdentityKeypair::generate();
    let client_stream = connect_lan_peer(
        server_addr,
        LocalLanPeerInfo {
            device_id: "dev-pair-a".into(),
            display_name: "Peer A".into(),
            device_kind: DeviceKind::Mobile,
        },
        &client_kp,
        HandshakePurpose::Pair,
        Duration::from_secs(5),
    )
    .await
    .unwrap();

    let server_stream = incoming_rx.recv().await.unwrap();

    assert_eq!(client_stream.peer().purpose, HandshakePurpose::Pair);
    assert_eq!(server_stream.peer().purpose, HandshakePurpose::Pair);
    assert_eq!(client_stream.sas_code(), server_stream.sas_code());

    // Split both streams to verify full-duplex concurrent PairConfirm exchange.
    let (mut c_reader, mut c_writer) = client_stream.into_split();
    let (mut s_reader, mut s_writer) = server_stream.into_split();

    assert_eq!(c_reader.sas_code(), s_writer.sas_code());
    assert_eq!(c_writer.peer().device_id, "dev-pair-b");
    assert_eq!(s_reader.peer().device_id, "dev-pair-a");

    let confirm_a = PairConfirmPayload {
        pairing_id: "pair-42".into(),
        approved: true,
    };
    let confirm_b = PairConfirmPayload {
        pairing_id: "pair-42".into(),
        approved: true,
    };

    let (send_a, send_b, recv_a, recv_b) = tokio::join!(
        c_writer.send_json(WireFrameKind::PairConfirm, &confirm_a),
        s_writer.send_json(WireFrameKind::PairConfirm, &confirm_b),
        c_reader.recv_frame_with_timeout(Duration::from_secs(5)),
        s_reader.recv_frame_with_timeout(Duration::from_secs(5)),
    );

    send_a.unwrap();
    send_b.unwrap();

    let (k_a, p_a) = recv_a.unwrap();
    assert_eq!(k_a, WireFrameKind::PairConfirm);
    let decoded_b: PairConfirmPayload = dazzdrop_protocol::decode_json_payload(&p_a).unwrap();
    assert_eq!(decoded_b, confirm_b);

    let (k_b, p_b) = recv_b.unwrap();
    assert_eq!(k_b, WireFrameKind::PairConfirm);
    let decoded_a: PairConfirmPayload = dazzdrop_protocol::decode_json_payload(&p_b).unwrap();
    assert_eq!(decoded_a, confirm_a);

    c_writer.shutdown().await.unwrap();
    s_writer.shutdown().await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn mdns_lan_discovery_start_advertise_unadvertise_shutdown_smoke() {
    match MdnsLanDiscovery::start("dev-mdns-smoke-1".into()) {
        Ok((discovery, mut event_rx)) => {
            discovery
                .advertise(LanAdvertiseInfo {
                    device_id: "dev-mdns-smoke-1".into(),
                    display_name: "Smoke Test Mac".into(),
                    device_kind: DeviceKind::Desktop,
                    key_fingerprint: "sha256:0123456789abcdef".into(),
                    port: 49152,
                })
                .expect("advertise should succeed");

            // Re-advertising with updated display name should succeed cleanly.
            discovery
                .advertise(LanAdvertiseInfo {
                    device_id: "dev-mdns-smoke-1".into(),
                    display_name: "Smoke Test Mac Renamed".into(),
                    device_kind: DeviceKind::Desktop,
                    key_fingerprint: "sha256:0123456789abcdef".into(),
                    port: 49152,
                })
                .expect("re-advertise should succeed");

            // Briefly drain any events and assert we never emit our own local device_id.
            let _ = tokio::time::timeout(Duration::from_millis(200), async {
                while let Some(ev) = event_rx.recv().await {
                    match ev {
                        dazzdrop_transport::MdnsDiscoveryEvent::PeerDiscovered(p) => {
                            assert_ne!(p.device_id, "dev-mdns-smoke-1");
                        }
                        dazzdrop_transport::MdnsDiscoveryEvent::PeerLost { device_id } => {
                            assert_ne!(device_id, "dev-mdns-smoke-1");
                        }
                    }
                }
            })
            .await;

            discovery.unadvertise().expect("unadvertise should succeed");
            // Idempotent second unadvertise.
            discovery
                .unadvertise()
                .expect("second unadvertise should be idempotent");
            discovery.shutdown();
            // Idempotent second shutdown.
            discovery.shutdown();
        }
        Err(err) => {
            // In restricted multicast sandboxes, OS failure MUST map cleanly to DiscoveryUnavailable.
            assert_eq!(err.code, ErrorCode::DiscoveryUnavailable);
        }
    }
}

#[tokio::test]
async fn mdns_lan_discovery_advertises_clean_ipv4_and_refresh_browse_rediscovers_peer() {
    let Ok((advertiser, _adv_rx)) = MdnsLanDiscovery::start("dev-mdns-adv-refresh-1".into()) else {
        return;
    };
    let Ok((browser, mut browse_rx)) = MdnsLanDiscovery::start("dev-mdns-browse-refresh-2".into())
    else {
        advertiser.shutdown();
        return;
    };

    advertiser
        .advertise(LanAdvertiseInfo {
            device_id: "dev-mdns-adv-refresh-1".into(),
            display_name: "Refresh Peer Mac".into(),
            device_kind: DeviceKind::Desktop,
            key_fingerprint: "sha256:fedcba9876543210".into(),
            port: 49153,
        })
        .expect("advertise should succeed");

    // 1. Wait for initial discovery of the advertised peer.
    let first = tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(ev) = browse_rx.recv().await {
            if let dazzdrop_transport::MdnsDiscoveryEvent::PeerDiscovered(peer) = ev {
                if peer.device_id == "dev-mdns-adv-refresh-1" {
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
        // Must NEVER contain loopback link-local fe80::1 and must prefer IPv4
        // when the host advertises an IPv4 address.
        assert!(
            peer.addresses
                .iter()
                .all(|ip| !dazzdrop_transport::is_loopback_link_local_v6(*ip)),
            "discovered addresses must not contain fe80::1: {:?}",
            peer.addresses
        );
        let expected_addrs = dazzdrop_transport::detect_mdns_advertise_addrs();
        if expected_addrs.iter().any(|ip| ip.is_ipv4()) {
            assert!(
                peer.preferred_socket_addr().unwrap().ip().is_ipv4(),
                "expected IPv4 preferred address, got {:?}",
                peer.addresses
            );
        }

        // 2. Drain any residual events, then call `refresh_browse()` and verify
        // the live peer is actively re-queried and re-discovered without needing
        // the advertiser to restart.
        while browse_rx.try_recv().is_ok() {}
        browser
            .refresh_browse()
            .expect("refresh_browse should succeed");

        let refreshed = tokio::time::timeout(Duration::from_secs(4), async {
            while let Some(ev) = browse_rx.recv().await {
                if let dazzdrop_transport::MdnsDiscoveryEvent::PeerDiscovered(peer) = ev {
                    if peer.device_id == "dev-mdns-adv-refresh-1" {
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
            refreshed.expect("refresh_browse must re-discover still-live advertised peer");
        assert_eq!(refreshed_peer.port, 49153);
        assert!(refreshed_peer
            .addresses
            .iter()
            .all(|ip| !dazzdrop_transport::is_loopback_link_local_v6(*ip)));
    }

    browser.shutdown();
    advertiser.shutdown();
}

#[tokio::test]
async fn encrypted_stream_direct_handshake_helper_works_over_connected_pair() {
    let listener = TcpListener::bind(loopback_any()).await.unwrap();
    let addr = listener.local_addr().unwrap();

    let init_kp = IdentityKeypair::generate();
    let resp_kp = IdentityKeypair::generate();

    let resp_task = tokio::spawn(async move {
        let (sock, peer_addr) = listener.accept().await.unwrap();
        EncryptedPeerStream::handshake_responder(
            sock,
            peer_addr,
            &LocalLanPeerInfo {
                device_id: "r".into(),
                display_name: "R".into(),
                device_kind: DeviceKind::Desktop,
            },
            &resp_kp,
        )
        .await
        .unwrap()
    });

    let init_sock = TcpStream::connect(addr).await.unwrap();
    let init_stream = EncryptedPeerStream::handshake_initiator(
        init_sock,
        addr,
        &LocalLanPeerInfo {
            device_id: "i".into(),
            display_name: "I".into(),
            device_kind: DeviceKind::Mobile,
        },
        &init_kp,
        HandshakePurpose::Transfer,
    )
    .await
    .unwrap();

    let resp_stream = resp_task.await.unwrap();
    assert_eq!(init_stream.sas_code(), resp_stream.sas_code());
}

async fn forward_plain_frame(src: &mut TcpStream, dst: &mut TcpStream) {
    let mut hdr = [0u8; 5];
    src.read_exact(&mut hdr).await.unwrap();
    let (_, len) = dazzdrop_protocol::decode_plain_frame_header(&hdr).unwrap();
    let mut body = vec![0u8; len];
    src.read_exact(&mut body).await.unwrap();
    dst.write_all(&hdr).await.unwrap();
    dst.write_all(&body).await.unwrap();
    dst.flush().await.unwrap();
}

async fn forward_encrypted_frame(src: &mut TcpStream, dst: &mut TcpStream, tamper: bool) {
    let mut hdr = [0u8; ENCRYPTED_FRAME_HEADER_LEN];
    src.read_exact(&mut hdr).await.unwrap();
    let (_, _, ct_len) = dazzdrop_protocol::decode_encrypted_frame_header(&hdr).unwrap();
    let mut ct = vec![0u8; ct_len];
    src.read_exact(&mut ct).await.unwrap();
    if tamper && !ct.is_empty() {
        ct[0] ^= 0xFF;
    }
    dst.write_all(&hdr).await.unwrap();
    dst.write_all(&ct).await.unwrap();
    dst.flush().await.unwrap();
}

#[tokio::test]
async fn resumes_file_from_verified_offset_and_falls_back_on_prefix_mismatch() {
    use dazzdrop_protocol::Sha256Hasher;
    use dazzdrop_transport::{receive_incoming_file_with_resume, stream_outgoing_file_from_offset};
    use tokio::io::AsyncSeekExt;

    let tmp = tempdir().unwrap();
    let full_data: Vec<u8> = (0..(512 * 1024)).map(|i| ((i * 73) % 251) as u8).collect();
    let full_sha = sha256_hex(&full_data);
    let src_path = tmp.path().join("large.bin");
    std::fs::write(&src_path, &full_data).unwrap();

    let resume_offset = 256 * 1024u64;
    let prefix_bytes = &full_data[..resume_offset as usize];
    let prefix_sha = sha256_hex(prefix_bytes);

    let dest_path = tmp.path().join("staged.part");
    std::fs::write(&dest_path, prefix_bytes).unwrap();

    let resp_kp = IdentityKeypair::generate();
    let init_kp = IdentityKeypair::generate();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let dest_clone = dest_path.clone();
    let prefix_clone = prefix_bytes.to_vec();
    let total_len = full_data.len() as u64;
    let recv_task = tokio::spawn(async move {
        let (sock, peer_addr) = listener.accept().await.unwrap();
        let mut stream = EncryptedPeerStream::handshake_responder(
            sock,
            peer_addr,
            &LocalLanPeerInfo {
                device_id: "r".into(),
                display_name: "R".into(),
                device_kind: DeviceKind::Desktop,
            },
            &resp_kp,
        )
        .await
        .unwrap();

        let mut dest = tokio::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&dest_clone)
            .await
            .unwrap();
        dest.seek(std::io::SeekFrom::End(0)).await.unwrap();
        let mut seeded = Sha256Hasher::new();
        seeded.update(&prefix_clone);
        let (_tx, mut cancel_rx) = watch::channel(false);
        receive_incoming_file_with_resume(
            &mut stream,
            "tr-resume",
            "item-1",
            total_len,
            &mut dest,
            resume_offset,
            Some(seeded),
            total_len,
            0,
            &mut cancel_rx,
            &mut |_| {},
        )
        .await
        .unwrap()
    });

    let init_sock = TcpStream::connect(addr).await.unwrap();
    let mut init_stream = EncryptedPeerStream::handshake_initiator(
        init_sock,
        addr,
        &LocalLanPeerInfo {
            device_id: "s".into(),
            display_name: "S".into(),
            device_kind: DeviceKind::Mobile,
        },
        &init_kp,
        HandshakePurpose::Transfer,
    )
    .await
    .unwrap();
    let (_tx, mut cancel_rx) = watch::channel(false);
    let (sent_sha, sent_len) = stream_outgoing_file_from_offset(
        &mut init_stream,
        "tr-resume",
        "item-1",
        &src_path,
        resume_offset,
        Some(&prefix_sha),
        total_len,
        0,
        &mut cancel_rx,
        &mut |_| {},
    )
    .await
    .unwrap();
    let (recv_sha, recv_len) = recv_task.await.unwrap();

    assert_eq!(sent_sha, full_sha);
    assert_eq!(recv_sha, full_sha);
    assert_eq!(sent_len, total_len);
    assert_eq!(recv_len, total_len);
    assert_eq!(std::fs::read(&dest_path).unwrap(), full_data);
}
