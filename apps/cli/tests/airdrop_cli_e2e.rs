//! Real two-daemon multi-process AirDrop HTTPS LAN interoperability CLI end-to-end tests:
//! - `omnidrop device probe <bob_airdrop_url> -p airdrop --json` (and bare `host:port`)
//! - Multi-chunk file + nested directory (including empty subdir) + UTF-8 text + URL link
//!   via `omnidrop send -d <bob_airdrop_url> -p airdrop` + `omnidrop receive -o <recv_dir> -y`,
//!   verifying byte-for-byte integrity and clean `.omnidrop-staging`
//! - Auto-probe bare `host:port` via `omnidrop send -d <bob_airdrop_addr> -p airdrop`
//! - `omnidrop config set airdrop.enabled false` disabling AirDrop cleanly and persisting
//!   across daemon restart, followed by clean `daemon stop` on both daemons.

#![cfg(any(target_os = "macos", target_os = "ios"))]

use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_omnidrop");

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

fn base_cmd(data_dir: &Path, airdrop_bind: &str) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env("OMNIDROP_DATA_DIR", data_dir)
        .env("OMNIDROP_DISABLE_MDNS", "1")
        .env("OMNIDROP_LAN_BIND", "127.0.0.1:0")
        .env("OMNIDROP_LOCALSEND_BIND", "127.0.0.1:0")
        .env("OMNIDROP_QUICKSHARE_BIND", "127.0.0.1:0")
        .env("OMNIDROP_AIRDROP_BIND", airdrop_bind)
        .env("OMNIDROP_WEB_BIND", "127.0.0.1:0")
        .env_remove("OMNIDROP_AIRDROP_PROTOCOL")
        .env_remove("OMNIDROP_IPC")
        .env_remove("OMNIDROP_DEVICE")
        .env_remove("OMNIDROP_PROTOCOL")
        .env_remove("OMNIDROP_RECEIVE_DIR")
        .env_remove("OMNIDROP_PROMPT_DISABLED");
    cmd
}

fn run_cli(data_dir: &Path, args: &[&str]) -> Output {
    base_cmd(data_dir, "127.0.0.1:0")
        .args(args)
        .output()
        .expect("failed to run omnidrop")
}

