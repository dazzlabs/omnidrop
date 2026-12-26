use std::collections::BTreeMap;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use dazzdrop_adapters::airdrop::{
    decode_bplist, encode_bplist, extract_cpio_gzip_stream, generate_airdrop_peer_id,
    write_odc_entry, AirDropAskDecision, AirDropAskFileEntry, AirDropAskItemEntry,
    AirDropAskRequest, AirDropAskResponse, AirDropClient, AirDropDiscoverRequest,
    AirDropDiscoverResponse, AirDropEndpoint, AirDropIncomingAsk, AirDropLocalInfo,
    AirDropOutgoingItem, AirDropProgress, AirDropServer, AirDropServerHandler, AirDropUploadSink,
    CpioArchiveWriter, CpioExtractLimits, AIRDROP_DEFAULT_FLAGS,
};
use dazzdrop_core::{CoreError, CoreResult, DeviceKind, ErrorCode, ItemKind};
use flate2::write::GzEncoder;
use flate2::Compression;
use tokio::sync::{watch, Mutex, Notify};

// -----------------------------------------------------------------------------
// In-memory test sink & server handler
// -----------------------------------------------------------------------------

#[derive(Debug, Default)]
struct RecordedReceiveState {
    directories: Vec<String>,
    files: BTreeMap<String, Vec<u8>>,
    completed_files: Vec<String>,
    text_items: Vec<(String, ItemKind, String)>,
    cancelled: bool,
    finished_results: Vec<(String, CoreResult<()>)>,
    asks: Vec<AirDropIncomingAsk>,
}

struct MemoryUploadSink {
    state: Arc<Mutex<RecordedReceiveState>>,
    fail_after_bytes: Option<(usize, ErrorCode)>,
    received_bytes: usize,
    chunk_delay: Option<Duration>,
    notify_on_first_chunk: Option<Arc<Notify>>,
}

impl MemoryUploadSink {
    fn new(state: Arc<Mutex<RecordedReceiveState>>) -> Self {
        Self {
            state,
            fail_after_bytes: None,
            received_bytes: 0,
            chunk_delay: None,
            notify_on_first_chunk: None,
        }
    }
}

#[async_trait]
impl AirDropUploadSink for MemoryUploadSink {
    async fn on_directory(&mut self, relative_path: &str) -> CoreResult<()> {
        let mut st = self.state.lock().await;
        st.directories.push(relative_path.to_string());
        Ok(())
    }

    async fn on_file_start(&mut self, relative_path: &str, _size_bytes: u64) -> CoreResult<()> {
        let mut st = self.state.lock().await;
        st.files.insert(relative_path.to_string(), Vec::new());
        Ok(())
    }

    async fn on_file_chunk(&mut self, relative_path: &str, chunk: &[u8]) -> CoreResult<()> {
        if let Some(ref notify) = self.notify_on_first_chunk {
            notify.notify_waiters();
        }
        if let Some(delay) = self.chunk_delay {
            tokio::time::sleep(delay).await;
        }
        self.received_bytes += chunk.len();
        if let Some((limit, code)) = self.fail_after_bytes {
            if self.received_bytes >= limit {
                return Err(CoreError::new(code, "simulated mid-upload sink abort"));
            }
        }
        let mut st = self.state.lock().await;
        st.files
            .entry(relative_path.to_string())
            .or_default()
            .extend_from_slice(chunk);
        Ok(())
    }

    async fn on_file_complete(&mut self, relative_path: &str) -> CoreResult<()> {
        let mut st = self.state.lock().await;
        st.completed_files.push(relative_path.to_string());
        Ok(())
    }

    async fn on_text_item(&mut self, name: &str, kind: ItemKind, text: String) -> CoreResult<()> {
        let mut st = self.state.lock().await;
        st.text_items.push((name.to_string(), kind, text));
        Ok(())
    }

    async fn on_cancel(&mut self) {
        let mut st = self.state.lock().await;
        st.cancelled = true;
    }
}

enum AskBehavior {
    Accept {
        limits: CpioExtractLimits,
        fail_after_bytes: Option<(usize, ErrorCode)>,
        chunk_delay: Option<Duration>,
        notify_on_first_chunk: Option<Arc<Notify>>,
    },
    Reject(ErrorCode),
}

struct TestAirDropHandler {
    local: AirDropLocalInfo,
    state: Arc<Mutex<RecordedReceiveState>>,
    behavior: Mutex<AskBehavior>,
    finished_notify: Arc<Notify>,
}

