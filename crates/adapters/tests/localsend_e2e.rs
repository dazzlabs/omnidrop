//! End-to-end integration tests for LocalSend v2 HTTP & HTTPS interoperability
//! (`crates/adapters/src/localsend/`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dazzdrop_adapters::localsend::{
    parse_announcement_datagram, to_device_endpoint, to_discovered_endpoint, LocalSendAnnouncement,
    LocalSendBodyStream, LocalSendClient, LocalSendEndpoint, LocalSendFileDto, LocalSendInfoDto,
    LocalSendMulticastConfig, LocalSendMulticastDiscovery, LocalSendPeer, LocalSendServer,
    LocalSendServerHandler, PrepareUploadRequest, PrepareUploadResponse,
    LOCALSEND_PROTOCOL_VERSION,
};
use dazzdrop_adapters::{deduplicate_devices, AdapterRegistry};
use dazzdrop_core::{ChannelKind, CoreError, CoreResult, ErrorCode, ProtocolKind, TrustLevel};
use tempfile::TempDir;
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

#[derive(Debug, Clone)]
enum OfferPolicy {
    Accept,
    RejectByUser,
    RejectByPolicy,
    RateLimited,
}

#[derive(Debug, Default)]
struct RecordedState {
    registered_peers: Vec<LocalSendPeer>,
    cancelled_sessions: Vec<String>,
    accepted_previews: HashMap<String, String>,
    uploaded_files: HashMap<String, PathBuf>,
    tokens: HashMap<(String, String), String>,
    expected_file_names: HashMap<(String, String), String>,
}

struct TestLocalSendHandler {
    alias: String,
    required_pin: Mutex<Option<String>>,
    policy: Mutex<OfferPolicy>,
    staging_dir: PathBuf,
    state: Mutex<RecordedState>,
}

impl TestLocalSendHandler {
    fn new(alias: &str, staging_dir: PathBuf) -> Self {
        Self {
            alias: alias.to_string(),
            required_pin: Mutex::new(None),
            policy: Mutex::new(OfferPolicy::Accept),
            staging_dir,
            state: Mutex::new(RecordedState::default()),
        }
    }

    fn set_pin(&self, pin: Option<&str>) {
        *self.required_pin.lock().unwrap() = pin.map(str::to_string);
    }

    fn set_policy(&self, policy: OfferPolicy) {
        *self.policy.lock().unwrap() = policy;
    }
}

#[async_trait]
impl LocalSendServerHandler for TestLocalSendHandler {
    async fn local_info(&self) -> LocalSendInfoDto {
        LocalSendInfoDto {
            alias: self.alias.clone(),
            version: LOCALSEND_PROTOCOL_VERSION.to_string(),
            device_model: Some("DazzDrop Test".to_string()),
            device_type: Some("desktop".to_string()),
            fingerprint: String::new(),
            port: 0,
            protocol: String::new(),
            download: false,
        }
    }

    async fn on_peer_registered(&self, peer: LocalSendPeer) {
        self.state.lock().unwrap().registered_peers.push(peer);
    }

    async fn on_prepare_upload(
        &self,
        _peer_addr: SocketAddr,
        req: PrepareUploadRequest,
        pin: Option<String>,
    ) -> CoreResult<PrepareUploadResponse> {
        if let Some(expected_pin) = self.required_pin.lock().unwrap().clone() {
            match pin {
                None => {
                    return Err(CoreError::new(
                        ErrorCode::AdapterPinRequired,
                        "PIN is required to send files to this device",
                    ));
                }
                Some(ref provided) if provided != &expected_pin => {
                    return Err(CoreError::new(
                        ErrorCode::AdapterPinInvalid,
                        "provided PIN does not match",
                    ));
                }
                Some(_) => {}
            }
        }

        let policy = self.policy.lock().unwrap().clone();
        match policy {
            OfferPolicy::RejectByUser => {
                return Err(CoreError::new(
                    ErrorCode::TransferRejectedByUser,
                    "receiver rejected transfer",
                ));
            }
            OfferPolicy::RejectByPolicy => {
                return Err(CoreError::new(
                    ErrorCode::TransferRejectedByPolicy,
                    "receiver policy is never_receive",
                ));
            }
            OfferPolicy::RateLimited => {
                return Err(CoreError::new(
                    ErrorCode::RateLimited,
                    "too many concurrent LocalSend offers",
                ));
            }
            OfferPolicy::Accept => {}
        }

        let session_id = format!("ls-sess-{}", req.files.len());
        let mut file_tokens = HashMap::new();
        let mut state = self.state.lock().unwrap();

        for (file_id, dto) in req.files {
            if dto.file_type == "text/plain" {
                if let Some(preview) = dto.preview {
                    state.accepted_previews.insert(file_id.clone(), preview);
                }
            }
            let token = format!("tok-{file_id}");
            state
                .tokens
                .insert((session_id.clone(), file_id.clone()), token.clone());
            state
                .expected_file_names
                .insert((session_id.clone(), file_id.clone()), dto.file_name);
            file_tokens.insert(file_id, token);
        }

        Ok(PrepareUploadResponse {
            session_id,
            files: file_tokens,
        })
    }

