#![cfg(any(target_os = "macos", target_os = "ios"))]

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

fn configure_isolated_airdrop_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        std::env::set_var("DAZZDROP_DISABLE_MDNS", "1");
        std::env::set_var("DAZZDROP_AIRDROP_BIND", "127.0.0.1:0");
        std::env::remove_var("DAZZDROP_AIRDROP_PROTOCOL");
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
// 1. Probe Endpoint (HTTPS self-signed TLS) + List Devices
// -----------------------------------------------------------------------------

#[tokio::test]
async fn airdrop_probe_endpoint_and_list_devices() {
    configure_isolated_airdrop_env();
    let tmp = tempdir().unwrap();

    let (sender, _s_layout, _s_recv) = start_test_host(tmp.path(), "AD-Sender", true).await;
    let (receiver, _r_layout, _r_recv) = start_test_host(tmp.path(), "AD-Receiver", true).await;

    let r_ad_addr = receiver
        .airdrop_listen_addr()
        .expect("receiver AirDrop server must be bound");
    assert_eq!(r_ad_addr.ip(), IpAddr::from([127, 0, 0, 1]));
    assert!(r_ad_addr.port() > 0);
    assert_eq!(receiver.airdrop_protocol().as_deref(), Some("https"));
    assert!(sender.airdrop_listen_addr().is_some());
    assert_eq!(sender.airdrop_protocol().as_deref(), Some("https"));

    let (_s_sid, mut s_events) = subscribe_local(&sender).await;

    let endpoint_url = format!("https://{r_ad_addr}");
    let probe_resp = sender
        .dispatch_local(req(
            "probe-ad",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": endpoint_url,
                "protocol": "airdrop"
            })),
        ))
        .await;
    assert!(probe_resp.ok, "probe failed: {:?}", probe_resp.error);
    let dev = probe_resp.result.unwrap();
    let peer_device_id = dev["device_id"].as_str().unwrap().to_string();
    assert!(
        peer_device_id.starts_with("airdrop:"),
        "unexpected device_id: {peer_device_id}"
    );
    assert_eq!(dev["display_name"], "AD-Receiver");
    assert_eq!(dev["preferred_protocol"], "airdrop");
    assert_eq!(dev["supported_protocols"], json!(["airdrop"]));
    assert_eq!(dev["trust_level"], "untrusted");
    assert!(dev["public_key"].is_null());
    assert!(dev["key_fingerprint"].is_null());

    // Self-signed HTTPS TLS certificate SHA-256 fingerprint recorded in `verification_hint`.
    let fp = dev["endpoints"][0]["verification_hint"]
        .as_str()
        .expect("HTTPS AirDrop peer must carry SHA-256 verification_hint");
    assert_eq!(fp.len(), 64);

    // `device.discovered` event must be emitted for the probed peer.
    let disc_ev = wait_for_event(&mut s_events, Duration::from_secs(3), |ev| {
        ev.event == EventKind::DeviceDiscovered
            && ev.payload["device"]["device_id"] == peer_device_id
    })
    .await;
    assert_eq!(disc_ev.payload["device"]["preferred_protocol"], "airdrop");

    // `discovery.list_devices` must include the discovered AirDrop peer.
    let list_resp = sender
        .dispatch_local(req("list", ControlMethod::DiscoveryListDevices, None))
        .await;
    assert!(list_resp.ok);
    let devices = list_resp.result.unwrap();
    let arr = devices.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["device_id"], peer_device_id);
    assert_eq!(arr[0]["endpoints"][0]["protocol"], "airdrop");
    assert_eq!(arr[0]["endpoints"][0]["address_hint"], endpoint_url);

    // Probing again with bare `host:port` + `protocol: "airdrop"` also succeeds over HTTPS
    // and MUST NOT emit a redundant `device.updated` event when only `last_seen_at` changes.
    let bare_probe = sender
        .dispatch_local(req(
            "probe-bare",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": r_ad_addr.to_string(),
                "protocol": "airdrop"
            })),
        ))
        .await;
    assert!(bare_probe.ok, "bare probe failed: {:?}", bare_probe.error);
    assert_eq!(bare_probe.result.unwrap()["device_id"], peer_device_id);
    assert!(
        s_events.try_recv().is_err(),
        "re-probing unchanged peer must not emit redundant device.updated"
    );

    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();
}