impl TestAirDropHandler {
    fn new(local: AirDropLocalInfo, behavior: AskBehavior) -> Self {
        Self {
            local,
            state: Arc::new(Mutex::new(RecordedReceiveState::default())),
            behavior: Mutex::new(behavior),
            finished_notify: Arc::new(Notify::new()),
        }
    }
}

#[async_trait]
impl AirDropServerHandler for TestAirDropHandler {
    async fn local_info(&self) -> AirDropLocalInfo {
        self.local.clone()
    }

    async fn on_ask(&self, ask: AirDropIncomingAsk) -> AirDropAskDecision {
        {
            let mut st = self.state.lock().await;
            st.asks.push(ask);
        }
        let guard = self.behavior.lock().await;
        match &*guard {
            AskBehavior::Accept {
                limits,
                fail_after_bytes,
                chunk_delay,
                notify_on_first_chunk,
            } => {
                let mut sink = MemoryUploadSink::new(Arc::clone(&self.state));
                sink.fail_after_bytes = *fail_after_bytes;
                sink.chunk_delay = *chunk_delay;
                sink.notify_on_first_chunk = notify_on_first_chunk.clone();
                AirDropAskDecision::Accept {
                    sink: Box::new(sink),
                    limits: *limits,
                }
            }
            AskBehavior::Reject(code) => AirDropAskDecision::Reject(*code),
        }
    }

    async fn on_upload_finished(&self, session_id: &str, result: CoreResult<()>) {
        let mut st = self.state.lock().await;
        st.finished_results.push((session_id.to_string(), result));
        drop(st);
        self.finished_notify.notify_waiters();
    }
}

fn receiver_info() -> AirDropLocalInfo {
    AirDropLocalInfo {
        peer_id: generate_airdrop_peer_id(),
        display_name: "Alice's MacBook Pro".to_string(),
        model_name: "MacBookPro18,3".to_string(),
        device_kind: DeviceKind::Desktop,
        flags: AIRDROP_DEFAULT_FLAGS,
    }
}

fn sender_info() -> AirDropLocalInfo {
    AirDropLocalInfo {
        peer_id: generate_airdrop_peer_id(),
        display_name: "Bob's iPhone".to_string(),
        model_name: "iPhone16,2".to_string(),
        device_kind: DeviceKind::Mobile,
        flags: AIRDROP_DEFAULT_FLAGS,
    }
}

fn loopback_ephemeral() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

/// Writes a raw crafted `newc` entry (bypassing `sanitize_relative_path`) for
/// negative security testing of `extract_cpio_gzip_stream`.
fn craft_raw_newc_gzip(entries: &[(u32, &str, &[u8])]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    for (idx, (mode, name, data)) in entries.iter().enumerate() {
        write_raw_newc_record(&mut gz, (idx + 1) as u32, *mode, name, data);
    }
    write_raw_newc_record(&mut gz, 0, 0, "TRAILER!!!", b"");
    gz.finish().unwrap()
}

fn write_raw_newc_record<W: Write>(w: &mut W, ino: u32, mode: u32, name: &str, data: &[u8]) {
    let namesize = name.len() + 1;
    let hdr = format!(
        "070701{ino:08x}{mode:08x}00000000000000000000000100000000{:08x}00000000000000000000000000000000{:08x}00000000",
        data.len(),
        namesize
    );
    w.write_all(hdr.as_bytes()).unwrap();
    w.write_all(name.as_bytes()).unwrap();
    w.write_all(&[0u8]).unwrap();
    let name_pad = (4 - ((110 + namesize) % 4)) % 4;
    if name_pad > 0 {
        w.write_all(&[0u8; 3][..name_pad]).unwrap();
    }
    w.write_all(data).unwrap();
    let data_pad = (4 - (data.len() % 4)) % 4;
    if data_pad > 0 {
        w.write_all(&[0u8; 3][..data_pad]).unwrap();
    }
}

// -----------------------------------------------------------------------------
// 1. Binary Plist round-trip & malformed bplist tests
// -----------------------------------------------------------------------------

