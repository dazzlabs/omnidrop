use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::Duration;

use dazzdrop_core::{ClientKind, DeviceKind, ErrorCode, RuntimeOwnerKind, TransferState};
use dazzdrop_engine::{HostedRuntime, HostedRuntimeOptions};
use dazzdrop_protocol::{ControlMethod, ControlRequest, EventEnvelope, EventKind};
use dazzdrop_storage::{DataDirLayout, SqliteStateStore, StateStore, STAGING_DIR_NAME};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::mpsc;

fn configure_isolated_quick_share_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        std::env::set_var("DAZZDROP_DISABLE_MDNS", "1");
        std::env::set_var("DAZZDROP_QUICKSHARE_BIND", "127.0.0.1:0");
    });
}

fn req(id: &str, method: ControlMethod, params: Option<Value>) -> ControlRequest {
    ControlRequest::new(id, method, params)
}

async fn start_test_host(
    root: &Path,
    name: &str,
    create_recv_dir: bool,
) -> (HostedRuntime, DataDirLayout, PathBuf) {
    let data_dir = root.join(format!("{name}-data"));
    let recv_dir = root.join(format!("{name}-recv"));
    if create_recv_dir {
        fs::create_dir_all(&recv_dir).unwrap();
    }
    let layout = DataDirLayout::new(&data_dir).unwrap();
    let host = HostedRuntime::start_with_options(
        layout.clone(),
        RuntimeOwnerKind::Daemon,
        HostedRuntimeOptions {
            bind_ipc: false,
            default_receive_dir: Some(recv_dir.clone()),
            device_kind: DeviceKind::Desktop,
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
    assert!(set_name.ok, "set display_name failed: {:?}", set_name.error);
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
    assert!(sub.ok, "events.subscribe failed: {:?}", sub.error);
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

fn assert_staging_clean(receive_dir: &Path) {
    let staging = receive_dir.join(STAGING_DIR_NAME);
    if staging.exists() {
        let entries: Vec<_> = fs::read_dir(&staging)
            .expect("read .dazzdrop-staging")
            .collect();
        assert!(
            entries.is_empty(),
            "expected clean empty .dazzdrop-staging, found {} entries",
            entries.len()
        );
    }
}

// -----------------------------------------------------------------------------
// 1. Probe Endpoint + List Devices
// -----------------------------------------------------------------------------

#[tokio::test]
async fn quick_share_probe_endpoint_and_list_devices() {
    configure_isolated_quick_share_env();
    let tmp = tempdir().unwrap();

    let (sender, _s_layout, _s_recv) = start_test_host(tmp.path(), "QS-Sender", true).await;
    let (receiver, _r_layout, _r_recv) = start_test_host(tmp.path(), "QS-Receiver", true).await;

    let r_qs_addr = receiver
        .quick_share_listen_addr()
        .expect("receiver Quick Share server must be bound");
    assert_eq!(r_qs_addr.ip(), IpAddr::from([127, 0, 0, 1]));
    assert!(r_qs_addr.port() > 0);
    assert!(sender.quick_share_listen_addr().is_some());

    let (_s_sid, mut s_events) = subscribe_local(&sender).await;

    let probe_resp = sender
        .dispatch_local(req(
            "probe-qs",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": r_qs_addr.to_string(),
                "protocol": "quick_share"
            })),
        ))
        .await;
    assert!(probe_resp.ok, "probe failed: {:?}", probe_resp.error);
    let dev = probe_resp.result.unwrap();
    let peer_device_id = dev["device_id"].as_str().unwrap().to_string();
    assert!(
        peer_device_id.starts_with("quick_share:"),
        "unexpected device_id: {peer_device_id}"
    );
    assert_eq!(dev["display_name"], "QS-Receiver");
    assert_eq!(dev["preferred_protocol"], "quick_share");
    assert_eq!(dev["supported_protocols"], json!(["quick_share"]));
    assert_eq!(dev["trust_level"], "untrusted");
    assert!(dev["public_key"].is_null());
    assert!(dev["key_fingerprint"].is_null());

    // `device.discovered` event must be emitted for the probed peer.
    let disc_ev = wait_for_event(&mut s_events, Duration::from_secs(3), |ev| {
        ev.event == EventKind::DeviceDiscovered
            && ev.payload["device"]["device_id"] == peer_device_id
    })
    .await;
    assert_eq!(
        disc_ev.payload["device"]["preferred_protocol"],
        "quick_share"
    );

    // `discovery.list_devices` must include the discovered Quick Share peer.
    let list_resp = sender
        .dispatch_local(req("list", ControlMethod::DiscoveryListDevices, None))
        .await;
    assert!(list_resp.ok);
    let devices = list_resp.result.unwrap();
    let arr = devices.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["device_id"], peer_device_id);
    assert_eq!(arr[0]["endpoints"][0]["protocol"], "quick_share");
    assert_eq!(
        arr[0]["endpoints"][0]["address_hint"],
        r_qs_addr.to_string()
    );

    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();
}