// -----------------------------------------------------------------------------
// 2. Multi-file + Nested Dir + Empty Subdir + UTF-8 Text + URL under TrustedOnly
// -----------------------------------------------------------------------------

#[tokio::test]
async fn airdrop_e2e_multifile_nested_dir_empty_subdir_text_url_and_auto_created_dir() {
    configure_isolated_airdrop_env();
    let tmp = tempdir().unwrap();

    let (sender, s_layout, _s_recv) = start_test_host(tmp.path(), "Alice-MacBook", true).await;
    // Intentionally do NOT pre-create receiver's receive_directory to verify auto-creation!
    let (receiver, r_layout, r_recv) = start_test_host(tmp.path(), "Bob-iMac", false).await;
    assert!(
        !r_recv.exists(),
        "receiver receive_directory should initially be absent"
    );

    // Configure receiver `auto_accept_policy = trusted_only`: AirDrop MUST STILL require confirmation!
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

    let r_ad_addr = receiver.airdrop_listen_addr().unwrap();
    let probed = sender
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": format!("https://{r_ad_addr}"),
                "protocol": "airdrop"
            })),
        ))
        .await;
    assert!(probed.ok, "probe failed: {:?}", probed.error);
    let peer_device_id = probed.result.unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Prepare multi-chunk binary file, UTF-8 text file, 0-byte file, nested directory
    // (including an empty subdirectory!), UTF-8 text, and URL link.
    let file_a_path = tmp.path().join("photo-payload.bin");
    let file_a_bytes: Vec<u8> = (0..(220 * 1024))
        .map(|i| ((i * 29 + 17) % 251) as u8)
        .collect();
    fs::write(&file_a_path, &file_a_bytes).unwrap();

    let file_b_path = tmp.path().join("notes-utf8.txt");
    let file_b_bytes = "AirDrop UTF-8 file content 🚀 你好世界\nLine 2".as_bytes();
    fs::write(&file_b_path, file_b_bytes).unwrap();

    let file_empty_path = tmp.path().join("empty.dat");
    fs::write(&file_empty_path, b"").unwrap();

    let bundle_dir = tmp.path().join("project_bundle");
    fs::create_dir_all(bundle_dir.join("docs")).unwrap();
    fs::create_dir_all(bundle_dir.join("assets/nested")).unwrap();
    fs::create_dir_all(bundle_dir.join("empty_subdir")).unwrap();
    let readme_bytes = b"# Project Bundle\nNested UTF-8: \xe8\xb7\xa8\xe8\xae\xbe\xe5\xa4\x87\n";
    let nested_blob: Vec<u8> = (0..(128 * 1024))
        .map(|i| ((i * 53 + 7) % 253) as u8)
        .collect();
    fs::write(bundle_dir.join("docs/readme.md"), readme_bytes).unwrap();
    fs::write(bundle_dir.join("assets/nested/blob.bin"), &nested_blob).unwrap();

    let inline_text = "AirDrop 剪贴板快照: Hello DazzDrop ✨";
    let inline_url = "https://dazzdrop.dazzlabs.io/docs/airdrop?tls=self-signed";

    let send_resp = sender
        .dispatch_local(req(
            "send-ad",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "airdrop",
                "items": [
                    { "kind": "file", "source_path": file_a_path.to_str().unwrap() },
                    { "kind": "file", "source_path": file_b_path.to_str().unwrap(), "mime_type": "text/plain" },
                    { "kind": "file", "source_path": file_empty_path.to_str().unwrap() },
                    { "kind": "directory", "source_path": bundle_dir.to_str().unwrap() },
                    { "kind": "text", "name": "AirDropNote", "inline_text": inline_text },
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

    // Receiver MUST emit `transfer.offer_received` with `auto_accepted: false` and `waiting_acceptance`!
    let recv_offer_ev = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    assert_eq!(recv_offer_ev.payload["protocol"], "airdrop");
    assert_eq!(recv_offer_ev.payload["channel"], "lan_direct");
    assert_eq!(recv_offer_ev.payload["auto_accepted"], false);
    assert_eq!(
        recv_offer_ev.payload["transfer"]["state"],
        "waiting_acceptance"
    );
    let recv_tid = recv_offer_ev.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // First `transfer.accept` succeeds and auto-creates missing `receive_directory`!
    let acc1 = receiver
        .dispatch_local(req(
            "acc-1",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": recv_tid })),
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
            Some(json!({ "transfer_id": recv_tid })),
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
    assert_eq!(s_done.payload["protocol"], "airdrop");

    let r_done = wait_for_event(&mut r_events, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == recv_tid
    })
    .await;
    assert_eq!(r_done.payload["protocol"], "airdrop");

    // Verify persisted `Completed` state in `db.sqlite3` on BOTH runtimes.
    let s_db = SqliteStateStore::open_in_data_dir(&s_layout).unwrap();
    let s_db_tr = s_db.get_transfer(&sender_tid).await.unwrap().unwrap();
    assert_eq!(s_db_tr.state, TransferState::Completed);

    let r_db = SqliteStateStore::open_in_data_dir(&r_layout).unwrap();
    let r_db_tr = r_db.get_transfer(&recv_tid).await.unwrap().unwrap();
    assert_eq!(r_db_tr.state, TransferState::Completed);

    // Byte-for-byte file equality across flat files AND nested directory tree + empty subdir!
    assert_eq!(
        fs::read(r_recv.join("photo-payload.bin")).unwrap(),
        file_a_bytes
    );
    assert_eq!(
        fs::read(r_recv.join("notes-utf8.txt")).unwrap(),
        file_b_bytes
    );
    assert_eq!(fs::read(r_recv.join("empty.dat")).unwrap(), b"");
    assert_eq!(
        fs::read(r_recv.join("project_bundle/docs/readme.md")).unwrap(),
        readme_bytes
    );
    assert_eq!(
        fs::read(r_recv.join("project_bundle/assets/nested/blob.bin")).unwrap(),
        nested_blob
    );
    assert!(
        r_recv.join("project_bundle/empty_subdir").is_dir(),
        "empty subdirectory must be preserved on receiver"
    );

    // Verify inline UTF-8 text and URL items persisted on receiver.
    let r_final = receiver
        .dispatch_local(req(
            "r-final",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": recv_tid })),
        ))
        .await
        .result
        .unwrap();
    let recv_items = r_final["items"].as_array().unwrap();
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
// 3. ConflictPolicy::AutoRename, Reject, NeverReceive, Symlink Rejection &
//    Adapter Disable Cleanup + Persistence Across Restart
// -----------------------------------------------------------------------------

#[tokio::test]
async fn airdrop_conflict_rename_reject_never_receive_symlink_and_disable_persist() {
    configure_isolated_airdrop_env();
    let tmp = tempdir().unwrap();

    let (sender, s_layout, _s_recv) = start_test_host(tmp.path(), "PolicySender", true).await;
    let (receiver, _r_layout, r_recv) = start_test_host(tmp.path(), "PolicyReceiver", true).await;

    let (_s_sid, mut s_events) = subscribe_local(&sender).await;
    let (_r_sid, mut r_events) = subscribe_local(&receiver).await;

    let r_ad_addr = receiver.airdrop_listen_addr().unwrap();
    let probed = sender
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({
                "endpoint": format!("https://{r_ad_addr}"),
                "protocol": "airdrop"
            })),
        ))
        .await;
    assert!(probed.ok, "probe failed: {:?}", probed.error);
    let peer_device_id = probed.result.unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    // --- 3a. `ConflictPolicy::AutoRename` ---
    fs::write(r_recv.join("report.txt"), b"existing original").unwrap();
    let src_report = tmp.path().join("report.txt");
    fs::write(&src_report, b"incoming updated").unwrap();

    let send_dup = sender
        .dispatch_local(req(
            "send-dup",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "airdrop",
                "items": [
                    { "kind": "file", "source_path": src_report.to_str().unwrap() }
                ]
            })),
        ))
        .await;
    assert!(send_dup.ok, "send_dup failed: {:?}", send_dup.error);
    let sender_dup_tid = send_dup.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let dup_offer = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    let recv_dup_tid = dup_offer.payload["transfer"]["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let acc_dup = receiver
        .dispatch_local(req(
            "acc-dup",
            ControlMethod::TransferAccept,
            Some(json!({
                "transfer_id": recv_dup_tid,
                "conflict_policy": "auto_rename"
            })),
        ))
        .await;
    assert!(acc_dup.ok, "acc_dup failed: {:?}", acc_dup.error);

    let _ = wait_for_event(&mut s_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == sender_dup_tid
    })
    .await;
    let _ = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == recv_dup_tid
    })
    .await;

    assert_eq!(
        fs::read(r_recv.join("report.txt")).unwrap(),
        b"existing original"
    );
    assert_eq!(
        fs::read(r_recv.join("report (1).txt")).unwrap(),
        b"incoming updated"
    );
    let dup_get = receiver
        .dispatch_local(req(
            "get-dup",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": recv_dup_tid })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(dup_get["items"][0]["conflict_resolution"], "renamed");
    assert_staging_clean(&r_recv);

    // --- 3b. Receiver explicit `transfer.reject` -> TRANSFER_REJECTED_BY_USER ---
    let send_rej = sender
        .dispatch_local(req(
            "send-rej",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "airdrop",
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

    let rej_offer = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    let recv_rej_tid = rej_offer.payload["transfer"]["transfer_id"]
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

    // --- 3c. Receiver `AutoAcceptPolicy::NeverReceive` -> TRANSFER_REJECTED_BY_POLICY ---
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
                "protocol": "airdrop",
                "items": [
                    { "kind": "link", "name": "Blocked", "inline_text": "https://example.com" }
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
    assert_eq!(
        s_pol_ev.payload["error_code"],
        "TRANSFER_REJECTED_BY_POLICY"
    );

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

    // --- 3d. Source symlink rejection (`PATH_SYMLINK_REJECTED`) & draft preservation ---
    #[cfg(unix)]
    {
        let target_file = tmp.path().join("real-secret.txt");
        fs::write(&target_file, b"secret").unwrap();
        let symlink_path = tmp.path().join("sneaky-link.txt");
        std::os::unix::fs::symlink(&target_file, &symlink_path).unwrap();

        let draft_resp = sender
            .dispatch_local(req(
                "draft-sym",
                ControlMethod::TransferCreateDraft,
                Some(json!({
                    "items": [
                        { "kind": "file", "source_path": symlink_path.to_str().unwrap() }
                    ]
                })),
            ))
            .await;
        assert!(draft_resp.ok);
        let draft_tid = draft_resp.result.unwrap()["transfer_id"]
            .as_str()
            .unwrap()
            .to_string();

        let submit_sym = sender
            .dispatch_local(req(
                "submit-sym",
                ControlMethod::TransferSubmitDraft,
                Some(json!({
                    "transfer_id": draft_tid,
                    "target": { "peer_device_id": peer_device_id },
                    "protocol": "airdrop"
                })),
            ))
            .await;
        assert!(!submit_sym.ok);
        assert_eq!(
            submit_sym.error.unwrap().error_code,
            ErrorCode::PathSymlinkRejected
        );

        // Draft must remain preserved in `draft` state!
        let draft_after = sender
            .dispatch_local(req(
                "get-draft-sym",
                ControlMethod::TransferGet,
                Some(json!({ "transfer_id": draft_tid })),
            ))
            .await
            .result
            .unwrap();
        assert_eq!(draft_after["state"], "draft");
    }

    // Also verify missing source path -> `STORAGE_ITEM_NOT_FOUND` with draft preserved.
    {
        let missing_path = tmp.path().join("does-not-exist.bin");
        let draft_missing = sender
            .dispatch_local(req(
                "draft-miss",
                ControlMethod::TransferCreateDraft,
                Some(json!({
                    "items": [
                        { "kind": "file", "source_path": missing_path.to_str().unwrap() }
                    ]
                })),
            ))
            .await;
        assert!(draft_missing.ok);
        let draft_tid = draft_missing.result.unwrap()["transfer_id"]
            .as_str()
            .unwrap()
            .to_string();

        let submit_miss = sender
            .dispatch_local(req(
                "submit-miss",
                ControlMethod::TransferSubmitDraft,
                Some(json!({
                    "transfer_id": draft_tid,
                    "target": { "peer_device_id": peer_device_id },
                    "protocol": "airdrop"
                })),
            ))
            .await;
        assert!(!submit_miss.ok);
        assert_eq!(
            submit_miss.error.unwrap().error_code,
            ErrorCode::StorageItemNotFound
        );
        let draft_after = sender
            .dispatch_local(req(
                "get-draft-miss",
                ControlMethod::TransferGet,
                Some(json!({ "transfer_id": draft_tid })),
            ))
            .await
            .result
            .unwrap();
        assert_eq!(draft_after["state"], "draft");
    }

    // Restore receiver to `always_ask` for the disable-mid-flight test.
    let ask_resp = receiver
        .dispatch_local(req(
            "ask",
            ControlMethod::SettingsUpdate,
            Some(json!({ "auto_accept_policy": "always_ask" })),
        ))
        .await;
    assert!(ask_resp.ok);

    // --- 3e. `adapter.set_enabled(airdrop, false)` cancels in-flight, prunes endpoints & persists ---
    let send_cancel = sender
        .dispatch_local(req(
            "send-cancel",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": peer_device_id },
                "protocol": "airdrop",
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

    // Wait until both sides have reached `waiting_acceptance`.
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

    // Disable `airdrop` on sender -> cancels in-flight transfer with `TRANSFER_CANCELLED_LOCAL`,
    // stops AirDrop server, and prunes `airdrop` endpoints (`device.lost`)!
    let dis_sender = sender
        .dispatch_local(req(
            "disable-ad-sender",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "airdrop", "enabled": false })),
        ))
        .await;
    assert!(
        dis_sender.ok,
        "adapter.set_enabled failed: {:?}",
        dis_sender.error
    );
    assert_eq!(dis_sender.result.unwrap()["enabled"], false);
    assert!(
        sender.airdrop_listen_addr().is_none(),
        "AirDrop server must stop when disabled"
    );
    assert!(sender.airdrop_protocol().is_none());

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

    // Sender device registry MUST prune the `airdrop` device and emit `device.lost`.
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
    assert!(list_after_disable.as_array().unwrap().is_empty());

    // Disable `airdrop` on receiver as well -> cancels receiver's pending offer with `TRANSFER_CANCELLED_LOCAL`.
    let dis_recv = receiver
        .dispatch_local(req(
            "disable-ad-recv",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "airdrop", "enabled": false })),
        ))
        .await;
    assert!(dis_recv.ok);
    assert!(receiver.airdrop_listen_addr().is_none());
    assert!(receiver.airdrop_protocol().is_none());

    let r_cancel_ev = wait_for_event(&mut r_events, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferStateChanged
            && ev.payload["transfer_id"] == recv_cancel_tid
            && ev.payload["state"] == "cancelled"
    })
    .await;
    assert_eq!(
        r_cancel_ev.payload["error_code"],
        "TRANSFER_CANCELLED_LOCAL"
    );
    assert_staging_clean(&r_recv);

    // Shut down sender and restart on the SAME `DataDirLayout` to verify `airdrop` disabled state persists!
    sender.shutdown_drain().await.unwrap();
    receiver.shutdown_drain().await.unwrap();

    let restarted = HostedRuntime::start_with_options(
        s_layout.clone(),
        RuntimeOwnerKind::Daemon,
        HostedRuntimeOptions {
            bind_ipc: false,
            default_receive_dir: None,
            device_kind: DeviceKind::Desktop,
        },
    )
    .await
    .unwrap();
    assert!(
        restarted.airdrop_listen_addr().is_none(),
        "disabled airdrop adapter must stay stopped across restart"
    );
    assert!(restarted.airdrop_protocol().is_none());

    let adapters = restarted
        .dispatch_local(req("adapters", ControlMethod::AdapterList, None))
        .await
        .result
        .unwrap();
    let ad_state = adapters
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["protocol"] == "airdrop")
        .expect("airdrop adapter present");
    assert_eq!(ad_state["enabled"], false);
    assert_eq!(ad_state["status"], "disabled");

    // Re-enabling `airdrop` dynamically re-binds the HTTPS AirDrop server!
    let reenable = restarted
        .dispatch_local(req(
            "reenable",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "airdrop", "enabled": true })),
        ))
        .await;
    assert!(reenable.ok, "re-enable failed: {:?}", reenable.error);
    assert!(restarted.airdrop_listen_addr().is_some());
    assert_eq!(restarted.airdrop_protocol().as_deref(), Some("https"));

    restarted.shutdown_drain().await.unwrap();
}