#[test]
fn bplist_round_trip_and_malformed_input_error() {
    let disc_req = AirDropDiscoverRequest {
        sender_record_data: Some(vec![1, 2, 3, 4, 5]),
    };
    let disc_req_raw = encode_bplist(&disc_req).unwrap();
    assert!(disc_req_raw.starts_with(b"bplist00"));
    assert_eq!(
        decode_bplist::<AirDropDiscoverRequest>(&disc_req_raw).unwrap(),
        disc_req
    );

    let disc_resp = AirDropDiscoverResponse {
        receiver_computer_name: "Studio Mac".into(),
        receiver_model_name: "Mac14,13".into(),
        receiver_media_capabilities: Some(b"{\"Version\":1}".to_vec()),
        receiver_record_data: Some(vec![0xaa, 0xbb]),
    };
    let disc_resp_raw = encode_bplist(&disc_resp).unwrap();
    assert!(disc_resp_raw.starts_with(b"bplist00"));
    assert_eq!(
        decode_bplist::<AirDropDiscoverResponse>(&disc_resp_raw).unwrap(),
        disc_resp
    );

    let ask_req = AirDropAskRequest {
        sender_id: "001122334455".into(),
        sender_computer_name: "Bob's iPhone".into(),
        sender_model_name: "iPhone16,2".into(),
        bundle_id: Some("io.dazzlabs.dazzdrop".into()),
        convert_media_formats: false,
        files: vec![AirDropAskFileEntry {
            file_name: "docs/report.pdf".into(),
            file_type: "public.pdf".into(),
            file_bom_path: "./docs/report.pdf".into(),
            file_is_directory: false,
            convert_media_formats: false,
            file_size: Some(2048),
        }],
        items: vec![
            AirDropAskItemEntry {
                item_kind: ItemKind::Text,
                uti: "public.plain-text".into(),
                name: "Note".into(),
                inline_text: Some("Hello AirDrop 你好 🚀".into()),
            },
            AirDropAskItemEntry {
                item_kind: ItemKind::Link,
                uti: "public.url".into(),
                name: "Website".into(),
                inline_text: Some("https://dazzdrop.dazzlabs.io".into()),
            },
        ],
    };
    let ask_raw = encode_bplist(&ask_req).unwrap();
    assert!(ask_raw.starts_with(b"bplist00"));
    assert_eq!(
        decode_bplist::<AirDropAskRequest>(&ask_raw).unwrap(),
        ask_req
    );

    let ask_resp = AirDropAskResponse {
        receiver_computer_name: "Studio Mac".into(),
        receiver_model_name: "Mac14,13".into(),
    };
    let ask_resp_raw = encode_bplist(&ask_resp).unwrap();
    assert_eq!(
        decode_bplist::<AirDropAskResponse>(&ask_resp_raw).unwrap(),
        ask_resp
    );

    // Malformed bplist -> AdapterProtocolIncompatible
    let corrupt = decode_bplist::<AirDropAskRequest>(b"bplist00_corrupt_garbage").unwrap_err();
    assert_eq!(corrupt.code, ErrorCode::AdapterProtocolIncompatible);
}

// -----------------------------------------------------------------------------
// 2. CPIO-gzip round-trip (newc & odc) + path traversal / symlink / bomb tests
// -----------------------------------------------------------------------------

#[tokio::test]
async fn cpio_gzip_round_trip_newc_and_odc_multi_file_nested_dirs() {
    // Part A: `newc` (070701) via CpioArchiveWriter
    let mut writer = CpioArchiveWriter::new(Vec::new());
    writer.write_directory("project").unwrap();
    writer.write_directory("project/sub").unwrap();
    writer
        .write_file_bytes("project/readme.txt", b"hello airdrop world")
        .unwrap();
    let binary_blob: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    writer
        .write_file_bytes("project/sub/data.bin", &binary_blob)
        .unwrap();
    let gz_bytes = writer.finish().unwrap();

    let state = Arc::new(Mutex::new(RecordedReceiveState::default()));
    let mut sink = MemoryUploadSink::new(Arc::clone(&state));
    let entries = extract_cpio_gzip_stream(
        std::io::Cursor::new(gz_bytes),
        CpioExtractLimits::default(),
        &mut sink,
    )
    .await
    .unwrap();

    assert_eq!(entries.len(), 4);
    let st = state.lock().await;
    assert_eq!(st.directories, vec!["project", "project/sub"]);
    assert_eq!(
        st.files.get("project/readme.txt").unwrap(),
        b"hello airdrop world"
    );
    assert_eq!(st.files.get("project/sub/data.bin").unwrap(), &binary_blob);
    assert_eq!(
        st.completed_files,
        vec!["project/readme.txt", "project/sub/data.bin"]
    );
    drop(st);

    // Part B: `odc` (070707) archive (Apple libarchive style with leading `./` and `.` root)
    let mut odc_gz = GzEncoder::new(Vec::new(), Compression::default());
    write_odc_entry(&mut odc_gz, 1, 0o040755, ".", b"").unwrap();
    write_odc_entry(&mut odc_gz, 2, 0o040755, "./album/", b"").unwrap();
    write_odc_entry(
        &mut odc_gz,
        3,
        0o100644,
        "./album/photo.jpg",
        b"\xff\xd8\xff\xe0JPEG",
    )
    .unwrap();
    write_odc_entry(&mut odc_gz, 0, 0, "TRAILER!!!", b"").unwrap();
    let odc_bytes = odc_gz.finish().unwrap();

    let odc_state = Arc::new(Mutex::new(RecordedReceiveState::default()));
    let mut odc_sink = MemoryUploadSink::new(Arc::clone(&odc_state));
    let odc_entries = extract_cpio_gzip_stream(
        std::io::Cursor::new(odc_bytes),
        CpioExtractLimits::default(),
        &mut odc_sink,
    )
    .await
    .unwrap();
    assert_eq!(odc_entries.len(), 2);
    let odc_st = odc_state.lock().await;
    assert_eq!(odc_st.directories, vec!["album"]);
    assert_eq!(
        odc_st.files.get("album/photo.jpg").unwrap(),
        b"\xff\xd8\xff\xe0JPEG"
    );
}

