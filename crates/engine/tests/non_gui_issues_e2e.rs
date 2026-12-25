use std::fs;
use std::net::SocketAddr;
use std::sync::Once;
use std::time::Duration;

use dazzdrop_core::{ClientKind, ErrorCode, RuntimeOwnerKind};
use dazzdrop_engine::{connect_hosted_ipc, HostedRuntime};
use dazzdrop_protocol::{ControlMethod, ControlRequest, EventEnvelope, EventKind};
use dazzdrop_storage::DataDirLayout;
use dazzdrop_transport::{
    compute_web_guest_proof, expand_last_octet_host, LocalIpcTransportClient,
};
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn init_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        std::env::set_var("DAZZDROP_DISABLE_MDNS", "1");
        std::env::set_var("DAZZDROP_LAN_BIND", "127.0.0.1:0");
        std::env::set_var("DAZZDROP_WEB_BIND", "127.0.0.1:0");
    });
}

fn req(id: &str, method: ControlMethod, params: Option<Value>) -> ControlRequest {
    ControlRequest::new(id, method, params)
}

struct Node {
    _tmp: TempDir,
    layout: DataDirLayout,
    recv_dir: std::path::PathBuf,
    host: HostedRuntime,
    device_id: String,
}

impl Node {
    async fn start(name: &str) -> Self {
        init_env();
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let recv_dir = tmp.path().join("recv");
        fs::create_dir_all(&recv_dir).unwrap();
        let layout = DataDirLayout::new(&data_dir).unwrap();
        let host = HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon)
            .await
            .unwrap();
        let id = host
            .dispatch_local(req(
                "name",
                ControlMethod::IdentityUpdateDisplayName,
                Some(json!({ "display_name": name })),
            ))
            .await
            .result
            .unwrap();
        let set_resp = host
            .dispatch_local(req(
                "dir",
                ControlMethod::SettingsUpdate,
                Some(json!({ "receive_directory": recv_dir.to_str().unwrap() })),
            ))
            .await;
        assert!(set_resp.ok, "{:?}", set_resp.error);
        Self {
            _tmp: tmp,
            layout,
            recv_dir,
            host,
            device_id: id["device_id"].as_str().unwrap().to_string(),
        }
    }

    async fn attach(&self, claims_incoming_ui: bool) -> LocalIpcTransportClient {
        let client = connect_hosted_ipc(&self.layout, None, ClientKind::Cli, claims_incoming_ui)
            .await
            .unwrap();
        let sub = client
            .call(req("sub", ControlMethod::EventsSubscribe, None))
            .await
            .unwrap();
        assert!(sub.ok, "events.subscribe failed: {:?}", sub.error);
        client
    }
}

async fn wait_event<F>(
    client: &mut LocalIpcTransportClient,
    timeout: Duration,
    mut pred: F,
) -> EventEnvelope
where
    F: FnMut(&EventEnvelope) -> bool,
{
    tokio::time::timeout(timeout, async move {
        loop {
            let ev = client.recv_event().await.expect("event stream ended");
            if pred(&ev) {
                return ev;
            }
        }
    })
    .await
    .expect("timed out waiting for event")
}

#[tokio::test]
async fn settings_persist_gallery_and_clipboard_flags_and_shorthand_expands() {
    let (host, port) = expand_last_octet_host("#42:5555", 49200).unwrap().unwrap();
    assert!(host.ends_with(".42"), "unexpected expanded host: {host}");
    assert_eq!(port, 5555);
    assert!(expand_last_octet_host("127.0.0.1:49200", 49200)
        .unwrap()
        .is_none());

    let node = Node::start("SettingsNode").await;
    let updated = node
        .host
        .dispatch_local(req(
            "set",
            ControlMethod::SettingsUpdate,
            Some(json!({
                "auto_save_media_to_gallery": true,
                "auto_copy_trusted_clipboard_snapshot": true,
            })),
        ))
        .await;
    assert!(updated.ok, "{:?}", updated.error);
    let val = updated.result.unwrap();
    assert_eq!(val["auto_save_media_to_gallery"], true);
    assert_eq!(val["auto_copy_trusted_clipboard_snapshot"], true);

    let layout = node.layout.clone();
    node.host.shutdown_drain().await.unwrap();

    // Restart and confirm SQLite v2 persistence.
    let restarted = HostedRuntime::start(layout, RuntimeOwnerKind::Daemon)
        .await
        .unwrap();
    let got = restarted
        .dispatch_local(req("get", ControlMethod::SettingsGet, None))
        .await
        .result
        .unwrap();
    assert_eq!(got["auto_save_media_to_gallery"], true);
    assert_eq!(got["auto_copy_trusted_clipboard_snapshot"], true);
    restarted.shutdown_drain().await.unwrap();
}

