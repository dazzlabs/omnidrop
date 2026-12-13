use std::fs;
use std::sync::Once;
use std::time::Duration;

use omnidrop_core::{
    AutoAcceptPolicy, ChannelKind, ClientKind, ConflictPolicy, ErrorCode, ProtocolKind,
    ReceiveSettings, RuntimeOwnerKind, Transfer, TransferDirection, TransferState, TrustLevel,
    WebSessionMode, WebSessionState,
};
use omnidrop_engine::{connect_hosted_ipc, HostedRuntime};
use omnidrop_protocol::{ControlMethod, ControlRequest, EventKind};
use omnidrop_storage::{
    DataDirLayout, SqliteStateStore, StagingPaths, StateStore, WebSessionAuditRecord,
};
use serde_json::json;
use tempfile::tempdir;

fn disable_mdns_for_isolated_tests() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        std::env::set_var("OMNIDROP_DISABLE_MDNS", "1");
    });
}

fn req(id: &str, method: ControlMethod, params: Option<serde_json::Value>) -> ControlRequest {
    ControlRequest::new(id, method, params)
}

#[tokio::test]
async fn persistence_across_restart_and_pin_isolation() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let recv_dir = tmp.path().join("downloads");
    fs::create_dir_all(&recv_dir).unwrap();
    let layout = DataDirLayout::new(&data_dir).unwrap();

    // --- Boot 1 ---
    let host1 = HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon)
        .await
        .unwrap();
    assert_eq!(host1.runtime_info().epoch, "1");
    assert_eq!(host1.recovery_report().new_epoch, 1);

    // identity.get never exposes private_key_ref
    let id_resp = host1
        .dispatch_local(req("id-1", ControlMethod::IdentityGet, None))
        .await;
    assert!(id_resp.ok);
    let id_val = id_resp.result.unwrap();
    assert!(id_val.get("private_key_ref").is_none());
    let original_device_id = id_val["device_id"].as_str().unwrap().to_string();
    let original_public_key = id_val["public_key"].as_str().unwrap().to_string();
    let original_fingerprint = id_val["key_fingerprint"].as_str().unwrap().to_string();
    assert!(original_fingerprint.starts_with("sha256:"));

    // Blank display_name rejected with INVALID_ARGUMENT
    let bad_name = host1
        .dispatch_local(req(
            "id-bad",
            ControlMethod::IdentityUpdateDisplayName,
            Some(json!({ "display_name": "   " })),
        ))
        .await;
    assert!(!bad_name.ok);
    assert_eq!(
        bad_name.error.unwrap().error_code,
        ErrorCode::InvalidArgument
    );

    // Valid display_name persisted
    let ok_name = host1
        .dispatch_local(req(
            "id-2",
            ControlMethod::IdentityUpdateDisplayName,
            Some(json!({ "display_name": "  Studio MacBook  " })),
        ))
        .await;
    assert!(ok_name.ok);
    let ok_name_val = ok_name.result.unwrap();
    assert_eq!(ok_name_val["display_name"], "Studio MacBook");
    assert!(ok_name_val.get("private_key_ref").is_none());

    // settings.update rejects relative receive_directory
    let rel_dir_resp = host1
        .dispatch_local(req(
            "set-rel",
            ControlMethod::SettingsUpdate,
            Some(json!({ "receive_directory": "relative/downloads" })),
        ))
        .await;
    assert!(!rel_dir_resp.ok);
    assert_eq!(
        rel_dir_resp.error.unwrap().error_code,
        ErrorCode::InvalidArgument
    );

    // settings.update rejects require_pin without configured PIN or non-empty pin
    let missing_pin_resp = host1
        .dispatch_local(req(
            "set-pin-missing",
            ControlMethod::SettingsUpdate,
            Some(json!({
                "protocol_configs": [
                    { "protocol": "localsend", "require_pin": true }
                ]
            })),
        ))
        .await;
    assert!(!missing_pin_resp.ok);
    assert_eq!(
        missing_pin_resp.error.unwrap().error_code,
        ErrorCode::InvalidArgument
    );

    // settings.update rejects require_pin on omnidrop (supports_pin_verification == false)
    let unsupported_pin_resp = host1
        .dispatch_local(req(
            "set-pin-unsup",
            ControlMethod::SettingsUpdate,
            Some(json!({
                "protocol_configs": [
                    { "protocol": "omnidrop", "require_pin": true, "pin": "1234" }
                ]
            })),
        ))
        .await;
    assert!(!unsupported_pin_resp.ok);
    assert_eq!(
        unsupported_pin_resp.error.unwrap().error_code,
        ErrorCode::AdapterCapabilityUnsupported
    );

    // settings.update persists receive_directory, policies, and write-only localsend PIN
    let update_resp = host1
        .dispatch_local(req(
            "set-ok",
            ControlMethod::SettingsUpdate,
            Some(json!({
                "receive_directory": recv_dir.to_str().unwrap(),
                "auto_accept_policy": "trusted_only",
                "conflict_policy": "overwrite",
                "max_auto_accept_bytes": 1048576,
                "protocol_configs": [
                    { "protocol": "localsend", "enabled": true, "require_pin": true, "pin": "847291" }
                ]
            })),
        ))
        .await;
    assert!(update_resp.ok, "unexpected error: {:?}", update_resp.error);
    let update_json = serde_json::to_string(&update_resp).unwrap();
    assert!(
        !update_json.contains("847291"),
        "raw PIN must never appear in ControlResponse"
    );
    let settings_val = update_resp.result.unwrap();
    assert_eq!(
        settings_val["receive_directory"],
        recv_dir.to_str().unwrap()
    );
    let ls_cfg = settings_val["protocol_configs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["protocol"] == "localsend")
        .unwrap();
    assert_eq!(ls_cfg["require_pin"], true);
    assert_eq!(ls_cfg["pin_configured"], true);

    // Disabling omnidrop is always rejected with INVALID_ARGUMENT
    let disable_od = host1
        .dispatch_local(req(
            "ad-od",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "omnidrop", "enabled": false })),
        ))
        .await;
    assert!(!disable_od.ok);
    assert_eq!(
        disable_od.error.unwrap().error_code,
        ErrorCode::InvalidArgument
    );

    // Disable localsend and verify persistence
    let disable_ls = host1
        .dispatch_local(req(
            "ad-ls",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "localsend", "enabled": false })),
        ))
        .await;
    assert!(disable_ls.ok);
    assert_eq!(disable_ls.result.unwrap()["enabled"], false);

    // Idempotent shutdown_drain cleans up ephemeral IPC artifacts
    host1.shutdown_drain().await.unwrap();
    host1.shutdown_drain().await.unwrap();
    assert!(!layout.ipc_token_path().exists());
    assert!(!layout.ipc_descriptor_path().exists());
    assert!(!layout.ipc_socket_path().exists());
    drop(host1);

    // Verify raw PIN was never written to SQLite db.sqlite3
    let raw_db_bytes = fs::read(layout.db_path()).unwrap();
    assert!(
        !raw_db_bytes.windows(6).any(|w| w == b"847291"),
        "raw PIN must never be stored in db.sqlite3"
    );

    // --- Boot 2 ---
    let host2 = HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon)
        .await
        .unwrap();
    assert_eq!(host2.runtime_info().epoch, "2");
    assert_eq!(host2.recovery_report().new_epoch, 2);

    let id2 = host2
        .dispatch_local(req("id-after", ControlMethod::IdentityGet, None))
        .await
        .result
        .unwrap();
    assert_eq!(id2["device_id"], original_device_id);
    assert_eq!(id2["public_key"], original_public_key);
    assert_eq!(id2["key_fingerprint"], original_fingerprint);
    assert_eq!(id2["display_name"], "Studio MacBook");
    assert_eq!(id2["runtime_epoch"], "2");

    let settings2_resp = host2
        .dispatch_local(req("set-after", ControlMethod::SettingsGet, None))
        .await;
    assert!(settings2_resp.ok);
    let settings2_str = serde_json::to_string(&settings2_resp).unwrap();
    assert!(!settings2_str.contains("847291"));
    let settings2 = settings2_resp.result.unwrap();
    assert_eq!(settings2["receive_directory"], recv_dir.to_str().unwrap());
    assert_eq!(settings2["auto_accept_policy"], "trusted_only");
    assert_eq!(settings2["conflict_policy"], "overwrite");
    assert_eq!(settings2["max_auto_accept_bytes"], 1048576);

    let ls_cfg2 = settings2["protocol_configs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["protocol"] == "localsend")
        .unwrap();
    assert_eq!(ls_cfg2["enabled"], false);
    assert_eq!(ls_cfg2["require_pin"], true);
    assert_eq!(ls_cfg2["pin_configured"], true);

    let adapters2 = host2
        .dispatch_local(req("ad-list", ControlMethod::AdapterList, None))
        .await
        .result
        .unwrap();
    let ls_state2 = adapters2
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["protocol"] == "localsend")
        .unwrap();
    assert_eq!(ls_state2["enabled"], false);
    assert_eq!(ls_state2["status"], "disabled");

    host2.shutdown_drain().await.unwrap();
}

