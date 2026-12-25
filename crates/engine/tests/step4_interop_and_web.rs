use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Once;
use std::time::Duration;

use dazzdrop_core::{ClientKind, ErrorCode, RuntimeOwnerKind, WebSessionState};
use dazzdrop_engine::{HostedRuntime, HostedRuntimeOptions};
use dazzdrop_protocol::{ControlMethod, ControlRequest, EventEnvelope, EventKind};
use dazzdrop_storage::{DataDirLayout, SqliteStateStore, StateStore};
use dazzdrop_transport::compute_web_guest_proof;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

fn disable_mdns_for_isolated_tests() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        std::env::set_var("DAZZDROP_DISABLE_MDNS", "1");
    });
}

fn req(id: &str, method: ControlMethod, params: Option<Value>) -> ControlRequest {
    ControlRequest::new(id, method, params)
}

async fn start_test_host(
    root: &Path,
    name: &str,
) -> (HostedRuntime, DataDirLayout, std::path::PathBuf) {
    let data_dir = root.join(format!("{name}-data"));
    let recv_dir = root.join(format!("{name}-recv"));
    fs::create_dir_all(&recv_dir).unwrap();
    let layout = DataDirLayout::new(&data_dir).unwrap();
    let host = HostedRuntime::start_with_options(
        layout.clone(),
        RuntimeOwnerKind::Daemon,
        HostedRuntimeOptions {
            bind_ipc: false,
            default_receive_dir: Some(recv_dir.clone()),
            device_kind: dazzdrop_core::DeviceKind::Desktop,
        },
    )
    .await
    .unwrap();
    let set_name = host
        .dispatch_local(req(
            "name",
            ControlMethod::IdentityUpdateDisplayName,
            Some(json!({ "display_name": name })),
        ))
        .await;
    assert!(set_name.ok);
    (host, layout, recv_dir)
}

async fn subscribe_local(host: &HostedRuntime) -> (String, mpsc::UnboundedReceiver<EventEnvelope>) {
    let (sid, _info, mut rx) = host
        .attach_local_session(ClientKind::Desktop, true)
        .await
        .unwrap();
    let sub = host
        .dispatch_for_session(&sid, req("sub", ControlMethod::EventsSubscribe, None))
        .await;
    assert!(sub.ok);
    // Drain initial `runtime.snapshot`.
    let snap = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .expect("expected runtime.snapshot");
    assert_eq!(snap.event, EventKind::RuntimeSnapshot);
    (sid, rx)
}

async fn wait_for_event<F>(
    rx: &mut mpsc::UnboundedReceiver<EventEnvelope>,
    timeout: Duration,
    mut pred: F,
) -> EventEnvelope
where
    F: FnMut(&EventEnvelope) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for expected event");
        let ev = tokio::time::timeout(rem, rx.recv())
            .await
            .expect("timed out waiting for event")
            .expect("event stream closed unexpectedly");
        if pred(&ev) {
            return ev;
        }
    }
}

// -----------------------------------------------------------------------------
// Minimal HTTP/1.1 Test Client for Clientless `WebSession` (`web_local`)
// -----------------------------------------------------------------------------

struct HttpResp {
    status: u16,
    content_type: Option<String>,
    body: Vec<u8>,
}

async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResp {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    stream.flush().await.unwrap();

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).await.unwrap();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("HTTP status code")
        .parse()
        .unwrap();

    let mut content_type = None;
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let name = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if name == "content-type" {
                content_type = Some(val);
            } else if name == "content-length" {
                content_length = val.parse().ok();
            }
        }
    }

    let mut resp_body = Vec::new();
    if let Some(len) = content_length {
        resp_body.resize(len, 0);
        reader.read_exact(&mut resp_body).await.unwrap();
    } else {
        reader.read_to_end(&mut resp_body).await.unwrap();
    }

    HttpResp {
        status,
        content_type,
        body: resp_body,
    }
}

fn parse_web_access_url(access_url: &str) -> (SocketAddr, String, String) {
    let without_scheme = access_url
        .strip_prefix("http://")
        .expect("web_local access_url must use http://");
    let (authority_and_path, fragment) = without_scheme
        .split_once('#')
        .expect("access_url must contain #k= fragment");
    let secret = fragment
        .strip_prefix("k=")
        .expect("fragment must start with k=")
        .to_string();
    let (host_port, path) = authority_and_path
        .split_once('/')
        .expect("access_url must contain path");
    let token = path
        .strip_prefix("s/")
        .expect("path must start with s/")
        .to_string();
    let addr: SocketAddr = host_port.parse().expect("valid host:port");
    (addr, token, secret)
}

