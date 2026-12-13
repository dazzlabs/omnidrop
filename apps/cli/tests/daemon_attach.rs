//! Multi-process end-to-end integration tests for `omnidrop` daemon hosting,
//! local IPC attachment, lock contention, persistence across restarts, custom help,
//! `--version`, and lean 7-command Control API wiring.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_omnidrop");

/// RAII guard that ensures any background `omnidrop daemon start` child process
/// is killed and reaped even if a test assertion panics.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn wait_for_exit(&mut self, timeout: Duration) -> std::process::ExitStatus {
        let child = self.child.as_mut().expect("child already reaped");
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait().expect("failed to poll child process") {
                Some(status) => {
                    self.child = None;
                    return status;
                }
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.child = None;
                    panic!("daemon child process did not exit within {timeout:?}");
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run_omnidrop(data_dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("OMNIDROP_DATA_DIR", data_dir)
        .env_remove("OMNIDROP_IPC")
        .env_remove("OMNIDROP_DEVICE")
        .env_remove("OMNIDROP_PROTOCOL")
        .env_remove("OMNIDROP_RECEIVE_DIR")
        .output()
        .expect("failed to execute omnidrop binary")
}

fn run_omnidrop_in_cwd(data_dir: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .current_dir(cwd)
        .env("OMNIDROP_DATA_DIR", data_dir)
        .env_remove("OMNIDROP_IPC")
        .env_remove("OMNIDROP_DEVICE")
        .env_remove("OMNIDROP_PROTOCOL")
        .env_remove("OMNIDROP_RECEIVE_DIR")
        .output()
        .expect("failed to execute omnidrop binary")
}

fn spawn_daemon(data_dir: &Path, cwd: Option<&Path>) -> ChildGuard {
    let mut cmd = Command::new(BIN);
    cmd.args(["daemon", "start"])
        .env("OMNIDROP_DATA_DIR", data_dir)
        .env_remove("OMNIDROP_IPC")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let child = cmd
        .spawn()
        .expect("failed to spawn `omnidrop daemon start`");
    ChildGuard::new(child)
}

fn wait_until_daemon_ready(data_dir: &Path, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let out = run_omnidrop(data_dir, &["daemon", "status", "--json"]);
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            return serde_json::from_str(&stdout).unwrap_or_else(|e| {
                panic!("invalid JSON from `daemon status`: {e}; stdout={stdout}")
            });
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not become ready within {timeout:?}; last stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn custom_help_and_version_touch_zero_files_on_disk() {
    let tmp = tempdir().unwrap();
    let data_dir = tmp.path().join("data");

    // `--version` and `-V` print expected banner without touching disk.
    for flag in ["--version", "-V"] {
        let out = run_omnidrop(&data_dir, &[flag]);
        assert_eq!(out.status.code(), Some(0));
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(text.trim(), "omnidrop 0.1.0 (engine 0.1.0, protocol v1)");
    }

    // Custom uniform help across root and subcommands.
    for argv in [
        &["--help"][..],
        &["send", "--help"][..],
        &["receive", "--help"][..],
        &["device", "--help"][..],
        &["device", "pair", "--help"][..],
        &["device", "trust", "--help"][..],
        &["web", "--help"][..],
        &["status", "--help"][..],
        &["config", "--help"][..],
        &["daemon", "--help"][..],
    ] {
        let out = run_omnidrop(&data_dir, argv);
        assert_eq!(out.status.code(), Some(0), "help failed for {argv:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("\nUSAGE\n"),
            "missing USAGE in {argv:?}:\n{text}"
        );
        assert!(
            text.contains("\nFLAGS\n"),
            "missing FLAGS in {argv:?}:\n{text}"
        );
        assert!(
            !text.contains("\nOptions:\n") && !text.contains("\nUsage:"),
            "default clap section leaked in {argv:?}:\n{text}"
        );
        assert!(
            !text.contains("(omnidrop only)") && !text.contains("(overrides OMNIDROP_IPC)"),
            "jargon leaked in {argv:?}:\n{text}"
        );
    }

    assert!(!data_dir.join("db.sqlite3").exists());
    assert!(!data_dir.join("runtime.lock").exists());
}

#[test]
fn end_to_end_daemon_lifecycle_attach_lock_contention_and_persistence() {
    let tmp = tempdir().unwrap();
    let data_dir = tmp.path().join("data");

    // 1. `daemon status` before start -> exits 1 and does NOT spawn a daemon or create db/lock.
    let pre_status = run_omnidrop(&data_dir, &["daemon", "status"]);
    assert_eq!(pre_status.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&pre_status.stderr).contains("RUNTIME_IPC_UNAVAILABLE"),
        "stderr={}",
        String::from_utf8_lossy(&pre_status.stderr)
    );
    assert!(!data_dir.join("db.sqlite3").exists());
    assert!(!data_dir.join("runtime.lock").exists());

    // 2. Spawn `omnidrop daemon start` in background; wait until `daemon status --json`
    //    succeeds with `owner_kind == "daemon"` and integer `epoch == 1`.
    let mut daemon1 = spawn_daemon(&data_dir, None);
    let ready1 = wait_until_daemon_ready(&data_dir, Duration::from_secs(5));
    assert_eq!(ready1["owner_kind"], "daemon");
    assert_eq!(ready1["epoch"], 1);
    assert!(ready1["pid"].is_u64());

    // 3. Verify lock contention: second `omnidrop daemon start` on same OMNIDROP_DATA_DIR exits 5.
    let rival = run_omnidrop(&data_dir, &["daemon", "start"]);
    assert_eq!(
        rival.status.code(),
        Some(5),
        "expected exit 5 (RUNTIME_LOCK_BUSY), got {:?}, stderr={}",
        rival.status.code(),
        String::from_utf8_lossy(&rival.stderr)
    );
    assert!(String::from_utf8_lossy(&rival.stderr).contains("RUNTIME_LOCK_BUSY"));

    // 4. Verify Attach Mode + persistence over local IPC.
    let status_out = run_omnidrop(&data_dir, &["status", "--json"]);
    assert_eq!(
        status_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_json: Value =
        serde_json::from_slice(&status_out.stdout).expect("valid JSON from status");
    assert_eq!(status_json["mode"], "attached");
    assert_eq!(status_json["owner_kind"], "daemon");
    assert_eq!(status_json["epoch"], 1);
    assert!(status_json["pid"].is_u64());
    assert!(status_json["attached_clients"].as_u64().unwrap() >= 1);

    // Mutate display_name via `config set` and verify via `config get`.
    let set_name = run_omnidrop(
        &data_dir,
        &["config", "set", "display_name", "Workstation Alpha"],
    );
    assert_eq!(
        set_name.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&set_name.stderr)
    );
    let get_name = run_omnidrop(&data_dir, &["config", "get", "display_name"]);
    assert_eq!(get_name.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&get_name.stdout).trim(),
        "Workstation Alpha"
    );

    // Disable localsend via `config set localsend.enabled false` -> succeeds;
    // disable omnidrop via `config set omnidrop.enabled false` -> exit 2 (INVALID_ARGUMENT).
    let disable_ls = run_omnidrop(&data_dir, &["config", "set", "localsend.enabled", "false"]);
    assert_eq!(
        disable_ls.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&disable_ls.stderr)
    );

    let disable_od = run_omnidrop(&data_dir, &["config", "set", "omnidrop.enabled", "false"]);
    assert_eq!(disable_od.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&disable_od.stderr).contains("INVALID_ARGUMENT"));

    let status_after = run_omnidrop(&data_dir, &["status", "--json=adapters"]);
    assert_eq!(status_after.status.code(), Some(0));
    let status_adapters: Value = serde_json::from_slice(&status_after.stdout).unwrap();
    let ls = status_adapters["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["protocol"] == "localsend")
        .unwrap();
    assert_eq!(ls["enabled"], false);
    assert_eq!(ls["status"], "disabled");

    // 5. Run `omnidrop daemon stop` -> exits 0, daemon child exits cleanly (0),
    //    and subsequent `omnidrop daemon status` exits 1.
    let stop1 = run_omnidrop(&data_dir, &["daemon", "stop"]);
    assert_eq!(
        stop1.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&stop1.stderr)
    );
    let child_exit1 = daemon1.wait_for_exit(Duration::from_secs(5));
    assert_eq!(child_exit1.code(), Some(0));

    let post_stop_status = run_omnidrop(&data_dir, &["daemon", "status"]);
    assert_eq!(post_stop_status.status.code(), Some(1));

    // 6. Restart `omnidrop daemon start` -> epoch incremented to 2, display_name &
    //    disabled localsend persisted across restart!
    let mut daemon2 = spawn_daemon(&data_dir, None);
    let ready2 = wait_until_daemon_ready(&data_dir, Duration::from_secs(5));
    assert_eq!(ready2["owner_kind"], "daemon");
    assert_eq!(ready2["epoch"], 2);

    let persisted_name = run_omnidrop(&data_dir, &["config", "get", "display_name"]);
    assert_eq!(persisted_name.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&persisted_name.stdout).trim(),
        "Workstation Alpha"
    );

    let persisted_ls = run_omnidrop(&data_dir, &["config", "get", "localsend.enabled"]);
    assert_eq!(persisted_ls.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&persisted_ls.stdout).trim(),
        "false"
    );

    // 7. Stop daemon2 cleanly and verify standalone fallback bumps epoch to 3
    //    while preserving persisted state.
    let stop2 = run_omnidrop(&data_dir, &["daemon", "stop"]);
    assert_eq!(stop2.status.code(), Some(0));
    let child_exit2 = daemon2.wait_for_exit(Duration::from_secs(5));
    assert_eq!(child_exit2.code(), Some(0));

    let standalone_status = run_omnidrop(
        &data_dir,
        &["status", "--json=mode,owner_kind,epoch,display_name"],
    );
    assert_eq!(standalone_status.status.code(), Some(0));
    let standalone_json: Value = serde_json::from_slice(&standalone_status.stdout).unwrap();
    assert_eq!(standalone_json["mode"], "standalone");
    assert_eq!(standalone_json["owner_kind"], "cli_ephemeral");
    assert_eq!(standalone_json["epoch"], 3);
    assert_eq!(standalone_json["display_name"], "Workstation Alpha");
}