// -----------------------------------------------------------------------------
// 2. Multi-file + Empty File + UTF-8 Text + URL Transfer under TrustedOnly
// -----------------------------------------------------------------------------

#[tokio::test]
async fn quick_share_e2e_multifile_text_url_pin_confirmation_and_auto_created_dir() {
    configure_isolated_quick_share_env();
    let tmp = tempdir().unwrap();

    let (sender, s_layout, _s_recv) = start_test_host(tmp.path(), "Alice-Mac", true).await;
    // Intentionally do NOT pre-create receiver's receive_directory to verify auto-creation!
    let (receiver, r_layout, r_recv) = start_test_host(tmp.path(), "Bob-Pixel", false).await;
    assert!(
        !r_recv.exists(),
        "receiver receive_directory should initially be absent"
    );

    // Configure receiver `auto_accept_policy = trusted_only`: Quick Share MUST STILL require confirmation!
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

    let r_qs_addr = receiver.quick_share_listen_addr().unwrap();
    let probed = sender
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": r_qs_addr.to_string(),
                "protocol": "quick_share"
            })),
        ))
        .await;
    assert!(probed.ok, "probe failed: {:?}", probed.error);
    let peer_device_id = probed.result.unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Prepare multi-chunk binary file, small text file, 0-byte empty file, UTF-8 text, and URL link.
    let file_a_path = tmp.path().join("photo-payload.bin");
    let file_a_bytes: Vec<u8> = (0..(200 * 1024))
        .map(|i| ((i * 31 + 13) % 251) as u8)
        .collect();
    fs::write(&file_a_path, &file_a_bytes).unwrap();

    let file_b_path = tmp.path().join("notes-utf8.txt");
    let file_b_bytes = "Quick Share UTF-8 file content 🚀 你好世界\nLine 2".as_bytes();
    fs::write(&file_b_path, file_b_bytes).unwrap();

    let file_empty_path = tmp.path().join("empty.dat");
    fs::write(&file_empty_path, b"").unwrap();

    let inline_text = "Clipboard snapshot: Quick Share 互通测试 ✨";
    let inline_url = "https://dazzdrop.dazzlabs.io/docs/quick-share?mode=lan";

    let send_resp = sender
        .dispatch_local(req(
            "send-qs",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "quick_share",
                "items": [
                    { "kind": "file", "source_path": file_a_path.to_str().unwrap() },
                    { "kind": "file", "source_path": file_b_path.to_str().unwrap(), "mime_type": "text/plain" },
                    { "kind": "file", "source_path": file_empty_path.to_str().unwrap() },
                    { "kind": "text", "name": "QuickNote", "inline_text": inline_text },
                    { "kind": "link", "name": "DazzDropDocs", "inline_text": inline_url }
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

    // Sender MUST emit `transfer.state_changed` entering `waiting_acceptance` with a 4-digit PIN.
    let sender_wait_ev = wait_for_event(&mut s_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == sender_tid
            && ev.payload["state"] == "waiting_acceptance"
    })
    .await;
    let sender_pin = sender_wait_ev.payload["verification_code"]
        .as_str()
        .expect("sender waiting_acceptance must carry 4-digit verification_code")
        .to_string();
    assert_eq!(sender_pin.len(), 4);
    assert!(sender_pin.chars().all(|c| c.is_ascii_digit()));

    // Receiver MUST emit `transfer.offer_received` with `auto_accepted: false`, `waiting_acceptance`,
    // and the EXACT SAME 4-digit `verification_code`!
    let recv_offer_ev = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    assert_eq!(recv_offer_ev.payload["protocol"], "quick_share");
    assert_eq!(recv_offer_ev.payload["auto_accepted"], false);
    assert_eq!(
        recv_offer_ev.payload["transfer"]["state"],
        "waiting_acceptance"
    );
    let recv_pin = recv_offer_ev.payload["verification_code"]
        .as_str()
        .expect("receiver offer_received must carry 4-digit verification_code")
        .to_string();
    assert_eq!(
        recv_pin, sender_pin,
        "sender and receiver UKEY2 verification codes must match identically"
    );
    assert_eq!(
        recv_offer_ev.payload["transfer"]["verification_code"].as_str(),
        Some(sender_pin.as_str())
    );
    let recv_tid = recv_offer_ev.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // `transfer.get` on BOTH sides exposes the transient verification_code during `waiting_acceptance`.
    let s_get_wait = sender
        .dispatch_local(req(
            "s-get-wait",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": sender_tid })),
        ))
        .await;
    assert_eq!(
        s_get_wait.result.unwrap()["verification_code"].as_str(),
        Some(sender_pin.as_str())
    );
    let r_get_wait = receiver
        .dispatch_local(req(
            "r-get-wait",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": recv_tid })),
        ))
        .await;
    assert_eq!(
        r_get_wait.result.unwrap()["verification_code"].as_str(),
        Some(recv_pin.as_str())
    );

    // Verify `verification_code` is NEVER persisted to `db.sqlite3` on EITHER host!
    let sender_db = SqliteStateStore::open_in_data_dir(&s_layout).unwrap();
    let sender_db_tr = sender_db
        .get_transfer(&sender_tid)
        .await
        .unwrap()
        .expect("sender transfer persisted");
    assert_eq!(sender_db_tr.state, TransferState::WaitingAcceptance);
    assert_eq!(
        sender_db_tr.verification_code, None,
        "verification_code must NEVER be persisted to sender db.sqlite3"
    );

    let recv_db = SqliteStateStore::open_in_data_dir(&r_layout).unwrap();
    let recv_db_tr = recv_db
        .get_transfer(&recv_tid)
        .await
        .unwrap()
        .expect("receiver transfer persisted");
    assert_eq!(recv_db_tr.state, TransferState::WaitingAcceptance);
    assert_eq!(
        recv_db_tr.verification_code, None,
        "verification_code must NEVER be persisted to receiver db.sqlite3"
    );

    // Explicit `verification_code_confirmed: false` MUST fail with `INVALID_ARGUMENT`
    // and keep the offer in `waiting_acceptance`!
    let bad_accept = receiver
        .dispatch_local(req(
            "bad-acc",
            ControlMethod::TransferAccept,
            Some(json!({
                "transfer_id": recv_tid,
                "verification_code_confirmed": false
            })),
        ))
        .await;
    assert!(!bad_accept.ok);
    assert_eq!(
        bad_accept.error.unwrap().error_code,
        ErrorCode::InvalidArgument
    );

    // Explicit `verification_code_confirmed: true` accepts, auto-creates `r_recv`,
    // and transitions out of `waiting_acceptance`!
    let acc1 = receiver
        .dispatch_local(req(
            "acc-1",
            ControlMethod::TransferAccept,
            Some(json!({
                "transfer_id": recv_tid,
                "verification_code_confirmed": true
            })),
        ))
        .await;
    assert!(acc1.ok, "transfer.accept failed: {:?}", acc1.error);
    assert!(
        r_recv.is_dir(),
        "missing receive_directory must be auto-created on accept"
    );

    // Duplicate `transfer.accept` MUST fail with `STALE_OPERATION_REJECTED`.
    let acc2 = receiver
        .dispatch_local(req(
            "acc-2",
            ControlMethod::TransferAccept,
            Some(json!({
                "transfer_id": recv_tid,
                "verification_code_confirmed": true
            })),
        ))
        .await;
    assert!(!acc2.ok);
    assert_eq!(
        acc2.error.unwrap().error_code,
        ErrorCode::StaleOperationRejected
    );

    // Both sender and receiver MUST complete cleanly!
    let s_done = wait_for_event(&mut s_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == sender_tid
    })
    .await;
    assert_eq!(s_done.payload["protocol"], "quick_share");

    let r_done = wait_for_event(&mut r_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == recv_tid
    })
    .await;
    assert_eq!(r_done.payload["protocol"], "quick_share");

    // Transient `verification_code` MUST be cleared after leaving `waiting_acceptance`.
    let s_final = sender
        .dispatch_local(req(
            "s-final",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": sender_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(s_final["state"], "completed");
    assert!(s_final["verification_code"].is_null());

    let r_final = receiver
        .dispatch_local(req(
            "r-final",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": recv_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(r_final["state"], "completed");
    assert!(r_final["verification_code"].is_null());

    // Byte-for-byte file verification + inline UTF-8 text & URL verification!
    assert_eq!(
        fs::read(r_recv.join("photo-payload.bin")).unwrap(),
        file_a_bytes
    );
    assert_eq!(
        fs::read(r_recv.join("notes-utf8.txt")).unwrap(),
        file_b_bytes
    );
    assert_eq!(fs::read(r_recv.join("empty.dat")).unwrap(), b"");

    let recv_items = r_final["items"].as_array().unwrap();
    assert_eq!(recv_items.len(), 5);
    assert!(recv_items
        .iter()
        .any(|it| { it["kind"] == "text" && it["inline_text"].as_str() == Some(inline_text) }));
    assert!(recv_items
        .iter()
        .any(|it| { it["kind"] == "link" && it["inline_text"].as_str() == Some(inline_url) }));

    // `.dazzdrop-staging` MUST be completely empty!
    assert_staging_clean(&r_recv);

    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();
}

// -----------------------------------------------------------------------------
// 3. Directory Send over Quick Share -> ADAPTER_CAPABILITY_UNSUPPORTED (Draft Preserved)
// -----------------------------------------------------------------------------

#[tokio::test]
async fn quick_share_directory_send_rejected_and_preserves_draft() {
    configure_isolated_quick_share_env();
    let tmp = tempdir().unwrap();

    let (sender, _s_layout, _s_recv) = start_test_host(tmp.path(), "DirSender", true).await;
    let (receiver, _r_layout, _r_recv) = start_test_host(tmp.path(), "DirReceiver", true).await;

    let r_qs_addr = receiver.quick_share_listen_addr().unwrap();
    let probed = sender
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": r_qs_addr.to_string(),
                "protocol": "quick_share"
            })),
        ))
        .await;
    assert!(probed.ok);
    let peer_device_id = probed.result.unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    let folder = tmp.path().join("my-folder");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("inner.txt"), b"inside dir").unwrap();

    // Create a draft containing the directory item.
    let draft_resp = sender
        .dispatch_local(req(
            "draft",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [
                    { "kind": "directory", "source_path": folder.to_str().unwrap() }
                ]
            })),
        ))
        .await;
    assert!(draft_resp.ok);
    let draft_tid = draft_resp.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Submitting draft to `quick_share` MUST fail with `ADAPTER_CAPABILITY_UNSUPPORTED`.
    let submit_resp = sender
        .dispatch_local(req(
            "submit-dir",
            ControlMethod::TransferSubmitDraft,
            Some(json!({
                "transfer_id": draft_tid,
                "target": { "peer_device_id": peer_device_id },
                "protocol": "quick_share"
            })),
        ))
        .await;
    assert!(!submit_resp.ok);
    assert_eq!(
        submit_resp.error.unwrap().error_code,
        ErrorCode::AdapterCapabilityUnsupported
    );

    // Draft MUST remain completely intact in `draft` state!
    let after_get = sender
        .dispatch_local(req(
            "get-draft",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": draft_tid })),
        ))
        .await;
    assert!(after_get.ok);
    let draft_val = after_get.result.unwrap();
    assert_eq!(draft_val["state"], "draft");
    assert_eq!(draft_val["item_count"], 1);
    assert_eq!(draft_val["items"][0]["kind"], "directory");

    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();
}