#[tokio::test]
async fn cpio_gzip_rejects_traversal_symlink_special_node_and_gzip_bomb() {
    let state = Arc::new(Mutex::new(RecordedReceiveState::default()));

    // 1. Path traversal `../evil` -> PATH_TRAVERSAL_REJECTED
    let traversal_gz = craft_raw_newc_gzip(&[(0o100644, "../evil", b"pwned")]);
    let mut sink = MemoryUploadSink::new(Arc::clone(&state));
    let err = extract_cpio_gzip_stream(
        std::io::Cursor::new(traversal_gz),
        CpioExtractLimits::default(),
        &mut sink,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::PathTraversalRejected);

    // 2. Leading `./../evil` -> PATH_TRAVERSAL_REJECTED (strips only single `./`)
    let dot_traversal_gz = craft_raw_newc_gzip(&[(0o100644, "./../evil", b"pwned")]);
    let mut sink = MemoryUploadSink::new(Arc::clone(&state));
    let err = extract_cpio_gzip_stream(
        std::io::Cursor::new(dot_traversal_gz),
        CpioExtractLimits::default(),
        &mut sink,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::PathTraversalRejected);

    // 3. Symlink entry (`0o120777`) -> PATH_SYMLINK_REJECTED
    let symlink_gz = craft_raw_newc_gzip(&[(0o120777, "link.txt", b"/etc/passwd")]);
    let mut sink = MemoryUploadSink::new(Arc::clone(&state));
    let err = extract_cpio_gzip_stream(
        std::io::Cursor::new(symlink_gz),
        CpioExtractLimits::default(),
        &mut sink,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::PathSymlinkRejected);

    // 4. Special FIFO node (`0o010644`) -> PATH_INVALID_NAME
    let fifo_gz = craft_raw_newc_gzip(&[(0o010644, "pipe", b"")]);
    let mut sink = MemoryUploadSink::new(Arc::clone(&state));
    let err = extract_cpio_gzip_stream(
        std::io::Cursor::new(fifo_gz),
        CpioExtractLimits::default(),
        &mut sink,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::PathInvalidName);

    // 5. Gzip decompression / size bomb cap -> INTEGRITY_SIZE_MISMATCH
    let mut bomb_writer = CpioArchiveWriter::new(Vec::new());
    let zeros = vec![0u8; 4 * 1024 * 1024]; // 4 MiB of zeros compresses to ~4 KiB!
    bomb_writer.write_file_bytes("bomb.bin", &zeros).unwrap();
    let bomb_gz = bomb_writer.finish().unwrap();
    assert!(
        bomb_gz.len() < 16 * 1024,
        "4 MiB zeros should compress tightly to test gzip bomb defense"
    );

    let tight_limits = CpioExtractLimits {
        max_entries: 16,
        max_total_uncompressed_bytes: 256 * 1024,
        max_single_file_bytes: 128 * 1024,
    };
    let mut sink = MemoryUploadSink::new(Arc::clone(&state));
    let err = extract_cpio_gzip_stream(std::io::Cursor::new(bomb_gz), tight_limits, &mut sink)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::IntegritySizeMismatch);

    // 6. Entry count cap -> MANIFEST_LIMIT_EXCEEDED
    let mut many_writer = CpioArchiveWriter::new(Vec::new());
    for i in 0..5 {
        many_writer
            .write_file_bytes(&format!("f{i}.txt"), b"x")
            .unwrap();
    }
    let many_gz = many_writer.finish().unwrap();
    let mut sink = MemoryUploadSink::new(Arc::clone(&state));
    let err = extract_cpio_gzip_stream(
        std::io::Cursor::new(many_gz),
        CpioExtractLimits {
            max_entries: 3,
            max_total_uncompressed_bytes: 1024 * 1024,
            max_single_file_bytes: 1024 * 1024,
        },
        &mut sink,
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ManifestLimitExceeded);
}

