use std::fs;
use std::path::Path;
use std::sync::{Arc, Once};
use std::time::Duration;

use dazzdrop_core::{
    ClientKind, ConflictResolution, ErrorCode, RuntimeOwnerKind, TransferState, TrustLevel,
};
use dazzdrop_engine::{connect_hosted_ipc, HostedRuntime};
use dazzdrop_protocol::{
    sha256_hex, ControlMethod, ControlRequest, EventEnvelope, EventKind, IdentityKeypair,
};
use dazzdrop_storage::{DataDirLayout, STAGING_DIR_NAME};
use dazzdrop_transport::LocalIpcTransportClient;
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

fn init_lan_test_env() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        std::env::set_var("DAZZDROP_DISABLE_MDNS", "1");
        std::env::set_var("DAZZDROP_LAN_BIND", "127.0.0.1:0");
    });
}

fn req(id: &str, method: ControlMethod, params: Option<Value>) -> ControlRequest {
    ControlRequest::new(id, method, params)
}

struct TestNode {
    _tmp: TempDir,
    layout: DataDirLayout,
    recv_dir: std::path::PathBuf,
    host: Arc<HostedRuntime>,
    device_id: String,
    public_key: String,
    key_fingerprint: String,
}

impl TestNode {
    async fn start(display_name: &str) -> Self {
        init_lan_test_env();
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let recv_dir = tmp.path().join("receive");
        fs::create_dir_all(&recv_dir).unwrap();
        let layout = DataDirLayout::new(&data_dir).unwrap();

        let host = Arc::new(
            HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon)
                .await
                .unwrap(),
        );

        let name_resp = host
            .dispatch_local(req(
                "init-name",
                ControlMethod::IdentityUpdateDisplayName,
                Some(json!({ "display_name": display_name })),
            ))
            .await;
        assert!(name_resp.ok, "update name failed: {:?}", name_resp.error);
        let id_val = name_resp.result.unwrap();

        let set_resp = host
            .dispatch_local(req(
                "init-settings",
                ControlMethod::SettingsUpdate,
                Some(json!({
                    "receive_directory": recv_dir.to_str().unwrap(),
                    "auto_accept_policy": "always_ask",
                    "conflict_policy": "auto_rename",
                    "offer_timeout_seconds": 30
                })),
            ))
            .await;
        assert!(set_resp.ok, "update settings failed: {:?}", set_resp.error);

        Self {
            _tmp: tmp,
            layout,
            recv_dir,
            host,
            device_id: id_val["device_id"].as_str().unwrap().to_string(),
            public_key: id_val["public_key"].as_str().unwrap().to_string(),
            key_fingerprint: id_val["key_fingerprint"].as_str().unwrap().to_string(),
        }
    }

    async fn subscribe_ipc(&self) -> LocalIpcTransportClient {
        let client = connect_hosted_ipc(&self.layout, None, ClientKind::Desktop, true)
            .await
            .unwrap();
        let sub = client
            .call(req("sub", ControlMethod::EventsSubscribe, None))
            .await
            .unwrap();
        assert!(sub.ok, "subscribe failed: {:?}", sub.error);
        // Drain initial runtime.snapshot event so callers wait for subsequent live events.
        let snap = tokio::time::timeout(Duration::from_secs(3), client.recv_event())
            .await
            .unwrap()
            .expect("expected initial runtime.snapshot");
        assert_eq!(snap.event, EventKind::RuntimeSnapshot);
        client
    }

    async fn shutdown(self) {
        self.host.shutdown_drain().await.unwrap();
    }
}

async fn wait_for_event<F>(
    client: &LocalIpcTransportClient,
    timeout: Duration,
    mut predicate: F,
) -> EventEnvelope
where
    F: FnMut(&EventEnvelope) -> bool,
{
    tokio::time::timeout(timeout, async {
        loop {
            let ev = client
                .recv_event()
                .await
                .expect("event stream closed before expected event arrived");
            if predicate(&ev) {
                return ev;
            }
        }
    })
    .await
    .expect("timed out waiting for expected runtime event")
}