// -----------------------------------------------------------------------------
// 4. Receiver Reject, NeverReceive Policy, and Adapter Disable Cleanup
// -----------------------------------------------------------------------------

#[tokio::test]
async fn quick_share_reject_never_receive_and_disable_cancels_and_prunes() {
    configure_isolated_quick_share_env();
    let tmp = tempdir().unwrap();

    let (sender, _s_layout, _s_recv) = start_test_host(tmp.path(), "PolicySender", true).await;
    let (receiver, _r_layout, r_recv) = start_test_host(tmp.path(), "PolicyReceiver", true).await;

    let (_s_sid, mut s_events) = subscribe_local(&sender).await;
    let (_r_sid, mut r_events) = subscribe_local(&receiver).await;

    let r_qs_addr = receiver.quick_share_listen_addr().unwrap();
    let probed = sender
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": r_qs_addr.to_string(),
                "protocol": "quick_share"
            })),
        ))
        .await;
    assert!(probed.ok);
    let peer_device_id = probed.result.unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    // --- 4a. Receiver explicit `transfer.reject` -> TRANSFER_REJECTED_BY_USER ---
    let send_rej = sender
        .dispatch_local(req(
            "send-rej",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "quick_share",
                "items": [
                    { "kind": "text", "name": "Note", "inline_text": "please reject me" }
                ]
            })),
        ))
        .await;
    assert!(send_rej.ok);
    let sender_rej_tid = send_rej.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let offer_ev = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    let recv_rej_tid = offer_ev.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let rej_resp = receiver
        .dispatch_local(req(
            "rej",
            ControlMethod::TransferReject,
            Some(json!({ "transfer_id": recv_rej_tid })),
        ))
        .await;
    assert!(rej_resp.ok, "transfer.reject failed: {:?}", rej_resp.error);
    assert_eq!(rej_resp.result.unwrap()["state"], "rejected");

    let s_rej_ev = wait_for_event(&mut s_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == sender_rej_tid
            && ev.payload["state"] == "rejected"
    })
    .await;
    assert_eq!(s_rej_ev.payload["error_code"], "TRANSFER_REJECTED_BY_USER");

    // --- 4b. Receiver `AutoAcceptPolicy::NeverReceive` -> no incoming Transfer created ---
    let never_resp = receiver
        .dispatch_local(req(
            "never",
            ControlMethod::SettingsUpdate,
            Some(json!({ "auto_accept_policy": "never_receive" })),
        ))
        .await;
    assert!(never_resp.ok);

    let before_recv_count = receiver
        .dispatch_local(req("r-list-before", ControlMethod::TransferList, None))
        .await
        .result
        .unwrap()["transfers"]
        .as_array()
        .unwrap()
        .len();

    let send_pol = sender
        .dispatch_local(req(
            "send-pol",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "quick_share",
                "items": [
                    { "kind": "text", "name": "Blocked", "inline_text": "policy should reject" }
                ]
            })),
        ))
        .await;
    assert!(send_pol.ok);
    let sender_pol_tid = send_pol.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let s_pol_ev = wait_for_event(&mut s_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == sender_pol_tid
            && ev.payload["state"] == "rejected"
    })
    .await;
    assert_eq!(s_pol_ev.payload["state"], "rejected");

    // Confirm receiver did NOT create a Transfer record for the NeverReceive-rejected offer.
    let after_recv_count = receiver
        .dispatch_local(req("r-list-after", ControlMethod::TransferList, None))
        .await
        .result
        .unwrap()["transfers"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        after_recv_count, before_recv_count,
        "NeverReceive must reject without creating an incoming Transfer"
    );

    // Restore `always_ask` for the disable-mid-flight test.
    let ask_resp = receiver
        .dispatch_local(req(
            "ask",
            ControlMethod::SettingsUpdate,
            Some(json!({ "auto_accept_policy": "always_ask" })),
        ))
        .await;
    assert!(ask_resp.ok);

    // --- 4c. `adapter.set_enabled(quick_share, false)` cancels in-flight & prunes endpoints ---
    let send_cancel = sender
        .dispatch_local(req(
            "send-cancel",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "quick_share",
                "items": [
                    { "kind": "text", "name": "Pending", "inline_text": "cancel on disable" }
                ]
            })),
        ))
        .await;
    assert!(send_cancel.ok);
    let sender_cancel_tid = send_cancel.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Wait until BOTH sides are in `waiting_acceptance`.
    let _s_wait = wait_for_event(&mut s_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == sender_cancel_tid
            && ev.payload["state"] == "waiting_acceptance"
    })
    .await;
    let r_offer_cancel = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    let recv_cancel_tid = r_offer_cancel.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Disable `quick_share` on sender -> cancels in-flight transfer with `TRANSFER_CANCELLED_LOCAL`,
    // stops Quick Share server, and prunes `quick_share` endpoints (`device.lost`)!
    let dis_sender = sender
        .dispatch_local(req(
            "disable-qs-sender",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "quick_share", "enabled": false })),
        ))
        .await;
    assert!(
        dis_sender.ok,
        "adapter.set_enabled failed: {:?}",
        dis_sender.error
    );
    assert_eq!(dis_sender.result.unwrap()["enabled"], false);
    assert!(
        sender.quick_share_listen_addr().is_none(),
        "Quick Share server must stop when disabled"
    );

    let s_cancel_ev = wait_for_event(&mut s_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == sender_cancel_tid
            && ev.payload["state"] == "cancelled"
    })
    .await;
    assert_eq!(
        s_cancel_ev.payload["error_code"],
        "TRANSFER_CANCELLED_LOCAL"
    );

    // Sender device registry MUST prune the `quick_share` device and emit `device.lost`.
    let lost_ev = wait_for_event(&mut s_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::DeviceLost && ev.payload["device_id"] == peer_device_id
    })
    .await;
    assert_eq!(lost_ev.payload["device_id"], peer_device_id);

    let list_after_disable = sender
        .dispatch_local(req("list-after", ControlMethod::DiscoveryListDevices, None))
        .await
        .result
        .unwrap();
    assert!(
        list_after_disable.as_array().unwrap().is_empty(),
        "quick_share endpoint must be pruned from discovery.list_devices"
    );

    // Receiver's waiting offer MUST also converge to `cancelled` (`TRANSFER_CANCELLED_REMOTE`)!
    let r_cancel_ev = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == recv_cancel_tid
            && ev.payload["state"] == "cancelled"
    })
    .await;
    assert_eq!(
        r_cancel_ev.payload["error_code"],
        "TRANSFER_CANCELLED_REMOTE"
    );
    assert_staging_clean(&r_recv);

    // Re-enabling `quick_share` dynamically restarts the Quick Share TCP server!
    let re_enable = sender
        .dispatch_local(req(
            "reenable-qs-sender",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "quick_share", "enabled": true })),
        ))
        .await;
    assert!(re_enable.ok);
    assert!(
        sender.quick_share_listen_addr().is_some(),
        "Quick Share server must re-bind when re-enabled"
    );

    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();
}