// -----------------------------------------------------------------------------
// 3. Full HTTPS + HTTP AirDropServer <-> AirDropClient E2E tests
// -----------------------------------------------------------------------------

async fn run_full_e2e_transfer(use_https: bool) {
    let recv_local = receiver_info();
    let send_local = sender_info();

    let handler = Arc::new(TestAirDropHandler::new(
        recv_local.clone(),
        AskBehavior::Accept {
            limits: CpioExtractLimits::default(),
            fail_after_bytes: None,
            chunk_delay: None,
            notify_on_first_chunk: None,
        },
    ));

    let server = if use_https {
        AirDropServer::bind_https(loopback_ephemeral(), Arc::clone(&handler) as _).await
    } else {
        AirDropServer::bind_http(loopback_ephemeral(), Arc::clone(&handler) as _).await
    }
    .unwrap();

    assert_eq!(server.protocol(), if use_https { "https" } else { "http" });
    if use_https {
        assert_eq!(server.fingerprint().unwrap().len(), 64);
    } else {
        assert!(server.fingerprint().is_none());
    }

    let mut endpoint = AirDropEndpoint::new(
        server.protocol(),
        server.local_addr().ip().to_string(),
        server.local_addr().port(),
    )
    .unwrap();
    if let Some(fp) = server.fingerprint() {
        endpoint = endpoint.with_expected_fingerprint(fp);
    }

    let client = AirDropClient::new();

    // 1. /Discover
    let discovered = client.discover_peer(&endpoint, &send_local).await.unwrap();
    assert_eq!(discovered.peer_id, recv_local.peer_id);
    assert_eq!(discovered.display_name, recv_local.display_name);
    assert_eq!(discovered.model_name, recv_local.model_name);
    assert_eq!(discovered.device_kind, DeviceKind::Desktop);
    assert_eq!(discovered.flags, AIRDROP_DEFAULT_FLAGS);
    assert_eq!(discovered.protocol, server.protocol());
    if use_https {
        assert_eq!(discovered.fingerprint.as_deref(), server.fingerprint());

        // Verify wrong TLS fingerprint is strictly rejected with AuthHandshakeFailed
        let bad_ep = endpoint.clone().with_expected_fingerprint("0".repeat(64));
        let fp_err = client
            .discover_peer(&bad_ep, &send_local)
            .await
            .unwrap_err();
        assert_eq!(fp_err.code, ErrorCode::AuthHandshakeFailed);
    }

    // 2. Prepare temp files + nested directory on disk + UTF-8 text + URL
    let tmp = tempfile::tempdir().unwrap();
    let standalone_path = tmp.path().join("notes.txt");
    let standalone_bytes = b"Top-level standalone file content\n".to_vec();
    tokio::fs::write(&standalone_path, &standalone_bytes)
        .await
        .unwrap();

    let bundle_dir = tmp.path().join("trip_bundle");
    tokio::fs::create_dir_all(bundle_dir.join("photos/raw"))
        .await
        .unwrap();
    let nested_a: Vec<u8> = (0..180_000u32).map(|i| ((i * 31) % 256) as u8).collect();
    let nested_b = b"Nested caption UTF-8: \xe4\xbd\xa0\xe5\xa5\xbd".to_vec();
    tokio::fs::write(bundle_dir.join("photos/cover.jpg"), &nested_a)
        .await
        .unwrap();
    tokio::fs::write(bundle_dir.join("photos/raw/caption.txt"), &nested_b)
        .await
        .unwrap();

    let items = vec![
        AirDropOutgoingItem::file_from_path("i1", "notes.txt", "text/plain", standalone_path),
        AirDropOutgoingItem::directory_from_path("i2", "trip_bundle", bundle_dir),
        AirDropOutgoingItem::text("i3", "Quick Note", "Hello AirDrop — 跨设备传输!"),
        AirDropOutgoingItem::link("i4", "DazzDrop Site", "https://dazzdrop.dazzlabs.io"),
    ];

    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let mut progress_updates: Vec<AirDropProgress> = Vec::new();
    client
        .send_transfer(&endpoint, &send_local, items, cancel_rx, &mut |p| {
            progress_updates.push(p);
        })
        .await
        .unwrap();

    let expected_total = (standalone_bytes.len() + nested_a.len() + nested_b.len()) as u64;
    assert!(!progress_updates.is_empty());
    let last_progress = progress_updates.last().unwrap();
    assert_eq!(last_progress.bytes_transferred, expected_total);
    assert_eq!(last_progress.total_bytes, expected_total);
    assert_eq!(last_progress.total_files, 3);

    // Verify byte-for-byte server state
    let st = handler.state.lock().await;
    assert_eq!(st.asks.len(), 1);
    assert_eq!(st.asks[0].sender_id, send_local.peer_id);
    assert_eq!(st.asks[0].sender_name, send_local.display_name);
    assert!(!st.cancelled);
    assert_eq!(st.finished_results.len(), 1);
    assert!(st.finished_results[0].1.is_ok());

    assert_eq!(
        st.directories,
        vec![
            "trip_bundle",
            "trip_bundle/photos",
            "trip_bundle/photos/raw"
        ]
    );
    assert_eq!(st.files.get("notes.txt").unwrap(), &standalone_bytes);
    assert_eq!(
        st.files.get("trip_bundle/photos/cover.jpg").unwrap(),
        &nested_a
    );
    assert_eq!(
        st.files.get("trip_bundle/photos/raw/caption.txt").unwrap(),
        &nested_b
    );
    assert_eq!(
        st.text_items,
        vec![
            (
                "Quick Note".to_string(),
                ItemKind::Text,
                "Hello AirDrop — 跨设备传输!".to_string(),
            ),
            (
                "DazzDrop Site".to_string(),
                ItemKind::Link,
                "https://dazzdrop.dazzlabs.io".to_string(),
            ),
        ]
    );
    drop(st);

    server.shutdown();
}