// -----------------------------------------------------------------------------
// 1. LocalSend v2 E2E Integration Tests (2 Real HostedRuntime Instances)
// -----------------------------------------------------------------------------

#[tokio::test]
async fn localsend_e2e_file_and_text_mandatory_confirmation_under_trusted_only() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();

    let (sender, _s_layout, _s_recv) = start_test_host(tmp.path(), "SenderHost").await;
    let (receiver, _r_layout, r_recv) = start_test_host(tmp.path(), "ReceiverHost").await;

    // Both runtimes automatically bound LocalSend servers (port 53317 fallback to :0).
    let r_ls_addr = receiver
        .localsend_listen_addr()
        .expect("receiver LocalSend server must be bound");
    let r_ls_proto = receiver
        .localsend_protocol()
        .expect("receiver LocalSend protocol must be set");
    assert!(r_ls_proto == "https" || r_ls_proto == "http");
    assert!(sender.localsend_listen_addr().is_some());

    // Set receiver policy to `trusted_only` — LocalSend MUST STILL require manual acceptance!
    let pol = receiver
        .dispatch_local(req(
            "pol",
            ControlMethod::SettingsUpdate,
            Some(json!({ "auto_accept_policy": "trusted_only" })),
        ))
        .await;
    assert!(pol.ok, "settings.update failed: {:?}", pol.error);

    let (_s_sid, mut s_events) = subscribe_local(&sender).await;
    let (_r_sid, mut r_events) = subscribe_local(&receiver).await;

    // Probe receiver's LocalSend endpoint via `discovery.probe_endpoint`.
    let probe_url = format!("{r_ls_proto}://127.0.0.1:{}", r_ls_addr.port());
    let probed = sender
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({ "endpoint": probe_url })),
        ))
        .await;
    assert!(probed.ok, "probe failed: {:?}", probed.error);
    let probed_dev = probed.result.unwrap();
    let peer_device_id = probed_dev["device_id"].as_str().unwrap().to_string();
    assert_eq!(probed_dev["preferred_protocol"], "localsend");
    assert_eq!(probed_dev["trust_level"], "untrusted");

    // Prepare file + UTF-8 text payload.
    let src_file = tmp.path().join("hello-localsend.bin");
    let file_bytes: Vec<u8> = (0..(150 * 1024))
        .map(|i| ((i * 17 + 5) % 251) as u8)
        .collect();
    fs::write(&src_file, &file_bytes).unwrap();
    let text_payload = "DazzDrop <-> LocalSend v2 UTF-8 text message 🌍!";

    // Send both file + text over `localsend`.
    let send_resp = sender
        .dispatch_local(req(
            "send",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "localsend",
                "items": [
                    { "kind": "file", "source_path": src_file.to_str().unwrap() },
                    { "kind": "text", "name": "greeting", "inline_text": text_payload }
                ]
            })),
        ))
        .await;
    assert!(
        send_resp.ok,
        "create_and_send failed: {:?}",
        send_resp.error
    );
    let sender_tid = send_resp.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Receiver MUST emit `transfer.offer_received` with `auto_accepted: false` and
    // `state: "waiting_acceptance"` (NEVER auto-accepting even under `trusted_only`!).
    let offer_ev = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    assert_eq!(offer_ev.payload["protocol"], "localsend");
    assert_eq!(offer_ev.payload["auto_accepted"], false);
    assert_eq!(offer_ev.payload["transfer"]["state"], "waiting_acceptance");
    let recv_tid = offer_ev.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Accept on receiver (single-winner arbitration).
    let acc = receiver
        .dispatch_local(req(
            "acc",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": recv_tid })),
        ))
        .await;
    assert!(acc.ok, "transfer.accept failed: {:?}", acc.error);

    // Second accept must fail with STALE_OPERATION_REJECTED.
    let stale_acc = receiver
        .dispatch_local(req(
            "acc-2",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": recv_tid })),
        ))
        .await;
    assert!(!stale_acc.ok);
    assert_eq!(
        stale_acc.error.unwrap().error_code,
        ErrorCode::StaleOperationRejected
    );

    // Wait for `transfer.completed` on BOTH receiver and sender!
    let recv_done = wait_for_event(&mut r_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == recv_tid
    })
    .await;
    let send_done = wait_for_event(&mut s_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == sender_tid
    })
    .await;
    assert_eq!(send_done.payload["protocol"], "localsend");

    // Verify file committed atomically byte-for-byte and UTF-8 text delivered intact!
    let committed_path = r_recv.join("hello-localsend.bin");
    assert_eq!(fs::read(&committed_path).unwrap(), file_bytes);

    let recv_items = recv_done.payload["items"].as_array().unwrap();
    let text_item = recv_items
        .iter()
        .find(|it| it["kind"] == "text")
        .expect("expected received text item");
    assert_eq!(text_item["inline_text"], text_payload);

    // No TrustRecord should ever be created for LocalSend!
    let trusts = receiver
        .dispatch_local(req("tl", ControlMethod::TrustList, None))
        .await
        .result
        .unwrap();
    assert_eq!(trusts, json!([]));

    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();
}