#[tokio::test]
async fn startup_crash_recovery_converges_transfers_and_gcs_orphan_staging() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let recv_dir = tmp.path().join("receive");
    fs::create_dir_all(&recv_dir).unwrap();
    let layout = DataDirLayout::new(&data_dir).unwrap();

    // Seed pre-crash state directly into db.sqlite3 + staging + committed file.
    {
        let store = SqliteStateStore::open_in_data_dir(&layout).unwrap();
        let mut settings = ReceiveSettings::with_defaults(recv_dir.to_str().unwrap(), 1000);
        settings.auto_accept_policy = AutoAcceptPolicy::AlwaysAsk;
        settings.conflict_policy = ConflictPolicy::AutoRename;
        store.save_settings(&settings).await.unwrap();

        let in_flight = Transfer {
            transfer_id: "tr-crashed".into(),
            direction: TransferDirection::Incoming,
            state: TransferState::Transferring,
            protocol: Some(ProtocolKind::Omnidrop),
            target_protocol: None,
            peer_device_id: Some("peer-1".into()),
            peer_display_name: Some("Peer".into()),
            channel: Some(ChannelKind::LanDirect),
            verification_code: None,
            web_session_id: None,
            conflict_policy_applied: Some(ConflictPolicy::AutoRename),
            receive_directory_applied: Some(recv_dir.to_str().unwrap().into()),
            item_count: 1,
            total_bytes: 2048,
            transferred_bytes: 512,
            error_code: None,
            error_message: None,
            expires_at: None,
            created_at: 1000,
            started_at: Some(1100),
            finished_at: None,
        };
        store.save_transfer(&in_flight).await.unwrap();

        let completed = Transfer {
            transfer_id: "tr-done".into(),
            direction: TransferDirection::Incoming,
            state: TransferState::Completed,
            protocol: Some(ProtocolKind::Omnidrop),
            target_protocol: None,
            peer_device_id: Some("peer-1".into()),
            peer_display_name: Some("Peer".into()),
            channel: Some(ChannelKind::LanDirect),
            verification_code: None,
            web_session_id: None,
            conflict_policy_applied: Some(ConflictPolicy::AutoRename),
            receive_directory_applied: Some(recv_dir.to_str().unwrap().into()),
            item_count: 1,
            total_bytes: 12,
            transferred_bytes: 12,
            error_code: None,
            error_message: None,
            expires_at: None,
            created_at: 900,
            started_at: Some(910),
            finished_at: Some(950),
        };
        store.save_transfer(&completed).await.unwrap();

        let open_ws = WebSessionAuditRecord {
            session_id: "ws-crashed".into(),
            mode: WebSessionMode::ReceiveFromWeb,
            channel: ChannelKind::WebLocal,
            state: WebSessionState::Active,
            paired_guest_id: None,
            paired_guest_label: None,
            preset_transfer_id: None,
            max_transfers: Some(1),
            created_at: 1000,
            expires_at: 61_000,
            closed_at: None,
        };
        store.save_web_session_audit(&open_ws).await.unwrap();
    }

    let committed_file = recv_dir.join("committed.txt");
    fs::write(&committed_file, b"keep-my-data").unwrap();

    let staging = StagingPaths::new(&recv_dir).unwrap();
    let orphan_part = staging.prepare_part_file("tr-crashed", "item-1").unwrap();
    fs::write(&orphan_part, b"partial-junk").unwrap();
    assert!(orphan_part.exists());

    // Start runtime and verify crash recovery + orphan GC.
    let host = HostedRuntime::start(layout, RuntimeOwnerKind::Daemon)
        .await
        .unwrap();
    assert_eq!(
        host.recovery_report().interrupted_transfer_ids,
        vec!["tr-crashed".to_string()]
    );
    assert_eq!(
        host.recovery_report().expired_web_sessions,
        vec!["ws-crashed".to_string()]
    );

    let crashed_resp = host
        .dispatch_local(req(
            "get-1",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": "tr-crashed" })),
        ))
        .await;
    assert!(crashed_resp.ok);
    let crashed_val = crashed_resp.result.unwrap();
    assert_eq!(crashed_val["state"], "failed");
    assert_eq!(crashed_val["error_code"], "RUNTIME_INTERRUPTED");

    let done_resp = host
        .dispatch_local(req(
            "get-2",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": "tr-done" })),
        ))
        .await;
    assert!(done_resp.ok);
    assert_eq!(done_resp.result.unwrap()["state"], "completed");

    // Orphan staging removed while committed file is preserved!
    assert!(!staging.transfer_dir("tr-crashed").unwrap().exists());
    assert_eq!(fs::read(&committed_file).unwrap(), b"keep-my-data");

    host.shutdown_drain().await.unwrap();
}