#[test]
fn attached_cli_canonicalizes_paths_isolates_pins_and_wires_control_apis() {
    let tmp = tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let daemon_cwd = tmp.path().join("daemon-cwd");
    let cli_cwd = tmp.path().join("cli-cwd");
    let rel_recv = cli_cwd.join("my-drops");
    fs::create_dir_all(&daemon_cwd).unwrap();
    fs::create_dir_all(&rel_recv).unwrap();

    // Start daemon in `daemon_cwd`, then run CLI from a DIFFERENT `cli_cwd`.
    let mut daemon = spawn_daemon(&data_dir, Some(&daemon_cwd));
    let _ready = wait_until_daemon_ready(&data_dir, Duration::from_secs(5));

    // `config set receive_directory ./my-drops` must canonicalize against CLI's CWD!
    let set_dir = run_omnidrop_in_cwd(
        &data_dir,
        &cli_cwd,
        &["config", "set", "receive_directory", "./my-drops"],
    );
    assert_eq!(
        set_dir.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&set_dir.stderr)
    );
    let got_dir = run_omnidrop(&data_dir, &["config", "get", "receive_directory"]);
    assert_eq!(got_dir.status.code(), Some(0));
    let expected_canon = fs::canonicalize(&rel_recv).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&got_dir.stdout).trim(),
        expected_canon.to_str().unwrap()
    );

    // `localsend.pin` is write-only and never leaks into stdout, stderr, or db.sqlite3.
    let set_pin = run_omnidrop(&data_dir, &["config", "set", "localsend.pin", "739152"]);
    assert_eq!(
        set_pin.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&set_pin.stderr)
    );
    assert!(!String::from_utf8_lossy(&set_pin.stdout).contains("739152"));
    assert!(!String::from_utf8_lossy(&set_pin.stderr).contains("739152"));

    let raw_db = fs::read(data_dir.join("db.sqlite3")).unwrap();
    assert!(!raw_db.windows(6).any(|w| w == b"739152"));

    // Trust CRUD over local IPC via `device trust`.
    let trust_block = run_omnidrop(&data_dir, &["device", "trust", "peer-dev-99", "--block"]);
    assert_eq!(trust_block.status.code(), Some(0));

    let trust_list = run_omnidrop(&data_dir, &["device", "trust", "--json"]);
    assert_eq!(trust_list.status.code(), Some(0));
    let records: Value = serde_json::from_slice(&trust_list.stdout).unwrap();
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert_eq!(records[0]["device_id"], "peer-dev-99");
    assert_eq!(records[0]["trust_level"], "blocked");

    let trust_rm = run_omnidrop(&data_dir, &["device", "trust", "peer-dev-99", "--remove"]);
    assert_eq!(trust_rm.status.code(), Some(0));

    // Read-only / history / alias commands (`status --history`, `status --clear -f`,
    // `device`, `device ls`, `web ls`, `config ls`).
    assert_eq!(
        run_omnidrop(&data_dir, &["status", "--history", "-L", "10"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        run_omnidrop(&data_dir, &["status", "--clear", "-f"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(run_omnidrop(&data_dir, &["device"]).status.code(), Some(0));
    assert_eq!(
        run_omnidrop(&data_dir, &["device", "ls"]).status.code(),
        Some(0)
    );
    assert_eq!(
        run_omnidrop(&data_dir, &["web", "ls"]).status.code(),
        Some(0)
    );
    assert_eq!(
        run_omnidrop(&data_dir, &["config", "ls"]).status.code(),
        Some(0)
    );

    // `send` to an unknown peer maps `PEER_NOT_FOUND` -> exit 1 cleanly.
    let send_missing = run_omnidrop(
        &data_dir,
        &["send", "--text", "hello", "-d", "nonexistent-peer"],
    );
    assert_eq!(send_missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&send_missing.stderr).contains("PEER_NOT_FOUND"));

    // Cleanly stop daemon.
    let stop = run_omnidrop(&data_dir, &["daemon", "stop"]);
    assert_eq!(stop.status.code(), Some(0));
    assert_eq!(daemon.wait_for_exit(Duration::from_secs(5)).code(), Some(0));
}