#[tokio::test]
async fn e2e_https_discover_ask_and_upload_multi_file_dir_text_link() {
    run_full_e2e_transfer(true).await;
}

#[tokio::test]
async fn e2e_http_discover_ask_and_upload_multi_file_dir_text_link() {
    run_full_e2e_transfer(false).await;
}

#[tokio::test]
async fn e2e_receiver_rejections_map_401_and_403_cleanly() {
    for (reject_code, expected_client_code) in [
        (
            ErrorCode::TransferRejectedByUser,
            ErrorCode::TransferRejectedByUser,
        ),
        (
            ErrorCode::TransferRejectedByPolicy,
            ErrorCode::TransferRejectedByPolicy,
        ),
    ] {
        let handler = Arc::new(TestAirDropHandler::new(
            receiver_info(),
            AskBehavior::Reject(reject_code),
        ));
        let server = AirDropServer::bind_https(loopback_ephemeral(), Arc::clone(&handler) as _)
            .await
            .unwrap();
        let endpoint = AirDropEndpoint::new(
            "https",
            server.local_addr().ip().to_string(),
            server.local_addr().port(),
        )
        .unwrap()
        .with_expected_fingerprint(server.fingerprint().unwrap());

        let client = AirDropClient::new();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let err = client
            .send_transfer(
                &endpoint,
                &sender_info(),
                vec![AirDropOutgoingItem::file_bytes(
                    "f1",
                    "hello.txt",
                    "text/plain",
                    b"hello".to_vec(),
                )],
                cancel_rx,
                &mut |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, expected_client_code);
        server.shutdown();
    }
}