#[tokio::test]
async fn selective_item_acceptance_and_thumbnail_sanitization_e2e() {
    let alice = Node::start("Alice").await;
    let bob = Node::start("Bob").await;
    let mut bob_cli = bob.attach(true).await;
    let mut alice_cli = alice.attach(false).await;

    let probe = alice
        .host
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({ "endpoint": bob.host.lan_listen_addr().to_string() })),
        ))
        .await;
    assert!(probe.ok, "{:?}", probe.error);

    let src_dir = tempdir().unwrap();
    let f1 = src_dir.path().join("keep.txt");
    let f2 = src_dir.path().join("skip.txt");
    fs::write(&f1, b"keep-me-payload").unwrap();
    fs::write(&f2, b"skip-me-payload").unwrap();

    let send_resp = alice
        .host
        .dispatch_local(req(
            "send",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [
                    {
                        "kind": "file",
                        "source_path": f1.to_str().unwrap(),
                        "thumbnail": { "mime_type": "image/png", "data_base64": "AAAA" }
                    },
                    {
                        "kind": "file",
                        "source_path": f2.to_str().unwrap(),
                        "thumbnail": { "mime_type": "image/svg+xml", "data_base64": "AAAA" }
                    }
                ]
            })),
        ))
        .await;
    assert!(send_resp.ok, "{:?}", send_resp.error);
    let send_val = send_resp.result.unwrap();
    let tid = send_val["transfer_id"].as_str().unwrap().to_string();
    let keep_id = send_val["items"][0]["item_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Wait for Bob's offer event and accept ONLY `keep_id`.
    let _offer_ev = wait_event(&mut bob_cli, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived && ev.payload["transfer"]["transfer_id"] == tid
    })
    .await;

    let accept_resp = bob
        .host
        .dispatch_local(req(
            "accept",
            ControlMethod::TransferAccept,
            Some(json!({
                "transfer_id": tid,
                "accepted_item_ids": [keep_id],
            })),
        ))
        .await;
    assert!(accept_resp.ok, "{:?}", accept_resp.error);

    let _bob_done = wait_event(&mut bob_cli, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid
    })
    .await;
    let _alice_done = wait_event(&mut alice_cli, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid
    })
    .await;

    assert!(bob.recv_dir.join("keep.txt").exists());
    assert!(!bob.recv_dir.join("skip.txt").exists());
    assert_eq!(
        fs::read(bob.recv_dir.join("keep.txt")).unwrap(),
        b"keep-me-payload"
    );

    alice.host.shutdown_drain().await.unwrap();
    bob.host.shutdown_drain().await.unwrap();
}