// -----------------------------------------------------------------------------
// 5. Offer Timeout Expiry & Persisted Disabled State Across Restart
// -----------------------------------------------------------------------------

#[tokio::test]
async fn quick_share_offer_timeout_and_persisted_disable_across_restart() {
    configure_isolated_quick_share_env();
    let tmp = tempdir().unwrap();

    let (sender, _s_layout, _s_recv) = start_test_host(tmp.path(), "TimeoutSender", true).await;
    let (receiver, r_layout, r_recv) = start_test_host(tmp.path(), "TimeoutReceiver", true).await;

    // Configure 1-second offer timeout on receiver.
    let set_to = receiver
        .dispatch_local(req(
            "timeout",
            ControlMethod::SettingsUpdate,
            Some(json!({ "offer_timeout_seconds": 1 })),
        ))
        .await;
    assert!(set_to.ok);

    let (_s_sid, mut s_events) = subscribe_local(&sender).await;
    let (_r_sid, mut r_events) = subscribe_local(&receiver).await;

    let r_qs_addr = receiver.quick_share_listen_addr().unwrap();
    let probed = sender
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": r_qs_addr.to_string(),
                "protocol": "quick_share"
            })),
        ))
        .await;
    assert!(probed.ok);
    let peer_device_id = probed.result.unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    let send_resp = sender
        .dispatch_local(req(
            "send-exp",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "quick_share",
                "items": [
                    { "kind": "text", "name": "Expiring", "inline_text": "no one accepts" }
                ]
            })),
        ))
        .await;
    assert!(send_resp.ok);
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

    // Neither side accepts -> both MUST expire with `TIMEOUT_OFFER_EXPIRED`!
    let r_exp = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == recv_tid
            && ev.payload["state"] == "expired"
    })
    .await;
    assert_eq!(r_exp.payload["error_code"], "TIMEOUT_OFFER_EXPIRED");

    let s_exp = wait_for_event(&mut s_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == sender_tid
            && ev.payload["state"] == "expired"
    })
    .await;
    assert_eq!(s_exp.payload["error_code"], "TIMEOUT_OFFER_EXPIRED");

    // Disable `quick_share` via `settings.update`, shut down, and restart:
    // persisted disabled state MUST keep `quick_share_listen_addr()` == None on startup!
    let dis_cfg = receiver
        .dispatch_local(req(
            "disable-via-settings",
            ControlMethod::SettingsUpdate,
            Some(json!({
                "protocol_configs": [
                    { "protocol": "quick_share", "enabled": false }
                ]
            })),
        ))
        .await;
    assert!(
        dis_cfg.ok,
        "settings.update disable failed: {:?}",
        dis_cfg.error
    );
    assert!(receiver.quick_share_listen_addr().is_none());

    receiver.shutdown_drain().await.unwrap();
    drop(receiver);

    let restarted = HostedRuntime::start_with_options(
        r_layout,
        RuntimeOwnerKind::Daemon,
        HostedRuntimeOptions {
            bind_ipc: false,
            default_receive_dir: Some(r_recv),
            device_kind: DeviceKind::Desktop,
        },
    )
    .await
    .unwrap();
    assert!(
        restarted.quick_share_listen_addr().is_none(),
        "Quick Share server must stay unbound on startup when persisted disabled"
    );

    // Re-enabling via `settings.update` binds the server dynamically.
    let re_en = restarted
        .dispatch_local(req(
            "enable-via-settings",
            ControlMethod::SettingsUpdate,
            Some(json!({
                "protocol_configs": [
                    { "protocol": "quick_share", "enabled": true }
                ]
            })),
        ))
        .await;
    assert!(re_en.ok);
    assert!(restarted.quick_share_listen_addr().is_some());

    sender.shutdown_drain().await.unwrap();
    restarted.shutdown_drain().await.unwrap();
}