#[tokio::test]
async fn e2e_sender_mid_transfer_local_cancellation() {
    let first_chunk_seen = Arc::new(Notify::new());
    let handler = Arc::new(TestAirDropHandler::new(
        receiver_info(),
        AskBehavior::Accept {
            limits: CpioExtractLimits::default(),
            fail_after_bytes: None,
            chunk_delay: Some(Duration::from_millis(15)),
            notify_on_first_chunk: Some(Arc::clone(&first_chunk_seen)),
        },
    ));
    let server = AirDropServer::bind_https(loopback_ephemeral(), Arc::clone(&handler) as _)
        .await
        .unwrap();
    let endpoint = AirDropEndpoint::new(
        "https",
        server.local_addr().ip().to_string(),
        server.local_addr().port(),
    )
    .unwrap()
    .with_expected_fingerprint(server.fingerprint().unwrap());

    // Large incompressible pseudo-random payload so chunks stream across multiple writes.
    let mut payload = vec![0u8; 3 * 1024 * 1024];
    let mut lcg: u64 = 0x1234_5678_9abc_def0;
    for byte in &mut payload {
        lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1);
        *byte = (lcg >> 56) as u8;
    }

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_fired = Arc::new(AtomicBool::new(false));
    let cancel_fired_cb = Arc::clone(&cancel_fired);
    let chunks_sent = Arc::new(AtomicUsize::new(0));
    let chunks_sent_cb = Arc::clone(&chunks_sent);

    let client = AirDropClient::new();
    let send_err = client
        .send_transfer(
            &endpoint,
            &sender_info(),
            vec![AirDropOutgoingItem::file_bytes(
                "big",
                "big.bin",
                "application/octet-stream",
                payload,
            )],
            cancel_rx,
            &mut move |_progress| {
                let count = chunks_sent_cb.fetch_add(1, Ordering::SeqCst);
                if count >= 2 && !cancel_fired_cb.swap(true, Ordering::SeqCst) {
                    let _ = cancel_tx.send(true);
                }
            },
        )
        .await
        .unwrap_err();

    assert_eq!(send_err.code, ErrorCode::TransferCancelledLocal);

    // Wait briefly for server handler to observe disconnect & invoke on_cancel.
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            {
                let st = handler.state.lock().await;
                if st.cancelled && !st.finished_results.is_empty() {
                    break;
                }
            }
            handler.finished_notify.notified().await;
        }
    })
    .await;

    let st = handler.state.lock().await;
    assert!(st.cancelled, "server sink should receive on_cancel()");
    assert_eq!(st.finished_results.len(), 1);
    assert_eq!(
        st.finished_results[0].1.as_ref().unwrap_err().code,
        ErrorCode::TransferCancelledRemote
    );
    drop(st);

    server.shutdown();
}

#[tokio::test]
async fn e2e_receiver_mid_transfer_remote_cancellation() {
    let handler = Arc::new(TestAirDropHandler::new(
        receiver_info(),
        AskBehavior::Accept {
            limits: CpioExtractLimits::default(),
            fail_after_bytes: Some((64 * 1024, ErrorCode::TransferCancelledLocal)),
            chunk_delay: None,
            notify_on_first_chunk: None,
        },
    ));
    let server = AirDropServer::bind_http(loopback_ephemeral(), Arc::clone(&handler) as _)
        .await
        .unwrap();
    let endpoint = AirDropEndpoint::new(
        "http",
        server.local_addr().ip().to_string(),
        server.local_addr().port(),
    )
    .unwrap();

    // Incompressible payload > 64 KiB so the receiver cancels mid-upload.
    let mut payload = vec![0u8; 512 * 1024];
    let mut lcg: u64 = 0xfeed_face_cafe_babe;
    for byte in &mut payload {
        lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1);
        *byte = (lcg >> 56) as u8;
    }

    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let client = AirDropClient::new();
    let err = client
        .send_transfer(
            &endpoint,
            &sender_info(),
            vec![AirDropOutgoingItem::file_bytes(
                "big",
                "aborted.bin",
                "application/octet-stream",
                payload,
            )],
            cancel_rx,
            &mut |_| {},
        )
        .await
        .unwrap_err();

    assert_eq!(err.code, ErrorCode::TransferCancelledRemote);

    let st = handler.state.lock().await;
    assert!(st.cancelled);
    assert_eq!(st.finished_results.len(), 1);
    assert_eq!(
        st.finished_results[0].1.as_ref().unwrap_err().code,
        ErrorCode::TransferCancelledLocal
    );
    drop(st);

    server.shutdown();
}