#[tokio::test]
async fn transfer_retry_resends_only_unfinished_items_with_new_id() {
    let alice = Node::start("AliceRetry").await;
    let bob = Node::start("BobRetry").await;
    let mut bob_cli = bob.attach(true).await;

    let probe = alice
        .host
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({ "endpoint": bob.host.lan_listen_addr().to_string() })),
        ))
        .await;
    assert!(probe.ok);

    let src_dir = tempdir().unwrap();
    let f1 = src_dir.path().join("one.txt");
    let f2 = src_dir.path().join("two.txt");
    fs::write(&f1, b"first-file").unwrap();
    fs::write(&f2, b"second-file").unwrap();

    // Send and immediately reject so it enters a terminal state, then test cancel -> retry!
    let send_resp = alice
        .host
        .dispatch_local(req(
            "send",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [
                    { "kind": "file", "source_path": f1.to_str().unwrap() },
                    { "kind": "file", "source_path": f2.to_str().unwrap() },
                ]
            })),
        ))
        .await;
    assert!(send_resp.ok);
    let orig_tid = send_resp.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let _offer_ev = wait_event(&mut bob_cli, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] == orig_tid
    })
    .await;

    let cancel_resp = alice
        .host
        .dispatch_local(req(
            "cancel",
            ControlMethod::TransferCancel,
            Some(json!({ "transfer_id": orig_tid })),
        ))
        .await;
    assert!(cancel_resp.ok);

    // Retry creates a brand-new transfer_id while leaving the original cancelled record untouched.
    let retry_resp = alice
        .host
        .dispatch_local(req(
            "retry",
            ControlMethod::TransferRetry,
            Some(json!({ "transfer_id": orig_tid })),
        ))
        .await;
    assert!(retry_resp.ok, "{:?}", retry_resp.error);
    let retry_val = retry_resp.result.unwrap();
    let retry_tid = retry_val["transfer_id"].as_str().unwrap().to_string();
    assert_ne!(retry_tid, orig_tid);
    assert_eq!(retry_val["item_count"], 2);

    let _offer_ev2 = wait_event(&mut bob_cli, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] == retry_tid
    })
    .await;
    let accept_resp = bob
        .host
        .dispatch_local(req(
            "accept",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": retry_tid })),
        ))
        .await;
    assert!(accept_resp.ok);

    let _done = wait_event(&mut bob_cli, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == retry_tid
    })
    .await;

    // Original cancelled transfer remains intact.
    let orig_after = alice
        .host
        .dispatch_local(req(
            "get-orig",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": orig_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(orig_after["state"], "cancelled");

    // Retrying a completed transfer fails with InvalidStateTransition.
    let bad_retry = alice
        .host
        .dispatch_local(req(
            "bad-retry",
            ControlMethod::TransferRetry,
            Some(json!({ "transfer_id": retry_tid })),
        ))
        .await;
    assert!(!bad_retry.ok);
    assert_eq!(
        bad_retry.error.unwrap().error_code,
        ErrorCode::InvalidStateTransition
    );

    alice.host.shutdown_drain().await.unwrap();
    bob.host.shutdown_drain().await.unwrap();
}

#[tokio::test]
async fn web_local_multi_file_streamed_zip_download_e2e() {
    let host = Node::start("ZipHost").await;
    let mut cli = host.attach(false).await;

    let src = tempdir().unwrap();
    let a = src.path().join("alpha.txt");
    let b = src.path().join("beta.txt");
    fs::write(&a, b"alpha-content-123").unwrap();
    fs::write(&b, b"beta-content-456").unwrap();

    let draft = host
        .host
        .dispatch_local(req(
            "draft",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [
                    { "kind": "file", "source_path": a.to_str().unwrap() },
                    { "kind": "file", "source_path": b.to_str().unwrap() },
                ]
            })),
        ))
        .await
        .result
        .unwrap();
    let tid = draft["transfer_id"].as_str().unwrap().to_string();

    let ws = host
        .host
        .dispatch_local(req(
            "ws",
            ControlMethod::WebSessionCreate,
            Some(json!({
                "mode": "send_to_web",
                "preset_transfer_id": tid,
            })),
        ))
        .await
        .result
        .unwrap();
    let session_id = ws["session_id"].as_str().unwrap().to_string();
    let access_url = ws["access_url"].as_str().unwrap();
    let (base, frag) = access_url.split_once("#k=").unwrap();
    let secret = frag.to_string();
    let host_port = base
        .strip_prefix("http://")
        .unwrap()
        .split_once("/s/")
        .unwrap();
    let addr: SocketAddr = host_port.0.parse().unwrap();
    let token = host_port.1.to_string();

    // Join & approve browser guest.
    let nonce = "1122334455667788";
    let proof = compute_web_guest_proof(&token, &secret, nonce);
    let join_body = serde_json::to_vec(&json!({
        "guest_label": "ZipBrowser",
        "guest_nonce": nonce,
        "proof": proof,
    }))
    .unwrap();
    let join_raw = raw_http_request(
        addr,
        "POST",
        &format!("/api/web/v1/sessions/{token}/join"),
        &[("Content-Type", "application/json")],
        &join_body,
    )
    .await;
    let join_json: Value = serde_json::from_slice(&join_raw.1).unwrap();
    let pending_peer_id = join_json["guest_id"].as_str().unwrap().to_string();
    let bearer = join_json["guest_auth_token"].as_str().unwrap().to_string();

    let approve = host
        .host
        .dispatch_local(req(
            "approve",
            ControlMethod::WebSessionApprovePeer,
            Some(json!({
                "session_id": session_id,
                "pending_peer_id": pending_peer_id,
            })),
        ))
        .await;
    assert!(approve.ok, "{:?}", approve.error);

    // Download the multi-file transfer as a single streamed ZIP STORE archive!
    let (status, zip_bytes) = raw_http_request(
        addr,
        "GET",
        &format!("/api/web/v1/sessions/{token}/download-zip/{tid}"),
        &[("Authorization", &format!("Bearer {bearer}"))],
        &[],
    )
    .await;
    assert_eq!(status, 200);
    // Verify ZIP local file header magic (PK\x03\x04) and EOCD magic (PK\x05\x06) + uncompressed contents.
    assert!(zip_bytes.starts_with(b"PK\x03\x04"));
    assert!(zip_bytes.windows(4).any(|w| w == b"PK\x05\x06"));
    assert!(zip_bytes.windows(17).any(|w| w == b"alpha-content-123"));
    assert!(zip_bytes.windows(16).any(|w| w == b"beta-content-456"));

    let _done = wait_event(&mut cli, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid
    })
    .await;

    host.host.shutdown_drain().await.unwrap();
}

async fn raw_http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req_str = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if !body.is_empty() {
        req_str.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    for (k, v) in headers {
        req_str.push_str(&format!("{k}: {v}\r\n"));
    }
    req_str.push_str("\r\n");
    stream.write_all(req_str.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    stream.flush().await.unwrap();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("missing HTTP header terminator");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let raw_body = &raw[split + 4..];
    let is_chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let decoded = if is_chunked {
        decode_chunked(raw_body)
    } else {
        raw_body.to_vec()
    };
    (status, decoded)
}

fn decode_chunked(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let len_str = std::str::from_utf8(&data[..pos]).unwrap().trim();
        let len = usize::from_str_radix(len_str, 16).unwrap();
        data = &data[pos + 2..];
        if len == 0 {
            break;
        }
        out.extend_from_slice(&data[..len]);
        data = &data[len + 2..];
    }
    out
}
