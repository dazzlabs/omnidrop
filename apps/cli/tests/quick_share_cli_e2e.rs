//! Real two-daemon multi-process Quick Share LAN interoperability CLI end-to-end tests:
//! - `dazzdrop device probe <bob_qs_addr> -p quick_share --json`
//! - Directory send rejection over `-p quick_share` (`ADAPTER_CAPABILITY_UNSUPPORTED`, exit 2)
//! - File + UTF-8 text transfer via `dazzdrop send -d <bob_qs_addr> -p quick_share` +
//!   `dazzdrop receive -o <recv_dir> -y` with matching 4-digit `verification_code` printed on
//!   both sides' `stderr` and byte-for-byte file integrity
//! - `dazzdrop config set quick_share.enabled false` disabling Quick Share cleanly and
//!   persisting across daemon restart, followed by clean `daemon stop` on both daemons.

#![cfg(unix)]

use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_dazzdrop");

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
                    panic!("child process did not exit within {timeout:?}");
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    fn wait_with_output(mut self, timeout: Duration) -> Output {
        let deadline = Instant::now() + timeout;
        let child = self.child.as_mut().expect("child already reaped");
        loop {
            match child.try_wait().expect("failed to poll child process") {
                Some(_) => {
                    let child = self.child.take().unwrap();
                    return child
                        .wait_with_output()
                        .expect("failed collecting child output");
                }
                None if Instant::now() >= deadline => {
                    let mut child = self.child.take().unwrap();
                    let _ = child.kill();
                    let out = child
                        .wait_with_output()
                        .expect("failed collecting killed child output");
                    panic!(
                        "child process did not finish within {timeout:?}\nstdout={}\nstderr={}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr),
                    );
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

fn base_cmd(data_dir: &Path, quick_share_bind: &str) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env("DAZZDROP_DATA_DIR", data_dir)
        .env("DAZZDROP_DISABLE_MDNS", "1")
        .env("DAZZDROP_LAN_BIND", "127.0.0.1:0")
        .env("DAZZDROP_LOCALSEND_BIND", "127.0.0.1:0")
        .env("DAZZDROP_QUICKSHARE_BIND", quick_share_bind)
        .env("DAZZDROP_WEB_BIND", "127.0.0.1:0")
        .env_remove("DAZZDROP_IPC")
        .env_remove("DAZZDROP_DEVICE")
        .env_remove("DAZZDROP_PROTOCOL")
        .env_remove("DAZZDROP_RECEIVE_DIR")
        .env_remove("DAZZDROP_PROMPT_DISABLED");
    cmd
}

fn run_cli(data_dir: &Path, args: &[&str]) -> Output {
    base_cmd(data_dir, "127.0.0.1:0")
        .args(args)
        .output()
        .expect("failed to run dazzdrop")
}

fn spawn_daemon(data_dir: &Path, quick_share_bind: &str) -> ChildGuard {
    let child = base_cmd(data_dir, quick_share_bind)
        .args(["daemon", "start"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn dazzdrop daemon start");
    ChildGuard::new(child)
}

fn wait_until_daemon_ready(data_dir: &Path, timeout: Duration) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let out = run_cli(data_dir, &["daemon", "status", "--json"]);
        if out.status.success() {
            return serde_json::from_slice(&out.stdout).expect("valid JSON from daemon status");
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not become ready within {timeout:?}; stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn parse_json(out: &Output, label: &str) -> Value {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{label} failed with {:?}\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
        panic!(
            "{label} produced invalid JSON ({err}): stdout={}",
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn reserve_ephemeral_loopback_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
    listener.local_addr().unwrap().port()
}

fn extract_verification_code(stderr: &str) -> Option<String> {
    for line in stderr.lines() {
        if let Some(rest) = line.split("Verification code:").nth(1) {
            let token = rest.split_whitespace().next().unwrap_or("");
            if token.len() == 4 && token.chars().all(|c| c.is_ascii_digit()) {
                return Some(token.to_string());
            }
        }
    }
    None
}

#[test]
fn two_daemon_quick_share_probe_capability_transfer_pin_and_disable_cli_e2e() {
    let tmp = tempdir().unwrap();
    let alice_dir = tmp.path().join("alice-data");
    let bob_dir = tmp.path().join("bob-data");
    let bob_recv = tmp.path().join("bob-qs-recv");
    let src_dir = tmp.path().join("send-folder");
    fs::create_dir_all(&bob_recv).unwrap();
    fs::create_dir_all(&src_dir).unwrap();

    let src_file = tmp.path().join("qs-payload.bin");
    let file_payload: Vec<u8> = (0..(96 * 1024))
        .map(|i| ((i * 29 + 7) % 251) as u8)
        .collect();
    fs::write(&src_file, &file_payload).unwrap();
    fs::write(src_dir.join("nested.txt"), b"inside quick share folder").unwrap();

    let utf8_text = "Quick Share CLI E2E UTF-8 text 🚀 你好世界";

    let bob_qs_port = reserve_ephemeral_loopback_port();
    let bob_qs_addr = format!("127.0.0.1:{bob_qs_port}");

    let mut alice_daemon = spawn_daemon(&alice_dir, "127.0.0.1:0");
    let mut bob_daemon = spawn_daemon(&bob_dir, &bob_qs_addr);
    let alice_ready = wait_until_daemon_ready(&alice_dir, Duration::from_secs(5));
    let bob_ready = wait_until_daemon_ready(&bob_dir, Duration::from_secs(5));
    assert_eq!(alice_ready["owner_kind"], "daemon");
    assert_eq!(bob_ready["owner_kind"], "daemon");

    assert_eq!(
        run_cli(
            &alice_dir,
            &["config", "set", "display_name", "Alice QuickShare"],
        )
        .status
        .code(),
        Some(0)
    );
    assert_eq!(
        run_cli(
            &bob_dir,
            &["config", "set", "display_name", "Bob QuickShare"],
        )
        .status
        .code(),
        Some(0)
    );

    // 1. `dazzdrop device probe <bob_qs_addr> -p quick_share --json` discovers Bob with `quick_share` endpoint!
    let probed = parse_json(
        &run_cli(
            &alice_dir,
            &[
                "device",
                "probe",
                &bob_qs_addr,
                "-p",
                "quick_share",
                "--json",
            ],
        ),
        "device probe quick_share",
    );
    let bob_device_id = probed["device_id"].as_str().unwrap_or("");
    assert!(
        bob_device_id.starts_with("quick_share:"),
        "expected quick_share device_id, got: {probed}"
    );
    assert_eq!(probed["display_name"], "Bob QuickShare");
    assert_eq!(probed["preferred_protocol"], "quick_share");
    assert!(probed["supported_protocols"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "quick_share"));
    assert!(probed["endpoints"].as_array().unwrap().iter().any(|ep| {
        ep["protocol"] == "quick_share" && ep["address_hint"].as_str() == Some(bob_qs_addr.as_str())
    }));

    // 2. Sending a directory over `-p quick_share` exits `2` (`ADAPTER_CAPABILITY_UNSUPPORTED`).
    let dir_out = run_cli(
        &alice_dir,
        &[
            "send",
            src_dir.to_str().unwrap(),
            "-d",
            &bob_qs_addr,
            "-p",
            "quick_share",
        ],
    );
    assert_eq!(
        dir_out.status.code(),
        Some(2),
        "expected exit 2 (ADAPTER_CAPABILITY_UNSUPPORTED), stdout={}, stderr={}",
        String::from_utf8_lossy(&dir_out.stdout),
        String::from_utf8_lossy(&dir_out.stderr),
    );
    assert!(
        String::from_utf8_lossy(&dir_out.stderr).contains("ADAPTER_CAPABILITY_UNSUPPORTED"),
        "expected ADAPTER_CAPABILITY_UNSUPPORTED in stderr: {}",
        String::from_utf8_lossy(&dir_out.stderr)
    );

    // 3. Send a file + UTF-8 text via `dazzdrop send -d <bob_qs_addr> -p quick_share`
    //    while Bob runs `dazzdrop receive -o <recv_dir> -y`.
    let recv_child = base_cmd(&bob_dir, &bob_qs_addr)
        .args([
            "receive",
            "-o",
            bob_recv.to_str().unwrap(),
            "-y",
            "--timeout",
            "15",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn Bob receive");
    let recv_guard = ChildGuard::new(recv_child);
    std::thread::sleep(Duration::from_millis(150));

    let send_out = run_cli(
        &alice_dir,
        &[
            "send",
            src_file.to_str().unwrap(),
            "--text",
            utf8_text,
            "-d",
            &bob_qs_addr,
            "-p",
            "quick_share",
            "--timeout",
            "15",
            "--json",
        ],
    );
    let send_json = parse_json(&send_out, "quick_share send file + text");
    assert_eq!(send_json["state"], "completed");
    assert_eq!(send_json["protocol"], "quick_share");

    let recv_out = recv_guard.wait_with_output(Duration::from_secs(10));
    let recv_json = parse_json(&recv_out, "quick_share receive -o -y");
    assert_eq!(recv_json["state"], "completed");
    assert_eq!(recv_json["protocol"], "quick_share");

    // Verify matching 4-digit `verification_code` printed clearly on BOTH sides' `stderr`!
    let alice_stderr = String::from_utf8_lossy(&send_out.stderr);
    let bob_stderr = String::from_utf8_lossy(&recv_out.stderr);
    let alice_code = extract_verification_code(&alice_stderr).unwrap_or_else(|| {
        panic!("missing 4-digit verification_code in Alice stderr:\n{alice_stderr}")
    });
    let bob_code = extract_verification_code(&bob_stderr).unwrap_or_else(|| {
        panic!("missing 4-digit verification_code in Bob stderr:\n{bob_stderr}")
    });
    assert_eq!(
        alice_code, bob_code,
        "verification codes must match on sender and receiver!\nalice stderr:\n{alice_stderr}\nbob stderr:\n{bob_stderr}"
    );
    assert!(
        alice_stderr.contains("confirm on receiver"),
        "expected sender confirmation prompt in Alice stderr:\n{alice_stderr}"
    );

    // Verify received file matches byte-for-byte and UTF-8 text item arrived intact.
    assert_eq!(
        fs::read(bob_recv.join("qs-payload.bin")).unwrap(),
        file_payload,
        "received Quick Share file bytes must match byte-for-byte"
    );
    let recv_items = recv_json["items"]
        .as_array()
        .expect("receive JSON must contain items array");
    assert!(
        recv_items
            .iter()
            .any(|it| it["kind"] == "text" && it["inline_text"].as_str() == Some(utf8_text)),
        "expected UTF-8 text item in received items: {recv_items:?}"
    );

    // Staging directory must be clean.
    let staging = bob_recv.join(".dazzdrop-staging");
    if staging.exists() {
        assert_eq!(
            fs::read_dir(&staging).unwrap().count(),
            0,
            "expected clean .dazzdrop-staging directory"
        );
    }

    // 4. `dazzdrop config set quick_share.enabled false` persists and disables Quick Share cleanly.
    let disable_out = run_cli(&bob_dir, &["config", "set", "quick_share.enabled", "false"]);
    assert_eq!(
        disable_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&disable_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&disable_out.stdout).trim(),
        "quick_share.enabled\tfalse"
    );

    let get_disabled = run_cli(&bob_dir, &["config", "get", "quick_share.enabled"]);
    assert_eq!(get_disabled.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&get_disabled.stdout).trim(),
        "false"
    );

    // Probing Bob's Quick Share endpoint while disabled must fail cleanly.
    let probe_after_disable = run_cli(
        &alice_dir,
        &["device", "probe", &bob_qs_addr, "-p", "quick_share"],
    );
    assert_ne!(
        probe_after_disable.status.code(),
        Some(0),
        "probing disabled Quick Share endpoint must fail; stdout={}",
        String::from_utf8_lossy(&probe_after_disable.stdout)
    );

    // Restart Bob's daemon and verify `quick_share.enabled == false` persisted across restart.
    assert_eq!(
        run_cli(&bob_dir, &["daemon", "stop"]).status.code(),
        Some(0)
    );
    assert_eq!(
        bob_daemon.wait_for_exit(Duration::from_secs(5)).code(),
        Some(0)
    );

    let mut bob_daemon_restarted = spawn_daemon(&bob_dir, &bob_qs_addr);
    wait_until_daemon_ready(&bob_dir, Duration::from_secs(5));
    let get_after_restart = run_cli(&bob_dir, &["config", "get", "quick_share.enabled"]);
    assert_eq!(get_after_restart.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&get_after_restart.stdout).trim(),
        "false"
    );

    // Clean `daemon stop` on both daemons.
    assert_eq!(
        run_cli(&alice_dir, &["daemon", "stop"]).status.code(),
        Some(0)
    );
    assert_eq!(
        run_cli(&bob_dir, &["daemon", "stop"]).status.code(),
        Some(0)
    );
    assert_eq!(
        alice_daemon.wait_for_exit(Duration::from_secs(5)).code(),
        Some(0)
    );
    assert_eq!(
        bob_daemon_restarted
            .wait_for_exit(Duration::from_secs(5))
            .code(),
        Some(0)
    );
}