#[tokio::test]
async fn e2e_separate_connection_ask_and_upload_correlates_by_peer_ip_fallback() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let handler = Arc::new(TestAirDropHandler::new(
        receiver_info(),
        AskBehavior::Accept {
            limits: CpioExtractLimits::default(),
            fail_after_bytes: None,
            chunk_delay: None,
            notify_on_first_chunk: None,
        },
    ));
    let server = AirDropServer::bind_http(loopback_ephemeral(), Arc::clone(&handler) as _)
        .await
        .unwrap();
    let addr = server.local_addr();

    // Connection 1: POST /Ask with Connection: close (no X-DazzDrop-Session reused on conn 2)
    let ask_req = AirDropAskRequest {
        sender_id: "112233445566".into(),
        sender_computer_name: "Apple Peer".into(),
        sender_model_name: "iPhone16,1".into(),
        bundle_id: None,
        convert_media_formats: false,
        files: vec![AirDropAskFileEntry {
            file_name: "hello.txt".into(),
            file_type: "public.plain-text".into(),
            file_bom_path: "./hello.txt".into(),
            file_is_directory: false,
            convert_media_formats: false,
            file_size: Some(11),
        }],
        items: vec![],
    };
    let ask_body = encode_bplist(&ask_req).unwrap();
    {
        let mut s1 = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST /Ask HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
            ask_body.len()
        );
        s1.write_all(req.as_bytes()).await.unwrap();
        s1.write_all(&ask_body).await.unwrap();
        s1.flush().await.unwrap();
        let mut resp = Vec::new();
        s1.read_to_end(&mut resp).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(
            resp_str.starts_with("HTTP/1.1 200 OK"),
            "unexpected /Ask response: {resp_str}"
        );
    }

    // Connection 2: POST /Upload without X-DazzDrop-Session header, relying on active peer IP fallback
    let mut cpio = CpioArchiveWriter::new(Vec::new());
    cpio.write_file_bytes("hello.txt", b"hello apple").unwrap();
    let gz_body = cpio.finish().unwrap();
    {
        let mut s2 = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST /Upload HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nExpect: 100-continue\r\nContent-Type: application/x-cpio\r\nContent-Length: {}\r\n\r\n",
            gz_body.len()
        );
        s2.write_all(req.as_bytes()).await.unwrap();
        s2.write_all(&gz_body).await.unwrap();
        s2.flush().await.unwrap();
        let mut resp = Vec::new();
        s2.read_to_end(&mut resp).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(
            resp_str.contains("100 Continue") && resp_str.contains("200 OK"),
            "unexpected /Upload response: {resp_str}"
        );
    }

    let st = handler.state.lock().await;
    assert_eq!(st.files.get("hello.txt").unwrap(), b"hello apple");
    assert_eq!(st.finished_results.len(), 1);
    assert!(st.finished_results[0].1.is_ok());
    drop(st);

    server.shutdown();
}

#[tokio::test]
async fn airdrop_mdns_advertises_clean_ipv4_and_refresh_browse_rediscovers_peer() {
    use dazzdrop_adapters::airdrop::{
        AirDropAdvertiseInfo, AirDropDiscoveryEvent, AirDropMdnsDiscovery, AIRDROP_DEFAULT_FLAGS,
    };

    let adv_info = AirDropAdvertiseInfo {
        display_name: "AirDrop Refresh Mac".to_string(),
        model_name: "DazzDropDesktop".to_string(),
        flags: AIRDROP_DEFAULT_FLAGS,
        port: 49161,
        protocol: "https".to_string(),
        fingerprint: Some("aabbccddeeff0011".to_string()),
    };
    let Ok((advertiser, _adv_rx)) =
        AirDropMdnsDiscovery::start("a1b2c3d4e5f1".to_string(), Some(adv_info))
    else {
        return;
    };
    let Ok((browser, mut browse_rx)) =
        AirDropMdnsDiscovery::start("f1e2d3c4b5a2".to_string(), None)
    else {
        advertiser.shutdown();
        return;
    };

    let first = tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(ev) = browse_rx.recv().await {
            if let AirDropDiscoveryEvent::PeerDiscovered(peer) = ev {
                if peer.peer_id == "a1b2c3d4e5f1" {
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
            .expect("AirDrop refresh_browse should succeed");

        let refreshed = tokio::time::timeout(Duration::from_secs(4), async {
            while let Some(ev) = browse_rx.recv().await {
                if let AirDropDiscoveryEvent::PeerDiscovered(peer) = ev {
                    if peer.peer_id == "a1b2c3d4e5f1" {
                        return Some(peer);
                    }
                }
            }
            None
        })
        .await
        .ok()
        .flatten();

        let refreshed_peer = refreshed.expect("AirDrop refresh_browse must re-discover live peer");
        assert_eq!(refreshed_peer.port, 49161);
        assert!(!dazzdrop_transport::is_loopback_link_local_v6(
            refreshed_peer.ip
        ));
    }

    browser.shutdown();
    advertiser.shutdown();
}