#[tokio::test]
async fn localsend_e2e_pin_protection_directory_rejection_and_disable_cleanup() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();

    let (sender, _s_layout, _s_recv) = start_test_host(tmp.path(), "PinSender").await;
    let (receiver, _r_layout, r_recv) = start_test_host(tmp.path(), "PinReceiver").await;

    let r_ls_addr = receiver.localsend_listen_addr().unwrap();
    let r_ls_proto = receiver.localsend_protocol().unwrap();

    // Configure write-only LocalSend PIN on receiver.
    let pin_set = receiver
        .dispatch_local(req(
            "set-pin",
            ControlMethod::SettingsUpdate,
            Some(json!({
                "protocol_configs": [
                    { "protocol": "localsend", "enabled": true, "require_pin": true, "pin": "482910" }
                ]
            })),
        ))
        .await;
    assert!(pin_set.ok, "setting pin failed: {:?}", pin_set.error);

    let (_r_sid, mut r_events) = subscribe_local(&receiver).await;
    let (_s_sid, mut s_events) = subscribe_local(&sender).await;

    // Probe receiver via explicit protocol = "localsend".
    let probed = sender
        .dispatch_local(req(
            "probe-ls",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "protocol": "localsend",
                "endpoint": format!("{r_ls_proto}://127.0.0.1:{}", r_ls_addr.port())
            })),
        ))
        .await;
    assert!(probed.ok, "probe failed: {:?}", probed.error);
    let peer_id = probed.result.unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Sending a directory over LocalSend MUST fail with ADAPTER_CAPABILITY_UNSUPPORTED
    //    while preserving the draft intact!
    let dir_src = tmp.path().join("my-folder");
    fs::create_dir_all(&dir_src).unwrap();
    fs::write(dir_src.join("inside.txt"), b"nested").unwrap();

    let dir_draft = sender
        .dispatch_local(req(
            "draft-dir",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "directory", "source_path": dir_src.to_str().unwrap() }]
            })),
        ))
        .await
        .result
        .unwrap();
    let dir_tid = dir_draft["transfer_id"].as_str().unwrap().to_string();

    let dir_submit = sender
        .dispatch_local(req(
            "submit-dir",
            ControlMethod::TransferSubmitDraft,
            Some(json!({
                "transfer_id": dir_tid,
                "target": { "peer_device_id": peer_id },
                "protocol": "localsend"
            })),
        ))
        .await;
    assert!(!dir_submit.ok);
    assert_eq!(
        dir_submit.error.unwrap().error_code,
        ErrorCode::AdapterCapabilityUnsupported
    );
    // Draft must still be intact!
    let dir_after = sender
        .dispatch_local(req(
            "get-dir",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": dir_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(dir_after["state"], "draft");

    // 2. PIN protection flow using `transfer.create_draft` + `transfer.submit_draft`.
    let src_file = tmp.path().join("secret-report.txt");
    let secret_bytes = b"Confidential PIN-protected LocalSend v2 payload!\n".to_vec();
    fs::write(&src_file, &secret_bytes).unwrap();

    let draft_resp = sender
        .dispatch_local(req(
            "draft-pin",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "file", "source_path": src_file.to_str().unwrap() }]
            })),
        ))
        .await
        .result
        .unwrap();
    let pin_tid = draft_resp["transfer_id"].as_str().unwrap().to_string();

    // Missing PIN -> synchronous ADAPTER_PIN_REQUIRED, draft preserved!
    let no_pin = sender
        .dispatch_local(req(
            "submit-no-pin",
            ControlMethod::TransferSubmitDraft,
            Some(json!({
                "transfer_id": pin_tid,
                "target": { "peer_device_id": peer_id },
                "protocol": "localsend"
            })),
        ))
        .await;
    assert!(!no_pin.ok);
    assert_eq!(
        no_pin.error.unwrap().error_code,
        ErrorCode::AdapterPinRequired
    );
    let still_draft = sender
        .dispatch_local(req(
            "get-draft-1",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": pin_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(still_draft["state"], "draft");

    // Wrong PIN -> synchronous ADAPTER_PIN_INVALID, draft preserved!
    let bad_pin = sender
        .dispatch_local(req(
            "submit-bad-pin",
            ControlMethod::TransferSubmitDraft,
            Some(json!({
                "transfer_id": pin_tid,
                "target": { "peer_device_id": peer_id },
                "protocol": "localsend",
                "verification_pin": "000000"
            })),
        ))
        .await;
    assert!(!bad_pin.ok);
    assert_eq!(
        bad_pin.error.unwrap().error_code,
        ErrorCode::AdapterPinInvalid
    );
    let still_draft2 = sender
        .dispatch_local(req(
            "get-draft-2",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": pin_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(still_draft2["state"], "draft");

    // Valid PIN -> succeeds byte-for-byte after receiver accepts!
    let good_pin = sender
        .dispatch_local(req(
            "submit-good-pin",
            ControlMethod::TransferSubmitDraft,
            Some(json!({
                "transfer_id": pin_tid,
                "target": { "peer_device_id": peer_id },
                "protocol": "localsend",
                "verification_pin": "482910"
            })),
        ))
        .await;
    assert!(good_pin.ok, "valid PIN submit failed: {:?}", good_pin.error);

    let offer_ev = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    let recv_tid = offer_ev.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let acc = receiver
        .dispatch_local(req(
            "acc-pin",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": recv_tid })),
        ))
        .await;
    assert!(acc.ok);

    let _ = wait_for_event(&mut r_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == recv_tid
    })
    .await;
    let _ = wait_for_event(&mut s_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == pin_tid
    })
    .await;
    assert_eq!(
        fs::read(r_recv.join("secret-report.txt")).unwrap(),
        secret_bytes
    );

    // 3. Disabling `localsend` cancels active transfer (`TRANSFER_CANCELLED_LOCAL`)
    //    and prunes `localsend` endpoints!
    let send_active = sender
        .dispatch_local(req(
            "send-active",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_id },
                "protocol": "localsend",
                "verification_pin": "482910",
                "items": [{ "kind": "file", "source_path": src_file.to_str().unwrap() }]
            })),
        ))
        .await;
    assert!(send_active.ok);
    let active_sender_tid = send_active.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Wait until receiver has created the incoming `waiting_acceptance` offer.
    let offer2 = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    let active_recv_tid = offer2.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Disable `localsend` on sender -> cancels active outgoing transfer & prunes peer endpoint!
    let dis_sender = sender
        .dispatch_local(req(
            "dis-s",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "localsend", "enabled": false })),
        ))
        .await;
    assert!(dis_sender.ok);
    assert!(sender.localsend_listen_addr().is_none());
    assert!(sender.localsend_protocol().is_none());

    let sender_tr_after = sender
        .dispatch_local(req(
            "get-cancelled-s",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": active_sender_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(sender_tr_after["state"], "cancelled");
    assert_eq!(sender_tr_after["error_code"], "TRANSFER_CANCELLED_LOCAL");

    let devices_after = sender
        .dispatch_local(req("list-dev", ControlMethod::DiscoveryListDevices, None))
        .await
        .result
        .unwrap();
    assert_eq!(
        devices_after.as_array().unwrap().len(),
        0,
        "localsend endpoints must be pruned when adapter is disabled"
    );

    // Disable `localsend` on receiver -> cancels active incoming transfer (`TRANSFER_CANCELLED_LOCAL`)!
    let dis_recv = receiver
        .dispatch_local(req(
            "dis-r",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "localsend", "enabled": false })),
        ))
        .await;
    assert!(dis_recv.ok);
    assert!(receiver.localsend_listen_addr().is_none());

    let recv_tr_after = receiver
        .dispatch_local(req(
            "get-cancelled-r",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": active_recv_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(recv_tr_after["state"], "cancelled");
    assert_eq!(recv_tr_after["error_code"], "TRANSFER_CANCELLED_LOCAL");

    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();
}

// -----------------------------------------------------------------------------
// 2. Clientless `WebSession` (`web_local`) E2E Integration Tests
// -----------------------------------------------------------------------------

#[tokio::test]
async fn web_session_e2e_bidirectional_preset_download_upload_and_disconnect_audit() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();

    let (host, layout, recv_dir) = start_test_host(tmp.path(), "WebHost").await;
    assert!(host.web_listen_addr().is_some());

    // Set host `auto_accept_policy = never_receive` — approved WebSession guest uploads
    // MUST STILL be permitted (entering `waiting_acceptance`, NEVER auto-accepted)!
    let set_pol = host
        .dispatch_local(req(
            "pol-never",
            ControlMethod::SettingsUpdate,
            Some(json!({ "auto_accept_policy": "never_receive" })),
        ))
        .await;
    assert!(set_pol.ok);

    let (_sid, mut events) = subscribe_local(&host).await;

    // 1. Create a preset draft with a file to share with the browser guest.
    let preset_file = tmp.path().join("preset-guide.bin");
    let preset_bytes: Vec<u8> = (0..(96 * 1024))
        .map(|i| ((i * 29 + 3) % 251) as u8)
        .collect();
    fs::write(&preset_file, &preset_bytes).unwrap();

    let draft = host
        .dispatch_local(req(
            "draft-ws",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "file", "source_path": preset_file.to_str().unwrap() }]
            })),
        ))
        .await
        .result
        .unwrap();
    let preset_tid = draft["transfer_id"].as_str().unwrap().to_string();
    let preset_item_id = draft["items"][0]["item_id"].as_str().unwrap().to_string();

    // 2. `web_session.create` (`bidirectional` + `preset_transfer_id`).
    let create_resp = host
        .dispatch_local(req(
            "ws-create",
            ControlMethod::WebSessionCreate,
            Some(json!({
                "mode": "bidirectional",
                "preset_transfer_id": preset_tid,
                "ttl_seconds": 120
            })),
        ))
        .await;
    assert!(
        create_resp.ok,
        "web_session.create failed: {:?}",
        create_resp.error
    );
    let ws = create_resp.result.unwrap();
    let session_id = ws["session_id"].as_str().unwrap().to_string();
    assert_eq!(ws["state"], "active");
    assert_eq!(ws["channel"], "web_local");
    assert_eq!(ws["pairing_code"].as_str().unwrap().len(), 6);
    assert_eq!(ws["preset_transfer_id"], preset_tid);

    let access_url = ws["access_url"].as_str().unwrap();
    let (web_addr, session_token, session_secret) = parse_web_access_url(access_url);
    let connect_addr = SocketAddr::from(([127, 0, 0, 1], web_addr.port()));

    // 3. `GET /s/<token>` returns the embedded Variant D Emerald Teal HTML page!
    let html_resp = http_request(
        connect_addr,
        "GET",
        &format!("/s/{session_token}"),
        &[],
        b"",
    )
    .await;
    assert_eq!(html_resp.status, 200);
    assert!(html_resp
        .content_type
        .as_deref()
        .unwrap_or("")
        .contains("text/html"));
    let html_body = String::from_utf8_lossy(&html_resp.body);
    assert!(html_body.to_ascii_lowercase().contains("<!doctype html>"));
    assert!(html_body.contains("DazzDrop"));

    // 4. `POST /join` with invalid proof fails 401 (`WEB_SESSION_TOKEN_INVALID`).
    let bad_join_body = serde_json::to_vec(&json!({
        "guest_label": "Intruder Browser",
        "guest_nonce": "nonce-bad",
        "proof": "0".repeat(64)
    }))
    .unwrap();
    let bad_join = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/join"),
        &[("Content-Type", "application/json")],
        &bad_join_body,
    )
    .await;
    assert_eq!(bad_join.status, 401);

    // 5. `POST /join` with valid SHA-256 proof succeeds and emits `web_session.updated` with `pending_peer`.
    let guest_nonce = "a1b2c3d4e5f60718";
    let proof = compute_web_guest_proof(&session_token, &session_secret, guest_nonce);
    let join_body = serde_json::to_vec(&json!({
        "guest_label": "Safari Guest",
        "guest_nonce": guest_nonce,
        "proof": proof
    }))
    .unwrap();
    let join_resp = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/join"),
        &[("Content-Type", "application/json")],
        &join_body,
    )
    .await;
    assert_eq!(join_resp.status, 200);
    let join_json: Value = serde_json::from_slice(&join_resp.body).unwrap();
    let pending_peer_id = join_json["guest_id"].as_str().unwrap().to_string();
    let guest_auth_token = join_json["guest_auth_token"].as_str().unwrap().to_string();
    assert_eq!(join_json["state"], "active");

    let pending_ev = wait_for_event(&mut events, Duration::from_secs(3), |ev| {
        ev.event == EventKind::WebSessionUpdated
            && ev.payload.get("pending_peer").is_some_and(|p| !p.is_null())
    })
    .await;
    assert_eq!(
        pending_ev.payload["pending_peer"]["pending_peer_id"],
        pending_peer_id
    );

    // Unapproved guest cannot offer yet -> 403 (`WEB_SESSION_NOT_APPROVED`).
    let auth_header = format!("Bearer {guest_auth_token}");
    let early_offer_body = serde_json::to_vec(&json!({
        "items": [{
            "item_id": "up-0",
            "kind": "file",
            "name": "early.txt",
            "relative_path": "early.txt",
            "size_bytes": 4
        }]
    }))
    .unwrap();
    let early_offer = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/offer"),
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &auth_header),
        ],
        &early_offer_body,
    )
    .await;
    assert_eq!(early_offer.status, 403);

    // 6. Host approves guest via `web_session.approve_peer` (`active -> paired`).
    let approve_resp = host
        .dispatch_local(req(
            "ws-approve",
            ControlMethod::WebSessionApprovePeer,
            Some(json!({
                "session_id": session_id,
                "pending_peer_id": pending_peer_id
            })),
        ))
        .await;
    assert!(
        approve_resp.ok,
        "web_session.approve_peer failed: {:?}",
        approve_resp.error
    );
    assert_eq!(approve_resp.result.unwrap()["state"], "paired");

    // Verify ZERO TrustRecords created for `web_guest`!
    let trusts = host
        .dispatch_local(req("tl-ws", ControlMethod::TrustList, None))
        .await
        .result
        .unwrap();
    assert_eq!(trusts, json!([]));

    // 7. Guest lists transfers and downloads the preset file byte-for-byte!
    let list_resp = http_request(
        connect_addr,
        "GET",
        &format!("/api/web/v1/sessions/{session_token}/transfers"),
        &[("Authorization", &auth_header)],
        b"",
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let transfers_json: Value = serde_json::from_slice(&list_resp.body).unwrap();
    assert_eq!(transfers_json.as_array().unwrap().len(), 1);
    assert_eq!(transfers_json[0]["transfer_id"], preset_tid);

    let dl_resp = http_request(
        connect_addr,
        "GET",
        &format!("/api/web/v1/sessions/{session_token}/download/{preset_tid}/{preset_item_id}"),
        &[("Authorization", &auth_header)],
        b"",
    )
    .await;
    assert_eq!(dl_resp.status, 200);
    assert_eq!(dl_resp.body, preset_bytes);

    let preset_after = host
        .dispatch_local(req(
            "get-preset",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": preset_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(preset_after["state"], "completed");

    // 8. Guest uploads a new file while host has `auto_accept_policy == never_receive`!
    let upload_bytes: Vec<u8> = (0..(80 * 1024))
        .map(|i| ((i * 13 + 7) % 251) as u8)
        .collect();
    let offer_body = serde_json::to_vec(&json!({
        "items": [{
            "item_id": "guest-item-1",
            "kind": "file",
            "name": "browser-upload.bin",
            "relative_path": "nested/browser-upload.bin",
            "size_bytes": upload_bytes.len(),
            "mime_type": "application/octet-stream"
        }]
    }))
    .unwrap();
    let offer_resp = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/offer"),
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &auth_header),
        ],
        &offer_body,
    )
    .await;
    assert_eq!(offer_resp.status, 200);
    let offer_summary: Value = serde_json::from_slice(&offer_resp.body).unwrap();
    let upload_tid = offer_summary["transfer_id"].as_str().unwrap().to_string();
    assert_eq!(offer_summary["state"], "waiting_acceptance");

    let offer_ev = wait_for_event(&mut events, Duration::from_secs(3), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] == upload_tid
    })
    .await;
    assert_eq!(offer_ev.payload["protocol"], "dazzdrop");
    assert_eq!(offer_ev.payload["channel"], "web_local");
    assert_eq!(offer_ev.payload["auto_accepted"], false);

    // Host explicitly calls `transfer.accept`.
    let acc_resp = host
        .dispatch_local(req(
            "acc-web",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": upload_tid })),
        ))
        .await;
    assert!(
        acc_resp.ok,
        "web transfer.accept failed: {:?}",
        acc_resp.error
    );

    // Guest streams file body to `/upload/<transfer_id>/<item_id>`.
    let up_resp = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/upload/{upload_tid}/guest-item-1"),
        &[
            ("Content-Type", "application/octet-stream"),
            ("Authorization", &auth_header),
        ],
        &upload_bytes,
    )
    .await;
    assert_eq!(up_resp.status, 200);
    let up_summary: Value = serde_json::from_slice(&up_resp.body).unwrap();
    assert_eq!(up_summary["state"], "completed");

    // Verify atomic commit on disk byte-for-byte!
    let committed_upload = recv_dir.join("nested").join("browser-upload.bin");
    assert_eq!(fs::read(&committed_upload).unwrap(), upload_bytes);

    let _ = wait_for_event(&mut events, Duration::from_secs(3), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == upload_tid
    })
    .await;

    // 9. `POST /disconnect` transitions `paired -> closed` and updates `web_session_audit` in `db.sqlite3`!
    let disc_resp = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/disconnect"),
        &[("Authorization", &auth_header)],
        b"",
    )
    .await;
    assert_eq!(disc_resp.status, 200);

    let closed_ev = wait_for_event(&mut events, Duration::from_secs(3), |ev| {
        ev.event == EventKind::WebSessionUpdated
            && ev.payload["web_session"]["session_id"] == session_id
            && ev.payload["web_session"]["state"] == "closed"
    })
    .await;
    assert!(closed_ev.payload["web_session"]["closed_at"].is_u64());

    host.shutdown_drain().await.unwrap();
    drop(host);

    // Inspect `web_session_audit` directly in `db.sqlite3`!
    let store = SqliteStateStore::open_in_data_dir(&layout).unwrap();
    let audit = store
        .get_web_session_audit(&session_id)
        .await
        .unwrap()
        .expect("web_session_audit record must exist in db.sqlite3");
    assert_eq!(audit.state, WebSessionState::Closed);
    assert!(audit.closed_at.is_some());
    assert_eq!(
        audit.paired_guest_id.as_deref(),
        Some(pending_peer_id.as_str())
    );
}