    async fn on_upload_file(
        &self,
        session_id: &str,
        file_id: &str,
        token: &str,
        mut body: LocalSendBodyStream,
    ) -> CoreResult<()> {
        let expected_token = self
            .state
            .lock()
            .unwrap()
            .tokens
            .get(&(session_id.to_string(), file_id.to_string()))
            .cloned();

        if expected_token.as_deref() != Some(token) {
            return Err(CoreError::new(
                ErrorCode::TransferRejectedByUser,
                "invalid upload token",
            ));
        }

        let target_path = self.staging_dir.join(format!("{session_id}_{file_id}.bin"));
        let mut out_file = fs::File::create(&target_path).await.map_err(|e| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to create staging file: {e}"),
            )
        })?;
        tokio::io::copy(&mut body, &mut out_file)
            .await
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::ConnectionReset,
                    format!("failed streaming upload body to disk: {e}"),
                )
            })?;
        out_file.flush().await.map_err(|e| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed flushing staging file: {e}"),
            )
        })?;

        self.state
            .lock()
            .unwrap()
            .uploaded_files
            .insert(file_id.to_string(), target_path);
        Ok(())
    }

    async fn on_cancel(&self, session_id: &str) {
        self.state
            .lock()
            .unwrap()
            .cancelled_sessions
            .push(session_id.to_string());
    }
}

fn sender_info(protocol: &str) -> LocalSendInfoDto {
    LocalSendInfoDto {
        alias: "Sender MacBook".to_string(),
        version: LOCALSEND_PROTOCOL_VERSION.to_string(),
        device_model: Some("macOS".to_string()),
        device_type: Some("desktop".to_string()),
        fingerprint: "sender-fp-0001".to_string(),
        port: 53317,
        protocol: protocol.to_string(),
        download: false,
    }
}