#[tokio::test]
async fn second_hosted_runtime_returns_runtime_lock_busy() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();
    let layout = DataDirLayout::new(tmp.path().join("data")).unwrap();

    let host1 = HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon)
        .await
        .unwrap();

    let err = HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Desktop)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::RuntimeLockBusy);

    host1.shutdown_drain().await.unwrap();
    drop(host1);

    // Once released, a new owner acquires the lock cleanly.
    let host2 = HostedRuntime::start(layout, RuntimeOwnerKind::Desktop)
        .await
        .unwrap();
    assert_eq!(host2.runtime_info().epoch, "2");
    host2.shutdown_drain().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn local_ipc_attach_events_and_shutdown_drain() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();
    let empty_layout = DataDirLayout::new(tmp.path().join("empty")).unwrap();
    let unavail = connect_hosted_ipc(&empty_layout, None, ClientKind::Cli, false)
        .await
        .unwrap_err();
    assert_eq!(unavail.code, ErrorCode::RuntimeIpcUnavailable);

    // Verify desktop & cli_ephemeral reject runtime.shutdown with INVALID_STATE_TRANSITION.
    for non_daemon in [RuntimeOwnerKind::Desktop, RuntimeOwnerKind::CliEphemeral] {
        let non_daemon_layout =
            DataDirLayout::new(tmp.path().join(format!("non-daemon-{non_daemon}"))).unwrap();
        let host = HostedRuntime::start(non_daemon_layout, non_daemon)
            .await
            .unwrap();
        let resp = host
            .dispatch_local(req("sd-reject", ControlMethod::RuntimeShutdown, None))
            .await;
        assert!(!resp.ok);
        assert_eq!(
            resp.error.unwrap().error_code,
            ErrorCode::InvalidStateTransition
        );
        host.shutdown_drain().await.unwrap();
    }

    // Start daemon host and exercise full local IPC lifecycle.
    let data_dir = tmp.path().join("daemon-data");
    let recv_dir = tmp.path().join("daemon-recv");
    fs::create_dir_all(&recv_dir).unwrap();
    let layout = DataDirLayout::new(&data_dir).unwrap();

    let host = std::sync::Arc::new(
        HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon)
            .await
            .unwrap(),
    );

    let client = connect_hosted_ipc(&layout, None, ClientKind::Cli, true)
        .await
        .unwrap();
    assert_eq!(client.runtime_info().owner_kind, RuntimeOwnerKind::Daemon);
    assert_eq!(client.runtime_info().attached_clients, 1);

    // runtime.info
    let info_resp = client
        .call(req("r-1", ControlMethod::RuntimeInfo, None))
        .await
        .unwrap();
    assert!(info_resp.ok);
    assert_eq!(info_resp.result.unwrap()["attached_clients"], 1);

    // settings.update + adapter.list
    let set_resp = client
        .call(req(
            "r-2",
            ControlMethod::SettingsUpdate,
            Some(json!({ "receive_directory": recv_dir.to_str().unwrap() })),
        ))
        .await
        .unwrap();
    assert!(set_resp.ok);

    let list_resp = client
        .call(req("r-3", ControlMethod::AdapterList, None))
        .await
        .unwrap();
    assert!(list_resp.ok);
    assert_eq!(list_resp.result.unwrap().as_array().unwrap().len(), 4);

    // events.subscribe pushes runtime.snapshot first, followed by live adapter.state_changed.
    let sub_resp = client
        .call(req("r-4", ControlMethod::EventsSubscribe, None))
        .await
        .unwrap();
    assert!(sub_resp.ok);
    let sub_val = sub_resp.result.unwrap();
    assert_eq!(sub_val["epoch"], "1");
    assert_eq!(sub_val["baseline_seq"], 1);

    let snap_ev = tokio::time::timeout(Duration::from_secs(2), client.recv_event())
        .await
        .unwrap()
        .expect("expected runtime.snapshot event");
    assert_eq!(snap_ev.event, EventKind::RuntimeSnapshot);
    assert_eq!(snap_ev.epoch, "1");
    assert_eq!(snap_ev.seq, 1);
    assert!(snap_ev.payload["identity"].get("private_key_ref").is_none());
    assert_eq!(snap_ev.payload["snapshot_seq"], 1);
    assert!(snap_ev.payload["adapters"].is_array());
    assert!(snap_ev.payload["devices"].is_array());
    assert!(snap_ev.payload["active_transfers"].is_array());
    assert!(snap_ev.payload["active_web_sessions"].is_array());

    // Mutate adapter over IPC and confirm live adapter.state_changed arrives monotonically.
    let toggle_resp = client
        .call(req(
            "r-5",
            ControlMethod::AdapterSetEnabled,
            Some(json!({ "protocol": "localsend", "enabled": false })),
        ))
        .await
        .unwrap();
    assert!(toggle_resp.ok);

    let adapter_ev = tokio::time::timeout(Duration::from_secs(2), client.recv_event())
        .await
        .unwrap()
        .expect("expected adapter.state_changed event");
    assert_eq!(adapter_ev.event, EventKind::AdapterStateChanged);
    assert_eq!(adapter_ev.seq, 2);
    assert_eq!(adapter_ev.payload["protocol"], "localsend");
    assert_eq!(adapter_ev.payload["enabled"], false);

    // Create a draft; non-force runtime.shutdown must reject with active counts in details.
    let draft_resp = client
        .call(req(
            "r-6",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "text", "inline_text": "hello" }]
            })),
        ))
        .await
        .unwrap();
    assert!(draft_resp.ok);
    let draft_ev = tokio::time::timeout(Duration::from_secs(2), client.recv_event())
        .await
        .unwrap()
        .expect("expected transfer.state_changed for draft");
    assert_eq!(draft_ev.event, EventKind::TransferStateChanged);
    assert_eq!(draft_ev.payload["state"], "draft");

    let non_force_sd = client
        .call(req(
            "r-7",
            ControlMethod::RuntimeShutdown,
            Some(json!({ "force": false })),
        ))
        .await
        .unwrap();
    assert!(!non_force_sd.ok);
    let sd_err = non_force_sd.error.unwrap();
    assert_eq!(sd_err.error_code, ErrorCode::InvalidStateTransition);
    assert_eq!(sd_err.details.unwrap()["active_transfers"], 1);

    // Spawn daemon shutdown waiter task, then invoke runtime.shutdown({ force: true }).
    let host_for_wait = std::sync::Arc::clone(&host);
    let drain_task = tokio::spawn(async move {
        host_for_wait.wait_for_shutdown().await;
        host_for_wait.shutdown_drain().await.unwrap();
    });

    let force_sd = client
        .call(req(
            "r-8",
            ControlMethod::RuntimeShutdown,
            Some(json!({ "force": true })),
        ))
        .await
        .unwrap();
    assert!(force_sd.ok);
    assert_eq!(force_sd.result.unwrap()["shutting_down"], true);

    // Verify RUNTIME_OWNER_SHUTTING_DOWN broadcast event is delivered to subscribed client!
    let mut saw_shutdown_event = false;
    for _ in 0..4 {
        match tokio::time::timeout(Duration::from_secs(2), client.recv_event()).await {
            Ok(Some(ev)) => {
                if ev.event == EventKind::RuntimeError
                    && ev.payload["error_code"] == "RUNTIME_OWNER_SHUTTING_DOWN"
                    && ev.payload["recoverable"] == true
                {
                    saw_shutdown_event = true;
                    break;
                }
            }
            _ => break,
        }
    }
    assert!(
        saw_shutdown_event,
        "subscribed client must receive runtime.error(RUNTIME_OWNER_SHUTTING_DOWN)"
    );

    drain_task.await.unwrap();
    assert!(!layout.ipc_descriptor_path().exists());
    assert!(!layout.ipc_token_path().exists());
    client.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn disconnect_auto_cleanup_foreground_vs_detached_drafts() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();
    let recv_dir = tmp.path().join("recv");
    let src_file = tmp.path().join("sample.txt");
    fs::create_dir_all(&recv_dir).unwrap();
    fs::write(&src_file, b"payload-content").unwrap();

    // First verify cli_ephemeral rejects detach_on_disconnect=true with RUNTIME_DETACH_UNSUPPORTED.
    let eph_layout = DataDirLayout::new(tmp.path().join("eph")).unwrap();
    let eph_host = HostedRuntime::start(eph_layout, RuntimeOwnerKind::CliEphemeral)
        .await
        .unwrap();
    let detach_denied = eph_host
        .dispatch_local(req(
            "eph-1",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "text", "inline_text": "hi" }],
                "detach_on_disconnect": true
            })),
        ))
        .await;
    assert!(!detach_denied.ok);
    assert_eq!(
        detach_denied.error.unwrap().error_code,
        ErrorCode::RuntimeDetachUnsupported
    );
    eph_host.shutdown_drain().await.unwrap();

    // Now test abnormal IPC drop under daemon owner.
    let layout = DataDirLayout::new(tmp.path().join("daemon")).unwrap();
    let host = HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon)
        .await
        .unwrap();

    let set_resp = host
        .dispatch_local(req(
            "s-1",
            ControlMethod::SettingsUpdate,
            Some(json!({ "receive_directory": recv_dir.to_str().unwrap() })),
        ))
        .await;
    assert!(set_resp.ok);

    let client = connect_hosted_ipc(&layout, None, ClientKind::Cli, false)
        .await
        .unwrap();
    assert_eq!(host.runtime_info().attached_clients, 1);

    // Relative source_path rejected with INVALID_ARGUMENT
    let rel_item = client
        .call(req(
            "d-rel",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "file", "source_path": "relative/file.txt" }]
            })),
        ))
        .await
        .unwrap();
    assert!(!rel_item.ok);
    assert_eq!(
        rel_item.error.unwrap().error_code,
        ErrorCode::InvalidArgument
    );

    // Foreground draft (detach_on_disconnect = false)
    let fg_resp = client
        .call(req(
            "d-fg",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "file", "source_path": src_file.to_str().unwrap() }],
                "detach_on_disconnect": false
            })),
        ))
        .await
        .unwrap();
    assert!(fg_resp.ok);
    let fg_id = fg_resp.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Seed a staging file for fg_id to verify disconnect auto-cleanup deletes staging too.
    let staging = StagingPaths::new(&recv_dir).unwrap();
    let fg_part = staging.prepare_part_file(&fg_id, "item-0").unwrap();
    fs::write(&fg_part, b"staged").unwrap();
    assert!(fg_part.exists());

    // Detached draft (detach_on_disconnect = true)
    let bg_resp = client
        .call(req(
            "d-bg",
            ControlMethod::TransferCreateDraft,
            Some(json!({
                "items": [{ "kind": "text", "inline_text": "survive disconnect" }],
                "detach_on_disconnect": true
            })),
        ))
        .await
        .unwrap();
    assert!(bg_resp.ok);
    let bg_id = bg_resp.result.unwrap()["transfer_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Abruptly drop client WITHOUT calling runtime.detach!
    drop(client);

    // Poll briefly until server detects EOF and executes on_detach cleanup.
    for _ in 0..40 {
        if host.runtime_info().attached_clients == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(host.runtime_info().attached_clients, 0);

    // Foreground draft MUST be auto-cancelled with TRANSFER_CANCELLED_LOCAL and staging removed.
    let fg_after = host
        .dispatch_local(req(
            "get-fg",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": fg_id })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(fg_after["state"], "cancelled");
    assert_eq!(fg_after["error_code"], "TRANSFER_CANCELLED_LOCAL");
    assert!(!staging.transfer_dir(&fg_id).unwrap().exists());

    // Detached draft MUST survive client disconnect intact!
    let bg_after = host
        .dispatch_local(req(
            "get-bg",
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": bg_id })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(bg_after["state"], "draft");

    // Exercise transfer.update_draft, transfer.cancel (idempotent), list, delete_history, clear_history.
    let bg_item_id = bg_after["items"][0]["item_id"]
        .as_str()
        .unwrap()
        .to_string();
    let upd = host
        .dispatch_local(req(
            "upd-bg",
            ControlMethod::TransferUpdateDraft,
            Some(json!({
                "transfer_id": bg_id,
                "add_items": [{ "kind": "link", "inline_text": "https://omnidrop.dazzlabs.io" }],
                "remove_item_ids": [bg_item_id],
                "target_protocol": "omnidrop"
            })),
        ))
        .await;
    assert!(upd.ok);
    let upd_val = upd.result.unwrap();
    assert_eq!(upd_val["item_count"], 1);
    assert_eq!(upd_val["target_protocol"], "omnidrop");

    // Non-terminal transfer cannot be deleted from history.
    let del_active = host
        .dispatch_local(req(
            "del-act",
            ControlMethod::TransferDeleteHistory,
            Some(json!({ "transfer_id": bg_id })),
        ))
        .await;
    assert!(!del_active.ok);
    assert_eq!(
        del_active.error.unwrap().error_code,
        ErrorCode::InvalidStateTransition
    );

    // Cancel detached draft, verify cancel is idempotent, then clear history.
    let c1 = host
        .dispatch_local(req(
            "cancel-1",
            ControlMethod::TransferCancel,
            Some(json!({ "transfer_id": bg_id })),
        ))
        .await;
    assert!(c1.ok);
    assert_eq!(c1.result.unwrap()["state"], "cancelled");

    let c2 = host
        .dispatch_local(req(
            "cancel-2",
            ControlMethod::TransferCancel,
            Some(json!({ "transfer_id": bg_id })),
        ))
        .await;
    assert!(c2.ok);

    let listed = host
        .dispatch_local(req(
            "list-1",
            ControlMethod::TransferList,
            Some(json!({ "states": ["cancelled"], "limit": 1 })),
        ))
        .await
        .result
        .unwrap();
    assert_eq!(listed["transfers"].as_array().unwrap().len(), 1);
    assert_eq!(listed["next_cursor"], "1");

    let del_one = host
        .dispatch_local(req(
            "del-fg",
            ControlMethod::TransferDeleteHistory,
            Some(json!({ "transfer_id": fg_id })),
        ))
        .await;
    assert!(del_one.ok);
    assert_eq!(del_one.result.unwrap()["deleted"], true);

    let cleared = host
        .dispatch_local(req("clr", ControlMethod::TransferClearHistory, None))
        .await;
    assert!(cleared.ok);
    assert_eq!(cleared.result.unwrap()["deleted_count"], 1);

    host.shutdown_drain().await.unwrap();
}

#[tokio::test]
async fn trust_invariants_and_step1_network_methods_dispatch_cleanly() {
    disable_mdns_for_isolated_tests();
    let tmp = tempdir().unwrap();
    let layout = DataDirLayout::new(tmp.path().join("data")).unwrap();
    let host = HostedRuntime::start(layout, RuntimeOwnerKind::Daemon)
        .await
        .unwrap();

    // transport.get_capabilities returns all 5 channels
    let caps = host
        .dispatch_local(req("t-1", ControlMethod::TransportGetCapabilities, None))
        .await;
    assert!(caps.ok);
    assert_eq!(caps.result.unwrap().as_array().unwrap().len(), 5);

    // discovery.* deterministic Step-1 behavior
    assert!(
        host.dispatch_local(req("d-1", ControlMethod::DiscoveryStart, None))
            .await
            .ok
    );
    assert!(
        host.dispatch_local(req("d-2", ControlMethod::DiscoveryRefresh, None))
            .await
            .ok
    );
    let devs = host
        .dispatch_local(req("d-3", ControlMethod::DiscoveryListDevices, None))
        .await;
    assert!(devs.ok);
    assert_eq!(devs.result.unwrap(), json!([]));
    assert!(
        host.dispatch_local(req("d-4", ControlMethod::DiscoveryStop, None))
            .await
            .ok
    );
    // Probing an unreachable closed loopback port fails cleanly with CONNECTION_REFUSED.
    let closed_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_port = closed_listener.local_addr().unwrap().port();
    drop(closed_listener);
    let probe = host
        .dispatch_local(req(
            "d-5",
            ControlMethod::DiscoveryProbeEndpoint,
            Some(json!({ "host": "127.0.0.1", "port": closed_port })),
        ))
        .await;
    assert!(!probe.ok);
    assert_eq!(
        probe.error.unwrap().error_code,
        ErrorCode::ConnectionRefused
    );

    // trust.* strictly enforces omnidrop-only and blocks pairing bypass
    let tp_trust = host
        .dispatch_local(req(
            "tr-1",
            ControlMethod::TrustSetLevel,
            Some(json!({ "device_id": "localsend:abc", "trust_level": "blocked" })),
        ))
        .await;
    assert!(!tp_trust.ok);
    assert_eq!(
        tp_trust.error.unwrap().error_code,
        ErrorCode::AdapterCapabilityUnsupported
    );

    let guest_trust = host
        .dispatch_local(req(
            "tr-2",
            ControlMethod::TrustSetLevel,
            Some(json!({
                "device_id": "guest-1",
                "trust_level": "blocked",
                "device_kind": "web_guest"
            })),
        ))
        .await;
    assert!(!guest_trust.ok);
    assert_eq!(
        guest_trust.error.unwrap().error_code,
        ErrorCode::InvalidArgument
    );

    let bypass_trust = host
        .dispatch_local(req(
            "tr-3",
            ControlMethod::TrustSetLevel,
            Some(json!({ "device_id": "dev-unpaired", "trust_level": "trusted" })),
        ))
        .await;
    assert!(!bypass_trust.ok);
    assert_eq!(
        bypass_trust.error.unwrap().error_code,
        ErrorCode::InvalidArgument
    );

    let block_ok = host
        .dispatch_local(req(
            "tr-4",
            ControlMethod::TrustSetLevel,
            Some(json!({ "device_id": "dev-spam", "trust_level": "blocked" })),
        ))
        .await;
    assert!(block_ok.ok);
    assert_eq!(
        serde_json::from_value::<omnidrop_core::TrustRecord>(block_ok.result.unwrap())
            .unwrap()
            .trust_level,
        TrustLevel::Blocked
    );

    let trust_list = host
        .dispatch_local(req(
            "tr-5",
            ControlMethod::TrustList,
            Some(json!({ "trust_level": "blocked" })),
        ))
        .await;
    assert!(trust_list.ok);
    assert_eq!(trust_list.result.unwrap().as_array().unwrap().len(), 1);

    let trust_rm = host
        .dispatch_local(req(
            "tr-6",
            ControlMethod::TrustRemove,
            Some(json!({ "device_id": "dev-spam" })),
        ))
        .await;
    assert!(trust_rm.ok);
    assert_eq!(trust_rm.result.unwrap()["removed"], true);

    // web_session.list -> [] and peer-requiring ops return clean CoreError
    let ws_list = host
        .dispatch_local(req("ws-1", ControlMethod::WebSessionList, None))
        .await;
    assert!(ws_list.ok);
    assert_eq!(ws_list.result.unwrap(), json!([]));

    let pair_inv = host
        .dispatch_local(req("p-1", ControlMethod::PairingCreateInvitation, None))
        .await;
    assert!(pair_inv.ok, "unexpected error: {:?}", pair_inv.error);
    let inv_val = pair_inv.result.unwrap();
    assert!(inv_val["qr_payload"]
        .as_str()
        .unwrap()
        .starts_with("omnidrop://pair?v=1&"));
    assert!(inv_val["pairing_code"].as_str().unwrap().len() == 7);

    host.shutdown_drain().await.unwrap();
}

#[tokio::test]
async fn legacy_tmp_receive_directory_auto_migrates_when_missing() {
    let tmp = tempdir().unwrap();
    let data_dir = tmp.path().join("legacy-data");
    let layout = DataDirLayout::new(&data_dir).unwrap();
    layout.ensure_private_dir().unwrap();

    // Seed `db.sqlite3` with the legacy hardcoded `/tmp/omnidrop-downloads` path.
    let legacy_path = "/tmp/omnidrop-downloads";
    {
        let store = SqliteStateStore::open_in_data_dir(&layout).unwrap();
        let legacy_settings =
            omnidrop_core::ReceiveSettings::with_defaults(legacy_path, 1_700_000_000_000);
        store.save_settings(&legacy_settings).await.unwrap();
    }

    let migrated_target = tmp.path().join("migrated-downloads");
    let host = HostedRuntime::start_with_options(
        layout.clone(),
        RuntimeOwnerKind::Daemon,
        omnidrop_engine::HostedRuntimeOptions {
            bind_ipc: false,
            default_receive_dir: Some(migrated_target.clone()),
            device_kind: omnidrop_core::DeviceKind::Desktop,
        },
    )
    .await
    .unwrap();

    let got = host
        .dispatch_local(req("get-settings", ControlMethod::SettingsGet, None))
        .await;
    assert!(got.ok);
    let actual_dir = got.result.unwrap()["receive_directory"]
        .as_str()
        .unwrap()
        .to_string();

    if !std::path::Path::new(legacy_path).exists() {
        assert_eq!(actual_dir, migrated_target.display().to_string());
    } else {
        assert_eq!(actual_dir, legacy_path);
    }

    host.shutdown_drain().await.unwrap();
    drop(host);

    // Verify migration was persisted back into `db.sqlite3`.
    let reopened = SqliteStateStore::open_in_data_dir(&layout).unwrap();
    let persisted = reopened.load_settings().await.unwrap().unwrap();
    if !std::path::Path::new(legacy_path).exists() {
        assert_eq!(
            persisted.receive_directory,
            migrated_target.display().to_string()
        );
    }

    // Verify fresh `HostedRuntime::start_with_options` with `default_receive_dir: None`
    // resolves to user Downloads (`<HOME>/Downloads/OmniDrop` on Unix) instead of `/tmp/omnidrop-downloads`.
    let fresh_layout = DataDirLayout::new(tmp.path().join("fresh-data")).unwrap();
    let fresh_host = HostedRuntime::start_with_options(
        fresh_layout,
        RuntimeOwnerKind::Daemon,
        omnidrop_engine::HostedRuntimeOptions {
            bind_ipc: false,
            default_receive_dir: None,
            device_kind: omnidrop_core::DeviceKind::Desktop,
        },
    )
    .await
    .unwrap();
    let fresh_settings = fresh_host
        .dispatch_local(req("get-fresh", ControlMethod::SettingsGet, None))
        .await
        .result
        .unwrap();
    let fresh_dir = fresh_settings["receive_directory"].as_str().unwrap();
    assert_ne!(fresh_dir, legacy_path);
    if let Ok(home) = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        let trimmed = home.trim();
        if !trimmed.is_empty() && std::path::Path::new(trimmed).is_absolute() {
            let expected = std::path::PathBuf::from(trimmed)
                .join("Downloads")
                .join("OmniDrop");
            assert_eq!(fresh_dir, expected.display().to_string());
        }
    }

    fresh_host.shutdown_drain().await.unwrap();
}