fn spawn_daemon(data_dir: &Path, airdrop_bind: &str) -> ChildGuard {
    let child = base_cmd(data_dir, airdrop_bind)
        .args(["daemon", "start"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn omnidrop daemon start");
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

fn assert_staging_clean(receive_dir: &Path) {
    let staging = receive_dir.join(".omnidrop-staging");
    if staging.exists() {
        assert_eq!(
            fs::read_dir(&staging).unwrap().count(),
            0,
            "expected clean .omnidrop-staging directory"
        );
    }
}

#[test]
fn two_daemon_airdrop_probe_transfer_and_disable_cli_e2e() {
    let tmp = tempdir().unwrap();
    let alice_dir = tmp.path().join("alice-data");
    let bob_dir = tmp.path().join("bob-data");
    let bob_recv = tmp.path().join("bob-airdrop-recv");
    fs::create_dir_all(&bob_recv).unwrap();

    // Prepare multi-chunk binary file, nested directory (with binary + text + empty subdir),
    // UTF-8 text, and URL link.
    let src_file = tmp.path().join("airdrop-payload.bin");
    let file_payload: Vec<u8> = (0..(192 * 1024))
        .map(|i| ((i * 31 + 13) % 251) as u8)
        .collect();
    fs::write(&src_file, &file_payload).unwrap();

    let bundle_dir = tmp.path().join("airdrop_bundle");
    fs::create_dir_all(bundle_dir.join("docs")).unwrap();
    fs::create_dir_all(bundle_dir.join("assets/nested")).unwrap();
    fs::create_dir_all(bundle_dir.join("empty_subdir")).unwrap();
    let readme_bytes = b"# AirDrop Bundle\nNested UTF-8: \xe8\xb7\xa8\xe8\xae\xbe\xe5\xa4\x87\n";
    let nested_payload: Vec<u8> = (0..(128 * 1024))
        .map(|i| ((i * 53 + 7) % 253) as u8)
        .collect();
    fs::write(bundle_dir.join("docs/readme.md"), readme_bytes).unwrap();
    fs::write(
        bundle_dir.join("assets/nested/chunked.bin"),
        &nested_payload,
    )
    .unwrap();

    let utf8_text = "AirDrop CLI E2E UTF-8 text ✨ 你好世界";
    let url_link = "https://omnidrop.dazzlabs.io/docs/airdrop?mode=https";

    let bob_airdrop_port = reserve_ephemeral_loopback_port();
    let bob_airdrop_addr = format!("127.0.0.1:{bob_airdrop_port}");
    let bob_airdrop_url = format!("https://{bob_airdrop_addr}");

    let mut alice_daemon = spawn_daemon(&alice_dir, "127.0.0.1:0");
    let mut bob_daemon = spawn_daemon(&bob_dir, &bob_airdrop_addr);
    let alice_ready = wait_until_daemon_ready(&alice_dir, Duration::from_secs(5));
    let bob_ready = wait_until_daemon_ready(&bob_dir, Duration::from_secs(5));
    assert_eq!(alice_ready["owner_kind"], "daemon");
    assert_eq!(bob_ready["owner_kind"], "daemon");

    assert_eq!(
        run_cli(
            &alice_dir,
            &["config", "set", "display_name", "Alice AirDrop"],
        )
        .status
        .code(),
        Some(0)
    );
    assert_eq!(
        run_cli(&bob_dir, &["config", "set", "display_name", "Bob AirDrop"])
            .status
            .code(),
        Some(0)
    );

    // 1. `omnidrop device probe <bob_airdrop_url> -p airdrop --json` discovers Bob with `airdrop` endpoint!
    let probed = parse_json(
        &run_cli(
            &alice_dir,
            &[
                "device",
                "probe",
                &bob_airdrop_url,
                "-p",
                "airdrop",
                "--json",
            ],
        ),
        "device probe https airdrop",
    );
    let bob_device_id = probed["device_id"].as_str().unwrap_or("");
    assert!(
        bob_device_id.starts_with("airdrop:"),
        "expected airdrop device_id, got: {probed}"
    );
    assert_eq!(probed["display_name"], "Bob AirDrop");
    assert_eq!(probed["preferred_protocol"], "airdrop");
    assert!(probed["supported_protocols"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "airdrop"));
    let ad_ep = probed["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ep| ep["protocol"] == "airdrop")
        .expect("expected airdrop endpoint");
    assert_eq!(
        ad_ep["address_hint"].as_str(),
        Some(bob_airdrop_url.as_str())
    );
    assert_eq!(
        ad_ep["verification_hint"].as_str().map(str::len),
        Some(64),
        "HTTPS AirDrop peer must carry 64-char SHA-256 verification_hint: {ad_ep}"
    );

    // Probing with bare `host:port -p airdrop` resolves the same HTTPS peer.
    let probed_bare = parse_json(
        &run_cli(
            &alice_dir,
            &[
                "device",
                "probe",
                &bob_airdrop_addr,
                "-p",
                "airdrop",
                "--json",
            ],
        ),
        "device probe bare host:port airdrop",
    );
    assert_eq!(probed_bare["device_id"], probed["device_id"]);

    // 2. Send multi-chunk file + nested directory + UTF-8 text + URL link via
    //    `omnidrop send -d <bob_airdrop_url> -p airdrop` while Bob runs
    //    `omnidrop receive -o <recv_dir> -y`.
    let recv_child = base_cmd(&bob_dir, &bob_airdrop_addr)
        .args([
            "receive",
            "-o",
            bob_recv.to_str().unwrap(),
            "-y",
            "--timeout",
            "20",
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
            bundle_dir.to_str().unwrap(),
            "--text",
            utf8_text,
            "--link",
            url_link,
            "-d",
            &bob_airdrop_url,
            "-p",
            "airdrop",
            "--timeout",
            "20",
            "--json",
        ],
    );
    let send_json = parse_json(&send_out, "airdrop send file + dir + text + link");
    assert_eq!(send_json["state"], "completed");
    assert_eq!(send_json["protocol"], "airdrop");

    let recv_out = recv_guard.wait_with_output(Duration::from_secs(15));
    let recv_json = parse_json(&recv_out, "airdrop receive -o -y");
    assert_eq!(recv_json["state"], "completed");
    assert_eq!(recv_json["protocol"], "airdrop");

    // Verify received multi-chunk file and nested directory files match byte-for-byte.
    assert_eq!(
        fs::read(bob_recv.join("airdrop-payload.bin")).unwrap(),
        file_payload,
        "received AirDrop multi-chunk file must match byte-for-byte"
    );
    assert_eq!(
        fs::read(bob_recv.join("airdrop_bundle/docs/readme.md")).unwrap(),
        readme_bytes,
        "received AirDrop nested readme.md must match byte-for-byte"
    );
    assert_eq!(
        fs::read(bob_recv.join("airdrop_bundle/assets/nested/chunked.bin")).unwrap(),
        nested_payload,
        "received AirDrop nested chunked.bin must match byte-for-byte"
    );
    assert!(
        bob_recv.join("airdrop_bundle/empty_subdir").is_dir(),
        "empty subdirectory must be preserved"
    );

    // Verify UTF-8 text and URL link items arrived intact.
    let recv_items = recv_json["items"]
        .as_array()
        .expect("receive JSON must contain items array");
    assert!(
        recv_items
            .iter()
            .any(|it| it["kind"] == "text" && it["inline_text"].as_str() == Some(utf8_text)),
        "expected UTF-8 text item in received items: {recv_items:?}"
    );
    assert!(
        recv_items
            .iter()
            .any(|it| it["kind"] == "link" && it["inline_text"].as_str() == Some(url_link)),
        "expected URL link item in received items: {recv_items:?}"
    );

    assert_staging_clean(&bob_recv);

    // Also verify bare `host:port` auto-probe in `omnidrop send -d <host:port> -p airdrop`.
    let recv_bare_child = base_cmd(&bob_dir, &bob_airdrop_addr)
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
        .expect("failed to spawn Bob receive for bare host:port");
    let recv_bare_guard = ChildGuard::new(recv_bare_child);
    std::thread::sleep(Duration::from_millis(150));

    let send_bare_out = run_cli(
        &alice_dir,
        &[
            "send",
            "--text",
            "bare host:port AirDrop send",
            "-d",
            &bob_airdrop_addr,
            "-p",
            "airdrop",
            "--timeout",
            "15",
            "--json",
        ],
    );
    let send_bare_json = parse_json(&send_bare_out, "airdrop send bare host:port");
    assert_eq!(send_bare_json["state"], "completed");
    assert_eq!(send_bare_json["protocol"], "airdrop");

    let recv_bare_out = recv_bare_guard.wait_with_output(Duration::from_secs(10));
    let recv_bare_json = parse_json(&recv_bare_out, "airdrop receive bare host:port");
    assert_eq!(recv_bare_json["state"], "completed");
    assert_eq!(recv_bare_json["protocol"], "airdrop");
    assert_staging_clean(&bob_recv);

    // 3. `omnidrop config set airdrop.enabled false` persists and disables AirDrop cleanly.
    let disable_out = run_cli(&bob_dir, &["config", "set", "airdrop.enabled", "false"]);
    assert_eq!(
        disable_out.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&disable_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&disable_out.stdout).trim(),
        "airdrop.enabled\tfalse"
    );

    let get_disabled = run_cli(&bob_dir, &["config", "get", "airdrop.enabled"]);
    assert_eq!(get_disabled.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&get_disabled.stdout).trim(),
        "false"
    );

    // Probing Bob's AirDrop endpoint while disabled must fail cleanly.
    let probe_after_disable = run_cli(
        &alice_dir,
        &["device", "probe", &bob_airdrop_url, "-p", "airdrop"],
    );
    assert_ne!(
        probe_after_disable.status.code(),
        Some(0),
        "probing disabled AirDrop endpoint must fail; stdout={}",
        String::from_utf8_lossy(&probe_after_disable.stdout)
    );

    // Restart Bob's daemon and verify `airdrop.enabled == false` persisted across restart.
    assert_eq!(
        run_cli(&bob_dir, &["daemon", "stop"]).status.code(),
        Some(0)
    );
    assert_eq!(
        bob_daemon.wait_for_exit(Duration::from_secs(5)).code(),
        Some(0)
    );

    let mut bob_daemon_restarted = spawn_daemon(&bob_dir, &bob_airdrop_addr);
    wait_until_daemon_ready(&bob_dir, Duration::from_secs(5));
    let get_after_restart = run_cli(&bob_dir, &["config", "get", "airdrop.enabled"]);
    assert_eq!(get_after_restart.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&get_after_restart.stdout).trim(),
        "false"
    );

    let probe_after_restart = run_cli(
        &alice_dir,
        &["device", "probe", &bob_airdrop_url, "-p", "airdrop"],
    );
    assert_ne!(
        probe_after_restart.status.code(),
        Some(0),
        "probing persisted-disabled AirDrop endpoint after restart must fail; stdout={}",
        String::from_utf8_lossy(&probe_after_restart.stdout)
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