#[tokio::test]
async fn web_session_close_while_active_detaches_preset_draft_intact() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();

    let (host, layout, _recv_dir) = start_test_host(tmp.path(), "DraftPreserveHost").await;

    let draft_resp = host
        .dispatch_local(req(
            "draft-1",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "text", "inline_text": "keep this draft safe" }]
            })),
        ))
        .await
        .result
        .unwrap();
    let draft_tid = draft_resp["transfer_id"].as_str().unwrap().to_string();

    let ws_resp = host
        .dispatch_local(req(
            "ws-1",
            ControlMethod::WebSessionCreate,
            Some(json!({
                "mode": "send_to_web",
                "preset_transfer_id": draft_tid,
                "ttl_seconds": 60
            })),
        ))
        .await;
    assert!(ws_resp.ok, "web_session.create failed: {:?}", ws_resp.error);
    let session_id = ws_resp.result.unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Verify transfer is bound to `session_id` while `active`.
    let bound_tr = host
        .dispatch_local(req(
            "get-bound",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": draft_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(bound_tr["state"], "draft");
    assert_eq!(bound_tr["web_session_id"], session_id);

    // Close the `active` WebSession via `web_session.close`.
    let close_resp = host
        .dispatch_local(req(
            "ws-close",
            ControlMethod::WebSessionClose,
            Some(json!({ "session_id": session_id })),
        ))
        .await;
    assert!(close_resp.ok);
    assert_eq!(close_resp.result.unwrap()["state"], "closed");

    // Closing is idempotent.
    let close_again = host
        .dispatch_local(req(
            "ws-close-2",
            ControlMethod::WebSessionClose,
            Some(json!({ "session_id": session_id })),
        ))
        .await;
    assert!(close_again.ok);
    assert_eq!(close_again.result.unwrap()["state"], "closed");

    // `web_session.list` excludes closed by default and includes when `include_closed = true`.
    let active_list = host
        .dispatch_local(req("ws-list-1", ControlMethod::WebSessionList, None))
        .await
        .result
        .unwrap();
    assert_eq!(active_list.as_array().unwrap().len(), 0);

    let all_list = host
        .dispatch_local(req(
            "ws-list-2",
            ControlMethod::WebSessionList,
            Some(json!({ "include_closed": true })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(all_list.as_array().unwrap().len(), 1);

    // Preset draft MUST be detached (`web_session_id == null`) and STILL in `draft` state intact!
    let detached_tr = host
        .dispatch_local(req(
            "get-detached",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": draft_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(detached_tr["state"], "draft");
    assert!(detached_tr.get("web_session_id").is_none());

    host.shutdown_drain().await.unwrap();
    drop(host);

    let store = SqliteStateStore::open_in_data_dir(&layout).unwrap();
    let audit = store
        .get_web_session_audit(&session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(audit.state, WebSessionState::Closed);
}

#[tokio::test]
async fn localsend_e2e_auto_creates_missing_receive_directory_and_handles_unicode_and_text_only() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();

    let (sender, _s_layout, _s_recv) = start_test_host(tmp.path(), "MissingDirSender").await;

    // Configure receiver with a nested `default_receive_dir` that does NOT exist yet on disk.
    let recv_data_dir = tmp.path().join("MissingDirReceiver-data");
    let missing_recv_dir = tmp.path().join("missing").join("nested").join("DazzDrop");
    assert!(!missing_recv_dir.exists());

    let receiver = HostedRuntime::start_with_options(
        DataDirLayout::new(&recv_data_dir).unwrap(),
        RuntimeOwnerKind::Daemon,
        HostedRuntimeOptions {
            bind_ipc: false,
            default_receive_dir: Some(missing_recv_dir.clone()),
            device_kind: dazzdrop_core::DeviceKind::Desktop,
        },
    )
    .await
    .unwrap();

    // Directory is still not created eagerly until an incoming transfer actually uses it.
    assert!(!missing_recv_dir.exists());

    let r_ls_addr = receiver
        .localsend_listen_addr()
        .expect("receiver LocalSend server must be bound");
    let r_ls_proto = receiver
        .localsend_protocol()
        .expect("receiver LocalSend protocol must be set");

    let (_s_sid, mut s_events) = subscribe_local(&sender).await;
    let (_r_sid, mut r_events) = subscribe_local(&receiver).await;

    let probe_url = format!("{r_ls_proto}://127.0.0.1:{}", r_ls_addr.port());
    let probed = sender
        .dispatch_local(req(
            "probe-missing",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({ "endpoint": probe_url })),
        ))
        .await;
    assert!(probed.ok, "probe failed: {:?}", probed.error);
    let peer_device_id = probed.result.unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Send a file with spaces & Unicode in filename to receiver whose default `receive_directory`
    //    does NOT yet exist on disk.
    let file_name = "Meeting Notes 🚀 2026.bin";
    let src_file = tmp.path().join(file_name);
    let file_bytes: Vec<u8> = (0..(96 * 1024))
        .map(|i| ((i * 29 + 11) % 251) as u8)
        .collect();
    fs::write(&src_file, &file_bytes).unwrap();

    let send_resp = sender
        .dispatch_local(req(
            "send-missing-default",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "localsend",
                "items": [{ "kind": "file", "source_path": src_file.to_str().unwrap() }]
            })),
        ))
        .await;
    assert!(send_resp.ok, "send failed: {:?}", send_resp.error);
    let sender_tid = send_resp.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let offer_ev = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    let recv_tid = offer_ev.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Accept without explicit directory override — missing default receive_directory MUST be
    // auto-created and receive the file atomically byte-for-byte!
    let acc = receiver
        .dispatch_local(req(
            "acc-missing-default",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": recv_tid })),
        ))
        .await;
    assert!(acc.ok, "transfer.accept failed: {:?}", acc.error);

    wait_for_event(&mut r_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == recv_tid
    })
    .await;
    wait_for_event(&mut s_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == sender_tid
    })
    .await;

    let committed = missing_recv_dir.join(file_name);
    assert!(missing_recv_dir.is_dir());
    assert_eq!(fs::read(&committed).unwrap(), file_bytes);

    // 2. Accept a second file with an explicit non-existent override `receive_directory`
    //    (matching `dazzdrop receive -o ~/Downloads/MyDrop`).
    let override_dir = tmp.path().join("explicit-override").join("MyDrop");
    assert!(!override_dir.exists());

    let send_resp2 = sender
        .dispatch_local(req(
            "send-override",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "localsend",
                "items": [{ "kind": "file", "source_path": src_file.to_str().unwrap() }]
            })),
        ))
        .await;
    assert!(send_resp2.ok, "send2 failed: {:?}", send_resp2.error);
    let sender_tid2 = send_resp2.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let offer_ev2 = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] != recv_tid
    })
    .await;
    let recv_tid2 = offer_ev2.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let acc2 = receiver
        .dispatch_local(req(
            "acc-override",
            ControlMethod::TransferAccept,
            Some(json!({
                "transfer_id": recv_tid2,
                "receive_directory": override_dir.to_str().unwrap(),
            })),
        ))
        .await;
    assert!(acc2.ok, "transfer.accept override failed: {:?}", acc2.error);

    wait_for_event(&mut r_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == recv_tid2
    })
    .await;
    wait_for_event(&mut s_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == sender_tid2
    })
    .await;

    assert!(override_dir.is_dir());
    assert_eq!(fs::read(override_dir.join(file_name)).unwrap(), file_bytes);

    // 3. Text-only LocalSend transfer (`text/plain` with full `preview`, empty `/upload` -> 204 No Content).
    let text_msg = "Hello from LocalSend text-only preview! 你好 🌍";
    let send_text = sender
        .dispatch_local(req(
            "send-text-only",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "localsend",
                "items": [{ "kind": "text", "inline_text": text_msg }]
            })),
        ))
        .await;
    assert!(send_text.ok, "send text failed: {:?}", send_text.error);
    let sender_tid3 = send_text.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let offer_ev3 = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] != recv_tid
            && ev.payload["transfer"]["transfer_id"] != recv_tid2
    })
    .await;
    let recv_tid3 = offer_ev3.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let acc3 = receiver
        .dispatch_local(req(
            "acc-text-only",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": recv_tid3 })),
        ))
        .await;
    assert!(acc3.ok, "accept text failed: {:?}", acc3.error);

    let recv_done3 = wait_for_event(&mut r_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == recv_tid3
    })
    .await;
    wait_for_event(&mut s_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == sender_tid3
    })
    .await;

    assert_eq!(recv_done3.payload["items"][0]["kind"], "text");
    assert_eq!(recv_done3.payload["items"][0]["inline_text"], text_msg);

    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();
}