async fn run_full_e2e_flow(use_tls: bool) {
    let tmp = TempDir::new().unwrap();
    let staging_dir = tmp.path().join("staging");
    fs::create_dir_all(&staging_dir).await.unwrap();

    let handler = Arc::new(TestLocalSendHandler::new(
        if use_tls {
            "Receiver HTTPS"
        } else {
            "Receiver HTTP"
        },
        staging_dir,
    ));
    let bind_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
    let server = if use_tls {
        LocalSendServer::bind_https(
            bind_addr,
            Arc::clone(&handler) as Arc<dyn LocalSendServerHandler>,
        )
        .await
        .unwrap()
    } else {
        LocalSendServer::bind_http(
            bind_addr,
            "http-server-fp-9999",
            Arc::clone(&handler) as Arc<dyn LocalSendServerHandler>,
        )
        .await
        .unwrap()
    };

    assert_eq!(server.protocol(), if use_tls { "https" } else { "http" });
    assert!(!server.fingerprint().is_empty());

    let client = LocalSendClient::new();
    let endpoint = LocalSendEndpoint::new(
        server.protocol(),
        server.local_addr().ip().to_string(),
        server.local_addr().port(),
    )
    .unwrap()
    .with_expected_fingerprint(server.fingerprint());

    // 1. Verify /info and /register probe.
    let info_peer = client.get_info(&endpoint).await.unwrap();
    assert_eq!(info_peer.fingerprint, server.fingerprint());
    assert_eq!(info_peer.protocol, server.protocol());
    assert_eq!(info_peer.port, server.local_addr().port());

    let reg_peer = client
        .probe_and_register(&endpoint, &sender_info(server.protocol()))
        .await
        .unwrap();
    assert_eq!(reg_peer.alias, handler.alias);
    assert_eq!(reg_peer.ip, IpAddr::V4(Ipv4Addr::LOCALHOST));

    {
        let state = handler.state.lock().unwrap();
        assert_eq!(state.registered_peers.len(), 1);
        assert_eq!(state.registered_peers[0].alias, "Sender MacBook");
        assert_eq!(state.registered_peers[0].fingerprint, "sender-fp-0001");
    }

    // Verify canonical DeviceEndpoint mapping.
    let canonical_ep = to_device_endpoint(&reg_peer);
    assert_eq!(canonical_ep.protocol, ProtocolKind::Localsend);
    assert_eq!(canonical_ep.protocol_peer_id, server.fingerprint());
    assert_eq!(
        canonical_ep.available_channels,
        vec![ChannelKind::LanDirect]
    );
    assert_eq!(
        canonical_ep.verification_hint.as_deref(),
        Some(server.fingerprint())
    );

    // 2. For HTTPS, mismatched certificate fingerprint must fail TLS handshake cleanly.
    if use_tls {
        let wrong_fp_ep = LocalSendEndpoint::new(
            "https",
            server.local_addr().ip().to_string(),
            server.local_addr().port(),
        )
        .unwrap()
        .with_expected_fingerprint("0".repeat(64));
        let err = client.get_info(&wrong_fp_ep).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::AuthHandshakeFailed);
    }

    // 3. Multi-file + inline UTF-8 text/plain (preview) streaming transfer.
    let file_a_path = tmp.path().join("photo.bin");
    let file_a_bytes: Vec<u8> = (0..(210 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    fs::write(&file_a_path, &file_a_bytes).await.unwrap();

    let file_b_path = tmp.path().join("report.txt");
    let file_b_bytes = b"Quarterly DazzDrop LocalSend v2 interoperability check!\n".to_vec();
    fs::write(&file_b_path, &file_b_bytes).await.unwrap();

    let inline_text = "Hello DazzDrop LocalSend v2 🌍 — UTF-8 inline text!";

    let prepare_req = PrepareUploadRequest {
        info: sender_info(server.protocol()),
        files: HashMap::from([
            (
                "file-a".to_string(),
                LocalSendFileDto {
                    id: "file-a".to_string(),
                    file_name: "media/photo.bin".to_string(),
                    size: file_a_bytes.len() as u64,
                    file_type: "application/octet-stream".to_string(),
                    sha256: None,
                    preview: None,
                    metadata: None,
                },
            ),
            (
                "file-b".to_string(),
                LocalSendFileDto {
                    id: "file-b".to_string(),
                    file_name: "docs/report.txt".to_string(),
                    size: file_b_bytes.len() as u64,
                    file_type: "text/plain".to_string(),
                    sha256: None,
                    preview: None,
                    metadata: None,
                },
            ),
            (
                "text-1".to_string(),
                LocalSendFileDto {
                    id: "text-1".to_string(),
                    file_name: "message.txt".to_string(),
                    size: inline_text.len() as u64,
                    file_type: "text/plain".to_string(),
                    sha256: None,
                    preview: Some(inline_text.to_string()),
                    metadata: None,
                },
            ),
        ]),
    };

    let prep_resp = client
        .prepare_upload(&endpoint, &prepare_req, None)
        .await
        .unwrap();
    assert_eq!(prep_resp.files.len(), 3);

    // Stream file-a (>200 KiB -> multiple 64 KiB progress ticks) and check monotonicity.
    let mut progress_ticks = Vec::new();
    let sent_a = client
        .upload_file_stream(
            &endpoint,
            &prep_resp.session_id,
            "file-a",
            &prep_resp.files["file-a"],
            &file_a_path,
            None,
            |sent, total| progress_ticks.push((sent, total)),
        )
        .await
        .unwrap();
    assert_eq!(sent_a, file_a_bytes.len() as u64);
    assert!(progress_ticks.len() >= 3);
    assert_eq!(
        *progress_ticks.last().unwrap(),
        (file_a_bytes.len() as u64, file_a_bytes.len() as u64)
    );

    // Stream file-b.
    let sent_b = client
        .upload_file_stream(
            &endpoint,
            &prep_resp.session_id,
            "file-b",
            &prep_resp.files["file-b"],
            &file_b_path,
            None,
            |_, _| {},
        )
        .await
        .unwrap();
    assert_eq!(sent_b, file_b_bytes.len() as u64);

    // Upload inline text bytes as well.
    let sent_text = client
        .upload_bytes(
            &endpoint,
            &prep_resp.session_id,
            "text-1",
            &prep_resp.files["text-1"],
            inline_text.as_bytes(),
            None,
            |_, _| {},
        )
        .await
        .unwrap();
    assert_eq!(sent_text, inline_text.len() as u64);

    // Verify byte-for-byte equality on disk and inline UTF-8 preview.
    let (staged_a, staged_b, staged_text, preview_val) = {
        let state = handler.state.lock().unwrap();
        (
            state.uploaded_files["file-a"].clone(),
            state.uploaded_files["file-b"].clone(),
            state.uploaded_files["text-1"].clone(),
            state.accepted_previews["text-1"].clone(),
        )
    };
    assert_eq!(fs::read(&staged_a).await.unwrap(), file_a_bytes);
    assert_eq!(fs::read(&staged_b).await.unwrap(), file_b_bytes);
    assert_eq!(
        fs::read(&staged_text).await.unwrap(),
        inline_text.as_bytes()
    );
    assert_eq!(preview_val, inline_text);

    // 4. PIN protection: missing PIN -> AdapterPinRequired (401), wrong PIN -> AdapterPinInvalid (401), correct PIN -> Ok.
    handler.set_pin(Some("246810"));
    let err_no_pin = client
        .prepare_upload(&endpoint, &prepare_req, None)
        .await
        .unwrap_err();
    assert_eq!(err_no_pin.code, ErrorCode::AdapterPinRequired);

    let err_bad_pin = client
        .prepare_upload(&endpoint, &prepare_req, Some("000000"))
        .await
        .unwrap_err();
    assert_eq!(err_bad_pin.code, ErrorCode::AdapterPinInvalid);

    let ok_with_pin = client
        .prepare_upload(&endpoint, &prepare_req, Some("246810"))
        .await
        .unwrap();
    assert!(!ok_with_pin.session_id.is_empty());
    handler.set_pin(None);

    // 5. Receiver reject (403), Policy reject (409), Rate limit (429).
    handler.set_policy(OfferPolicy::RejectByUser);
    let err_rej = client
        .prepare_upload(&endpoint, &prepare_req, None)
        .await
        .unwrap_err();
    assert_eq!(err_rej.code, ErrorCode::TransferRejectedByUser);

    handler.set_policy(OfferPolicy::RejectByPolicy);
    let err_pol = client
        .prepare_upload(&endpoint, &prepare_req, None)
        .await
        .unwrap_err();
    assert_eq!(err_pol.code, ErrorCode::TransferRejectedByPolicy);

    handler.set_policy(OfferPolicy::RateLimited);
    let err_rl = client
        .prepare_upload(&endpoint, &prepare_req, None)
        .await
        .unwrap_err();
    assert_eq!(err_rl.code, ErrorCode::RateLimited);
    handler.set_policy(OfferPolicy::Accept);

    // 6. Path traversal rejection (400 -> PATH_TRAVERSAL_REJECTED) before reaching handler.
    let traversal_req = PrepareUploadRequest {
        info: sender_info(server.protocol()),
        files: HashMap::from([(
            "evil".to_string(),
            LocalSendFileDto {
                id: "evil".to_string(),
                file_name: "../../etc/passwd".to_string(),
                size: 16,
                file_type: "text/plain".to_string(),
                sha256: None,
                preview: None,
                metadata: None,
            },
        )]),
    };
    let err_trav = client
        .prepare_upload(&endpoint, &traversal_req, None)
        .await
        .unwrap_err();
    assert_eq!(err_trav.code, ErrorCode::PathTraversalRejected);

    // 7. Cancel endpoint notifies handler.on_cancel(session_id).
    client
        .cancel_session(&endpoint, &ok_with_pin.session_id)
        .await
        .unwrap();
    {
        let state = handler.state.lock().unwrap();
        assert!(state.cancelled_sessions.contains(&ok_with_pin.session_id));
    }

    // 8. Local cancellation during upload returns TransferCancelledLocal.
    let (_tx, rx) = watch::channel(true);
    let cancel_err = client
        .upload_file_stream(
            &endpoint,
            &ok_with_pin.session_id,
            "file-a",
            &ok_with_pin.files["file-a"],
            &file_a_path,
            Some(rx),
            |_, _| {},
        )
        .await
        .unwrap_err();
    assert_eq!(cancel_err.code, ErrorCode::TransferCancelledLocal);

    server.shutdown();
}

#[tokio::test]
async fn localsend_v2_full_e2e_over_http() {
    run_full_e2e_flow(false).await;
}

#[tokio::test]
async fn localsend_v2_full_e2e_over_https_with_self_signed_fingerprint() {
    run_full_e2e_flow(true).await;
}

#[tokio::test]
async fn localsend_server_handles_chunked_transfer_encoding_upload() {
    let tmp = TempDir::new().unwrap();
    let staging_dir = tmp.path().join("staging");
    fs::create_dir_all(&staging_dir).await.unwrap();

    let handler = Arc::new(TestLocalSendHandler::new("Chunked Receiver", staging_dir));
    let server = LocalSendServer::bind_http(
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
        "chunked-fp",
        Arc::clone(&handler) as Arc<dyn LocalSendServerHandler>,
    )
    .await
    .unwrap();

    let client = LocalSendClient::new();
    let endpoint = LocalSendEndpoint::new(
        "http",
        server.local_addr().ip().to_string(),
        server.local_addr().port(),
    )
    .unwrap();

    let req = PrepareUploadRequest {
        info: sender_info("http"),
        files: HashMap::from([(
            "c1".to_string(),
            LocalSendFileDto {
                id: "c1".to_string(),
                file_name: "streamed.txt".to_string(),
                size: 11,
                file_type: "text/plain".to_string(),
                sha256: None,
                preview: None,
                metadata: None,
            },
        )]),
    };
    let prep = client.prepare_upload(&endpoint, &req, None).await.unwrap();
    let token = &prep.files["c1"];

    // Send raw HTTP/1.1 Transfer-Encoding: chunked upload.
    let mut tcp = TcpStream::connect(server.local_addr()).await.unwrap();
    let raw_req = format!(
        "POST /api/localsend/v2/upload?sessionId={}&fileId=c1&token={} HTTP/1.1\r\n\
         Host: 127.0.0.1\r\n\
         Transfer-Encoding: chunked\r\n\
         Connection: close\r\n\
         \r\n\
         5\r\nhello\r\n\
         6\r\n world\r\n\
         0\r\n\r\n",
        prep.session_id, token
    );
    tcp.write_all(raw_req.as_bytes()).await.unwrap();
    tcp.flush().await.unwrap();

    let mut resp_bytes = Vec::new();
    tcp.read_to_end(&mut resp_bytes).await.unwrap();
    let resp_str = String::from_utf8_lossy(&resp_bytes);
    assert!(
        resp_str.starts_with("HTTP/1.1 200 OK"),
        "unexpected response: {resp_str}"
    );

    let staged_path = handler.state.lock().unwrap().uploaded_files["c1"].clone();
    assert_eq!(fs::read(&staged_path).await.unwrap(), b"hello world");

    server.shutdown();
}

#[tokio::test]
async fn localsend_discovery_mapping_and_multicast_lifecycle() {
    // 1. Verify datagram parsing + own fingerprint filtering + deduplication hygiene.
    let remote_ann = LocalSendAnnouncement {
        alias: "Studio iPad".to_string(),
        version: LOCALSEND_PROTOCOL_VERSION.to_string(),
        device_model: Some("iPadOS".to_string()),
        device_type: Some("mobile".to_string()),
        fingerprint: "remote-ipad-fp-777".to_string(),
        port: 53317,
        protocol: "https".to_string(),
        download: false,
        announce: true,
    };
    let bytes = serde_json::to_vec(&remote_ann).unwrap();
    let (peer, should_reply) = parse_announcement_datagram(
        &bytes,
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)),
        "local-mac-fp-111",
        1_700_000_000_000,
    )
    .unwrap();
    assert!(should_reply);

    let disc = to_discovered_endpoint(&peer);
    let registry = AdapterRegistry::new();
    let devices = deduplicate_devices(&[disc], &registry.list_states());
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].preferred_protocol, ProtocolKind::Localsend);
    assert_eq!(devices[0].trust_level, TrustLevel::Untrusted);
    assert_eq!(devices[0].public_key, None);
    assert_eq!(devices[0].key_fingerprint, None);

    // 2. Verify LocalSendMulticastDiscovery starts cleanly OR returns DiscoveryUnavailable gracefully.
    let mut cfg = LocalSendMulticastConfig::new(sender_info("https"));
    cfg.port = 0; // Ephemeral port to avoid conflicting with any local LocalSend app.
    cfg.multicast_loop = true;
    match LocalSendMulticastDiscovery::start(cfg).await {
        Ok((mut disc_svc, _rx)) => {
            assert_ne!(disc_svc.local_addr().port(), 0);
            disc_svc.set_discoverable(false);
            disc_svc.shutdown();
        }
        Err(err) => {
            assert_eq!(err.code, ErrorCode::DiscoveryUnavailable);
        }
    }
}