async fn wait_for_transfer_state(
    host: &HostedRuntime,
    transfer_id: &str,
    expected: TransferState,
) -> Value {
    let expected_str = expected.as_str();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let resp = host
            .dispatch_local(req(
                "poll-tr",
                ControlMethod::TransferGet,
                Some(json!({ "transfer_id": transfer_id })),
            ))
            .await;
        if resp.ok {
            let val = resp.result.unwrap();
            if val["state"].as_str() == Some(expected_str) {
                return val;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for transfer {transfer_id} to reach state {expected_str}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn pair_nodes_via_qr(alice: &TestNode, bob: &TestNode) -> String {
    let bob_ipc = bob.subscribe_ipc().await;
    let alice_ipc = alice.subscribe_ipc().await;

    let inv_resp = bob
        .host
        .dispatch_local(req(
            "pair-inv",
            ControlMethod::PairingCreateInvitation,
            Some(json!({ "ttl_seconds": 120 })),
        ))
        .await;
    assert!(
        inv_resp.ok,
        "pairing.create_invitation failed: {:?}",
        inv_resp.error
    );
    let inv = inv_resp.result.unwrap();
    let qr_payload = inv["qr_payload"].as_str().unwrap().to_string();
    let inv_pairing_id = inv["pairing_id"].as_str().unwrap().to_string();

    let join_resp = alice
        .host
        .dispatch_local(req(
            "pair-join",
            ControlMethod::PairingJoin,
            Some(json!({ "qr_payload": qr_payload })),
        ))
        .await;
    assert!(join_resp.ok, "pairing.join failed: {:?}", join_resp.error);
    let join_val = join_resp.result.unwrap();
    let alice_pairing_id = join_val["pairing_id"].as_str().unwrap().to_string();
    let alice_sas = join_val["sas_code"].as_str().unwrap().to_string();
    assert_eq!(alice_pairing_id, inv_pairing_id);
    assert_eq!(join_val["peer_device_id"].as_str().unwrap(), bob.device_id);
    assert_eq!(
        join_val["peer_key_fingerprint"].as_str().unwrap(),
        bob.key_fingerprint
    );

    let req_ev = wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::PairingRequested
    })
    .await;
    let bob_pairing_id = req_ev.payload["pairing_id"].as_str().unwrap().to_string();
    let bob_sas = req_ev.payload["sas_code"].as_str().unwrap().to_string();
    assert_eq!(bob_pairing_id, inv_pairing_id);
    assert_eq!(alice_sas, bob_sas, "both peers must derive identical SAS");

    let (confirm_a, confirm_b) = tokio::join!(
        alice.host.dispatch_local(req(
            "confirm-a",
            ControlMethod::PairingConfirm,
            Some(json!({ "pairing_id": alice_pairing_id })),
        )),
        bob.host.dispatch_local(req(
            "confirm-b",
            ControlMethod::PairingConfirm,
            Some(json!({
                "pairing_id": bob_pairing_id,
                "expected_key_fingerprint": alice.key_fingerprint,
            })),
        )),
    );
    assert!(confirm_a.ok, "confirm_a failed: {:?}", confirm_a.error);
    assert!(confirm_b.ok, "confirm_b failed: {:?}", confirm_b.error);

    let done_a = wait_for_event(&alice_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::PairingCompleted
    })
    .await;
    let done_b = wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::PairingCompleted
    })
    .await;
    assert_eq!(done_a.payload["device_id"], bob.device_id);
    assert_eq!(done_b.payload["device_id"], alice.device_id);

    alice_ipc.close().await;
    bob_ipc.close().await;
    alice_sas
}

fn assert_staging_clean(recv_dir: &Path) {
    let staging_root = recv_dir.join(STAGING_DIR_NAME);
    if staging_root.exists() {
        let remaining: Vec<_> = fs::read_dir(&staging_root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            remaining.is_empty(),
            "expected clean empty .dazzdrop-staging, found {:?}",
            remaining
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_1_discovery_probe_endpoint_and_list_devices() {
    let alice = TestNode::start("Alice Mac").await;
    let bob = TestNode::start("Bob Mac Studio").await;
    let alice_ipc = alice.subscribe_ipc().await;

    let bob_endpoint = bob.host.lan_listen_addr().to_string();
    let probe_resp = alice
        .host
        .dispatch_local(req(
            "probe-1",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({ "endpoint": bob_endpoint })),
        ))
        .await;
    assert!(
        probe_resp.ok,
        "probe_endpoint failed: {:?}",
        probe_resp.error
    );
    let dev = probe_resp.result.unwrap();
    assert_eq!(dev["device_id"], bob.device_id);
    assert_eq!(dev["display_name"], "Bob Mac Studio");
    assert_eq!(dev["preferred_protocol"], "dazzdrop");
    assert_eq!(dev["trust_level"], "untrusted");
    assert_eq!(dev["key_mismatch"], false);
    assert_eq!(dev["endpoints"][0]["protocol"], "dazzdrop");
    assert_eq!(
        dev["endpoints"][0]["available_channels"],
        json!(["lan_direct"])
    );
    assert_eq!(dev["endpoints"][0]["address_hint"], bob_endpoint);

    let disc_ev = wait_for_event(&alice_ipc, Duration::from_secs(3), |ev| {
        ev.event == EventKind::DeviceDiscovered
    })
    .await;
    assert_eq!(disc_ev.payload["device"]["device_id"], bob.device_id);

    // Update Bob's display name and re-probe using { host, port } form -> device.updated.
    let rename = bob
        .host
        .dispatch_local(req(
            "bob-rename",
            ControlMethod::IdentityUpdateDisplayName,
            Some(json!({ "display_name": "Bob Studio Updated" })),
        ))
        .await;
    assert!(rename.ok);

    let bob_addr = bob.host.lan_listen_addr();
    let probe2 = alice
        .host
        .dispatch_local(req(
            "probe-2",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({ "host": bob_addr.ip().to_string(), "port": bob_addr.port() })),
        ))
        .await;
    assert!(probe2.ok);
    assert_eq!(probe2.result.unwrap()["display_name"], "Bob Studio Updated");

    let upd_ev = wait_for_event(&alice_ipc, Duration::from_secs(3), |ev| {
        ev.event == EventKind::DeviceUpdated
    })
    .await;
    assert_eq!(
        upd_ev.payload["device"]["display_name"],
        "Bob Studio Updated"
    );

    // discovery.list_devices returns the live probed device.
    let list_resp = alice
        .host
        .dispatch_local(req("list-1", ControlMethod::DiscoveryListDevices, None))
        .await;
    assert!(list_resp.ok);
    let list = list_resp.result.unwrap();
    let arr = list.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["device_id"], bob.device_id);
    assert_eq!(arr[0]["display_name"], "Bob Studio Updated");

    alice_ipc.close().await;
    alice.shutdown().await;
    bob.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn test_2_qr_pairing_mutual_confirm_and_reject() {
    let alice = TestNode::start("Alice Laptop").await;
    let bob = TestNode::start("Bob Desktop").await;

    let sas = pair_nodes_via_qr(&alice, &bob).await;
    assert_eq!(sas.len(), 7);
    assert_eq!(sas.as_bytes()[3], b'-');

    // Verify TrustRecord(Trusted) persisted in BOTH db.sqlite3 databases!
    let alice_trust = alice
        .host
        .dispatch_local(req("tl-a", ControlMethod::TrustList, None))
        .await
        .result
        .unwrap();
    let alice_records = alice_trust.as_array().unwrap();
    assert_eq!(alice_records.len(), 1);
    assert_eq!(alice_records[0]["device_id"], bob.device_id);
    assert_eq!(alice_records[0]["trust_level"], "trusted");
    assert_eq!(alice_records[0]["pinned_public_key"], bob.public_key);
    assert_eq!(alice_records[0]["key_fingerprint"], bob.key_fingerprint);
    assert!(alice_records[0]["paired_at"].as_u64().is_some());
    assert!(alice_records[0]["last_verified_at"].as_u64().is_some());

    let bob_trust = bob
        .host
        .dispatch_local(req("tl-b", ControlMethod::TrustList, None))
        .await
        .result
        .unwrap();
    let bob_records = bob_trust.as_array().unwrap();
    assert_eq!(bob_records.len(), 1);
    assert_eq!(bob_records[0]["device_id"], alice.device_id);
    assert_eq!(bob_records[0]["trust_level"], "trusted");
    assert_eq!(bob_records[0]["pinned_public_key"], alice.public_key);
    assert_eq!(bob_records[0]["key_fingerprint"], alice.key_fingerprint);

    // Live device list on Alice now reflects trust_level = trusted.
    let devs = alice
        .host
        .dispatch_local(req("dl-a", ControlMethod::DiscoveryListDevices, None))
        .await
        .result
        .unwrap();
    assert_eq!(devs[0]["trust_level"], "trusted");

    // Also verify pairing.reject emits pairing.failed(PAIRING_REJECTED_BY_USER)
    // and tampered QR public key fails with PAIRING_VERIFICATION_FAILED.
    let charlie = TestNode::start("Charlie").await;
    let charlie_ipc = charlie.subscribe_ipc().await;
    let bob_ipc = bob.subscribe_ipc().await;

    let inv2 = bob
        .host
        .dispatch_local(req("inv-2", ControlMethod::PairingCreateInvitation, None))
        .await
        .result
        .unwrap();
    let qr2 = inv2["qr_payload"].as_str().unwrap().to_string();

    // Tamper QR pk -> PAIRING_VERIFICATION_FAILED
    let fake_kp = IdentityKeypair::generate();
    let tampered_qr = qr2.replace(
        &url_encode_simple(&bob.public_key),
        &url_encode_simple(&fake_kp.public_key_b64()),
    );
    let bad_join = charlie
        .host
        .dispatch_local(req(
            "bad-join",
            ControlMethod::PairingJoin,
            Some(json!({ "qr_payload": tampered_qr })),
        ))
        .await;
    assert!(!bad_join.ok);
    assert_eq!(
        bad_join.error.unwrap().error_code,
        ErrorCode::PairingVerificationFailed
    );

    // Real join followed by reject on Bob
    let inv3 = bob
        .host
        .dispatch_local(req("inv-3", ControlMethod::PairingCreateInvitation, None))
        .await
        .result
        .unwrap();
    let inv3_pid = inv3["pairing_id"].as_str().unwrap().to_string();
    let qr3 = inv3["qr_payload"].as_str().unwrap().to_string();
    let join3 = charlie
        .host
        .dispatch_local(req(
            "join-3",
            ControlMethod::PairingJoin,
            Some(json!({ "qr_payload": qr3 })),
        ))
        .await;
    assert!(join3.ok);

    let req3 = wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::PairingRequested && ev.payload["pairing_id"] == inv3_pid
    })
    .await;
    let pid3 = req3.payload["pairing_id"].as_str().unwrap().to_string();

    let rej = bob
        .host
        .dispatch_local(req(
            "rej-3",
            ControlMethod::PairingReject,
            Some(json!({ "pairing_id": pid3 })),
        ))
        .await;
    assert!(rej.ok, "pairing.reject failed: {:?}", rej.error);

    let fail_ev = wait_for_event(&charlie_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::PairingFailed
    })
    .await;
    assert_eq!(fail_ev.payload["error_code"], "PAIRING_REJECTED_BY_USER");

    charlie_ipc.close().await;
    bob_ipc.close().await;
    charlie.shutdown().await;
    alice.shutdown().await;
    bob.shutdown().await;
}

fn url_encode_simple(s: &str) -> String {
    let mut out = String::new();
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

#[cfg(unix)]
#[tokio::test]
async fn test_3_manual_accept_file_nested_dir_text_and_single_winner_arbitration() {
    let alice = TestNode::start("Alice Sender").await;
    let bob = TestNode::start("Bob Receiver").await;
    let alice_ipc = alice.subscribe_ipc().await;
    let bob_ipc = bob.subscribe_ipc().await;

    // Alice discovers Bob via probe_endpoint.
    let probe = alice
        .host
        .dispatch_local(req(
            "probe",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({ "endpoint": bob.host.lan_listen_addr().to_string() })),
        ))
        .await;
    assert!(probe.ok);

    // Prepare multi-chunk binary file + nested directory + empty subdir + UTF-8 text.
    let src_tmp = tempdir().unwrap();
    let bin_path = src_tmp.path().join("payload.bin");
    let bin_data: Vec<u8> = (0..(600 * 1024)).map(|i| (i % 251) as u8).collect();
    let expected_bin_sha = sha256_hex(&bin_data);
    fs::write(&bin_path, &bin_data).unwrap();

    let dir_root = src_tmp.path().join("project");
    let nested_dir = dir_root.join("sub").join("deep");
    let empty_dir = dir_root.join("empty_folder");
    fs::create_dir_all(&nested_dir).unwrap();
    fs::create_dir_all(&empty_dir).unwrap();
    let root_note = b"root level note";
    let deep_note = b"deep nested file content 12345";
    fs::write(dir_root.join("readme.txt"), root_note).unwrap();
    fs::write(nested_dir.join("deep.txt"), deep_note).unwrap();

    let text_msg = "DazzDrop E2E 你好 🚀";
    let expected_text_sha = sha256_hex(text_msg.as_bytes());

    // Verify symlink rejection & missing source file rejection.
    let sym_path = src_tmp.path().join("evil_link");
    std::os::unix::fs::symlink(&bin_path, &sym_path).unwrap();
    let sym_resp = alice
        .host
        .dispatch_local(req(
            "send-sym",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "file", "source_path": sym_path.to_str().unwrap() }],
            })),
        ))
        .await;
    assert!(!sym_resp.ok);
    assert_eq!(
        sym_resp.error.unwrap().error_code,
        ErrorCode::PathSymlinkRejected
    );

    let missing_resp = alice
        .host
        .dispatch_local(req(
            "send-missing",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "file", "source_path": src_tmp.path().join("nope.txt").to_str().unwrap() }],
            })),
        ))
        .await;
    assert!(!missing_resp.ok);
    assert_eq!(
        missing_resp.error.unwrap().error_code,
        ErrorCode::StorageItemNotFound
    );

    // Send real multi-item transfer (file + nested directory + UTF-8 text).
    let send_resp = alice
        .host
        .dispatch_local(req(
            "send-1",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [
                    { "kind": "file", "source_path": bin_path.to_str().unwrap() },
                    { "kind": "directory", "source_path": dir_root.to_str().unwrap() },
                    { "kind": "text", "name": "greeting", "inline_text": text_msg },
                ],
            })),
        ))
        .await;
    assert!(
        send_resp.ok,
        "create_and_send failed: {:?}",
        send_resp.error
    );
    let sent_val = send_resp.result.unwrap();
    assert_eq!(sent_val["state"], "offering");
    let transfer_id = sent_val["transfer_id"].as_str().unwrap().to_string();

    // Bob receives transfer.offer_received (auto_accepted: false).
    let offer_ev = wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    assert_eq!(offer_ev.payload["auto_accepted"], false);
    assert_eq!(offer_ev.payload["transfer"]["transfer_id"], transfer_id);

    // Concurrent duplicate accept on Bob: single winner succeeds, second gets STALE_OPERATION_REJECTED!
    let (acc1, acc2) = tokio::join!(
        bob.host.dispatch_local(req(
            "acc-1",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": transfer_id })),
        )),
        bob.host.dispatch_local(req(
            "acc-2",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": transfer_id })),
        )),
    );
    let (winner, loser) = if acc1.ok { (acc1, acc2) } else { (acc2, acc1) };
    assert!(winner.ok, "expected one accept winner");
    assert!(!loser.ok, "expected second concurrent accept to lose");
    assert_eq!(
        loser.error.unwrap().error_code,
        ErrorCode::StaleOperationRejected
    );

    // Wait for transfer.completed on BOTH Alice and Bob.
    let done_a = wait_for_event(&alice_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == transfer_id
    })
    .await;
    let done_b = wait_for_event(&bob_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == transfer_id
    })
    .await;
    assert_eq!(done_a.payload["direction"], "outgoing");
    assert_eq!(done_b.payload["direction"], "incoming");

    // Verify byte-for-byte file equality, nested directories, SHA-256, inline text, and clean staging.
    assert_eq!(
        fs::read(bob.recv_dir.join("payload.bin")).unwrap(),
        bin_data
    );
    assert_eq!(
        fs::read(bob.recv_dir.join("project/readme.txt")).unwrap(),
        root_note
    );
    assert_eq!(
        fs::read(bob.recv_dir.join("project/sub/deep/deep.txt")).unwrap(),
        deep_note
    );
    assert!(bob.recv_dir.join("project/empty_folder").is_dir());

    let bob_tr = bob
        .host
        .dispatch_local(req(
            "get-b",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": transfer_id })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(bob_tr["state"], "completed");
    let bob_items = bob_tr["items"].as_array().unwrap();
    let bin_item = bob_items
        .iter()
        .find(|i| i["name"] == "payload.bin")
        .unwrap();
    assert_eq!(bin_item["sha256"], expected_bin_sha);
    assert_eq!(
        bin_item["final_path"],
        bob.recv_dir.join("payload.bin").to_str().unwrap()
    );

    let text_item = bob_items.iter().find(|i| i["kind"] == "text").unwrap();
    assert_eq!(text_item["inline_text"], text_msg);
    assert_eq!(text_item["sha256"], expected_text_sha);

    assert_staging_clean(&bob.recv_dir);

    alice_ipc.close().await;
    bob_ipc.close().await;
    alice.shutdown().await;
    bob.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn test_4_trusted_only_auto_accept_fast_path_and_never_receive() {
    let alice = TestNode::start("Alice Trusted").await;
    let bob = TestNode::start("Bob AutoAccept").await;

    // Pair Alice & Bob mutually so Alice is Trusted on Bob.
    pair_nodes_via_qr(&alice, &bob).await;

    // Set Bob to AutoAcceptPolicy::TrustedOnly with generous byte cap.
    let set_auto = bob
        .host
        .dispatch_local(req(
            "bob-auto",
            ControlMethod::SettingsUpdate,
            Some(json!({
                "auto_accept_policy": "trusted_only",
                "max_auto_accept_bytes": 10_000_000
            })),
        ))
        .await;
    assert!(set_auto.ok);

    let bob_ipc = bob.subscribe_ipc().await;
    let alice_ipc = alice.subscribe_ipc().await;

    let src_tmp = tempdir().unwrap();
    let file_path = src_tmp.path().join("auto_file.txt");
    let content = b"auto-accepted over E2E encrypted DazzDrop LAN!";
    fs::write(&file_path, content).unwrap();

    // Exercise create_draft -> submit_draft flow!
    let draft = alice
        .host
        .dispatch_local(req(
            "draft-1",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "file", "source_path": file_path.to_str().unwrap() }]
            })),
        ))
        .await;
    assert!(draft.ok);
    let transfer_id = draft.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    let submit = alice
        .host
        .dispatch_local(req(
            "submit-1",
            ControlMethod::TransferSubmitDraft,
            Some(json!({
                "transfer_id": transfer_id,
                "target": { "peer_device_id": bob.device_id }
            })),
        ))
        .await;
    assert!(submit.ok, "submit_draft failed: {:?}", submit.error);

    // WITHOUT calling transfer.accept, Bob auto-accepts and completes!
    let offer_ev = wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
    })
    .await;
    assert_eq!(offer_ev.payload["auto_accepted"], true);

    wait_for_event(&bob_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == transfer_id
    })
    .await;
    wait_for_event(&alice_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == transfer_id
    })
    .await;

    assert_eq!(
        fs::read(bob.recv_dir.join("auto_file.txt")).unwrap(),
        content
    );
    assert_staging_clean(&bob.recv_dir);

    // Switch Bob to NeverReceive -> Alice's offer is rejected with TRANSFER_REJECTED_BY_POLICY.
    assert!(
        bob.host
            .dispatch_local(req(
                "bob-never",
                ControlMethod::SettingsUpdate,
                Some(json!({ "auto_accept_policy": "never_receive" })),
            ))
            .await
            .ok
    );

    let send2 = alice
        .host
        .dispatch_local(req(
            "send-never",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "text", "inline_text": "blocked by policy" }],
            })),
        ))
        .await;
    assert!(send2.ok);
    let tid2 = send2.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();
    let tr2 = wait_for_transfer_state(&alice.host, &tid2, TransferState::Rejected).await;
    assert_eq!(tr2["error_code"], "TRANSFER_REJECTED_BY_POLICY");

    alice_ipc.close().await;
    bob_ipc.close().await;
    alice.shutdown().await;
    bob.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn test_5_auto_rename_offer_reject_cancel_and_trust_key_mismatch() {
    let alice = TestNode::start("Alice Edge").await;
    let bob = TestNode::start("Bob Edge").await;

    // Pair Alice & Bob first.
    pair_nodes_via_qr(&alice, &bob).await;

    let bob_ipc = bob.subscribe_ipc().await;
    let alice_ipc = alice.subscribe_ipc().await;

    // --- A. ConflictPolicy::AutoRename ---
    let existing_target = bob.recv_dir.join("report.txt");
    fs::write(&existing_target, b"original-file").unwrap();

    let src_tmp = tempdir().unwrap();
    let src_report = src_tmp.path().join("report.txt");
    fs::write(&src_report, b"incoming-new-report").unwrap();

    let send_rename = alice
        .host
        .dispatch_local(req(
            "send-ren",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "file", "source_path": src_report.to_str().unwrap() }],
            })),
        ))
        .await;
    assert!(send_rename.ok);
    let tid_ren = send_rename.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] == tid_ren
    })
    .await;

    let acc_ren = bob
        .host
        .dispatch_local(req(
            "acc-ren",
            ControlMethod::TransferAccept,
            Some(json!({
                "transfer_id": tid_ren,
                "conflict_policy": "auto_rename"
            })),
        ))
        .await;
    assert!(acc_ren.ok);

    wait_for_event(&bob_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid_ren
    })
    .await;
    wait_for_event(&alice_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid_ren
    })
    .await;

    // Original file untouched; incoming committed as `report (1).txt`.
    assert_eq!(fs::read(&existing_target).unwrap(), b"original-file");
    let renamed_path = bob.recv_dir.join("report (1).txt");
    assert_eq!(fs::read(&renamed_path).unwrap(), b"incoming-new-report");

    let tr_ren = bob
        .host
        .dispatch_local(req(
            "get-ren",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": tid_ren })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(
        tr_ren["items"][0]["conflict_resolution"],
        ConflictResolution::Renamed.as_str()
    );
    assert_eq!(
        tr_ren["items"][0]["final_path"],
        renamed_path.to_str().unwrap()
    );
    assert_staging_clean(&bob.recv_dir);

    // --- B. OfferReject -> TRANSFER_REJECTED_BY_USER on both peers ---
    let send_rej = alice
        .host
        .dispatch_local(req(
            "send-rej",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "text", "inline_text": "please reject me" }],
            })),
        ))
        .await;
    assert!(send_rej.ok);
    let tid_rej = send_rej.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] == tid_rej
    })
    .await;

    let rej_resp = bob
        .host
        .dispatch_local(req(
            "rej-1",
            ControlMethod::TransferReject,
            Some(json!({ "transfer_id": tid_rej })),
        ))
        .await;
    assert!(rej_resp.ok);
    assert_eq!(rej_resp.result.unwrap()["state"], "rejected");

    let alice_rej = wait_for_transfer_state(&alice.host, &tid_rej, TransferState::Rejected).await;
    assert_eq!(alice_rej["error_code"], "TRANSFER_REJECTED_BY_USER");

    // --- C. Live Cancel while waiting acceptance ---
    let send_can = alice
        .host
        .dispatch_local(req(
            "send-can",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "text", "inline_text": "cancel me" }],
            })),
        ))
        .await;
    assert!(send_can.ok);
    let tid_can = send_can.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] == tid_can
    })
    .await;

    let cancel_resp = alice
        .host
        .dispatch_local(req(
            "can-1",
            ControlMethod::TransferCancel,
            Some(json!({ "transfer_id": tid_can })),
        ))
        .await;
    assert!(cancel_resp.ok);
    assert_eq!(cancel_resp.result.unwrap()["state"], "cancelled");

    let bob_can = wait_for_transfer_state(&bob.host, &tid_can, TransferState::Cancelled).await;
    assert_eq!(bob_can["error_code"], "TRANSFER_CANCELLED_REMOTE");

    // --- D. TRUST_KEY_MISMATCH blocking (emitting trust.key_mismatch with observed_public_key) ---
    // Pin a different public key for Bob on Alice to simulate Bob rotating keys / MITM.
    let rogue_key = IdentityKeypair::generate().public_key_b64();
    let pin_resp = alice
        .host
        .dispatch_local(req(
            "pin-mismatch",
            ControlMethod::TrustSetLevel,
            Some(json!({
                "device_id": bob.device_id,
                "trust_level": "trusted",
                "reset_key_pinning": true,
                "expected_public_key": rogue_key,
            })),
        ))
        .await;
    assert!(pin_resp.ok);

    // Outgoing transfer attempt from Alice -> Bob must be blocked with TRUST_KEY_MISMATCH
    // and emit trust.key_mismatch carrying Bob's actual observed_public_key!
    let mismatch_send = alice
        .host
        .dispatch_local(req(
            "send-mm",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "text", "inline_text": "must not send" }],
            })),
        ))
        .await;
    assert!(!mismatch_send.ok);
    let mm_err = mismatch_send.error.unwrap();
    assert_eq!(mm_err.error_code, ErrorCode::TrustKeyMismatch);
    assert_eq!(
        mm_err.details.as_ref().unwrap()["observed_public_key"],
        bob.public_key
    );

    let mm_ev = wait_for_event(&alice_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TrustKeyMismatch
    })
    .await;
    assert_eq!(mm_ev.payload["device_id"], bob.device_id);
    assert_eq!(mm_ev.payload["observed_public_key"], bob.public_key);
    assert_eq!(mm_ev.payload["observed_fingerprint"], bob.key_fingerprint);

    // Re-pinning to the observed_public_key clears mismatch, then blocking Alice on Bob
    // rejects offers with TRUST_PEER_BLOCKED without creating an incoming Transfer.
    let fix_pin = alice
        .host
        .dispatch_local(req(
            "fix-pin",
            ControlMethod::TrustSetLevel,
            Some(json!({
                "device_id": bob.device_id,
                "trust_level": "trusted",
                "reset_key_pinning": true,
                "expected_public_key": bob.public_key,
            })),
        ))
        .await;
    assert!(fix_pin.ok);

    let block_alice = bob
        .host
        .dispatch_local(req(
            "block-alice",
            ControlMethod::TrustSetLevel,
            Some(json!({
                "device_id": alice.device_id,
                "trust_level": TrustLevel::Blocked,
            })),
        ))
        .await;
    assert!(block_alice.ok);

    let blocked_send = alice
        .host
        .dispatch_local(req(
            "send-blk",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "text", "inline_text": "blocked peer" }],
            })),
        ))
        .await;
    assert!(blocked_send.ok);
    let tid_blk = blocked_send.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();
    let alice_blk = wait_for_transfer_state(&alice.host, &tid_blk, TransferState::Rejected).await;
    assert_eq!(alice_blk["error_code"], "TRUST_PEER_BLOCKED");

    // Verify Bob NEVER created an incoming Transfer for the blocked peer!
    let bob_blk_get = bob
        .host
        .dispatch_local(req(
            "get-blk",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": tid_blk })),
        ))
        .await;
    assert!(!bob_blk_get.ok);
    assert_eq!(
        bob_blk_get.error.unwrap().error_code,
        ErrorCode::TransferNotFound
    );

    alice_ipc.close().await;
    bob_ipc.close().await;
    alice.shutdown().await;
    bob.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn test_6_lan_receive_auto_creates_missing_receive_directory() {
    let alice = TestNode::start("Alice MissingDir").await;
    let bob = TestNode::start("Bob MissingDir").await;

    pair_nodes_via_qr(&alice, &bob).await;

    let bob_ipc = bob.subscribe_ipc().await;
    let alice_ipc = alice.subscribe_ipc().await;

    let src_tmp = tempdir().unwrap();
    let src_file = src_tmp.path().join("lan-missing-dir.bin");
    let payload: Vec<u8> = (0..(64 * 1024))
        .map(|i| ((i * 31 + 7) % 251) as u8)
        .collect();
    fs::write(&src_file, &payload).unwrap();

    // 1. Delete Bob's configured receive_directory before accepting an incoming LAN offer.
    fs::remove_dir_all(&bob.recv_dir).unwrap();
    assert!(!bob.recv_dir.exists());

    let send1 = alice
        .host
        .dispatch_local(req(
            "send-lan-missing-1",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "file", "source_path": src_file.to_str().unwrap() }],
            })),
        ))
        .await;
    assert!(send1.ok, "send1 failed: {:?}", send1.error);
    let tid1 = send1.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    wait_for_event(&bob_ipc, Duration::from_secs(5), |ev| {
        ev.event == EventKind::TransferOfferReceived
            && ev.payload["transfer"]["transfer_id"] == tid1
    })
    .await;

    let acc1 = bob
        .host
        .dispatch_local(req(
            "acc-lan-missing-1",
            ControlMethod::TransferAccept,
            Some(json!({ "transfer_id": tid1 })),
        ))
        .await;
    assert!(acc1.ok, "transfer.accept failed: {:?}", acc1.error);

    wait_for_event(&bob_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid1
    })
    .await;
    wait_for_event(&alice_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid1
    })
    .await;

    assert!(bob.recv_dir.is_dir());
    assert_eq!(
        fs::read(bob.recv_dir.join("lan-missing-dir.bin")).unwrap(),
        payload
    );
    assert_staging_clean(&bob.recv_dir);

    // 2. Trusted auto-accept when `receive_directory` has been deleted on disk also auto-creates it.
    let policy_resp = bob
        .host
        .dispatch_local(req(
            "set-trusted-auto",
            ControlMethod::SettingsUpdate,
            Some(json!({ "auto_accept_policy": "trusted_only" })),
        ))
        .await;
    assert!(policy_resp.ok);

    fs::remove_dir_all(&bob.recv_dir).unwrap();
    assert!(!bob.recv_dir.exists());

    let send2 = alice
        .host
        .dispatch_local(req(
            "send-lan-missing-2",
            ControlMethod::TransferCreateAndSend,
            Some(json!({
                "target": { "peer_device_id": bob.device_id },
                "items": [{ "kind": "file", "source_path": src_file.to_str().unwrap() }],
            })),
        ))
        .await;
    assert!(send2.ok, "send2 failed: {:?}", send2.error);
    let tid2 = send2.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    wait_for_event(&bob_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid2
    })
    .await;
    wait_for_event(&alice_ipc, Duration::from_secs(10), |ev| {
        ev.event == EventKind::TransferCompleted && ev.payload["transfer_id"] == tid2
    })
    .await;

    assert!(bob.recv_dir.is_dir());
    assert_eq!(
        fs::read(bob.recv_dir.join("lan-missing-dir.bin")).unwrap(),
        payload
    );
    assert_staging_clean(&bob.recv_dir);

    alice_ipc.close().await;
    bob_ipc.close().await;
    alice.shutdown().await;
    bob.shutdown().await;
}
