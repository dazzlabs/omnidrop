//! Real two-daemon multi-process LAN end-to-end tests for the `omnidrop` CLI:
//! - `device probe` + `device list`
//! - `pair create` / `pair join --no-wait` / mutual `pair confirm` + `trust list`
//! - foreground `send` (file + nested dir with relative CWD paths) + `receive --yes --receive-dir`
//! - `send` targeting by `display_name`, `<host>:<port>`, and `--detach`
//! - piped `stdin` UTF-8 text transfer with `auto_accept_policy = trusted_only` + invalid binary stdin rejection
//! - live `SIGINT` (`Ctrl+C`) cancellation -> exit code 4
//! - clean `daemon stop` on both daemons.

#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_omnidrop");

/// RAII guard that ensures any background child process is killed and reaped
/// even if a test assertion panics.
struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn pid(&self) -> u32 {
        self.child.as_ref().expect("child already reaped").id()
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

fn base_cmd(data_dir: &Path) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env("OMNIDROP_DATA_DIR", data_dir)
        .env("OMNIDROP_DISABLE_MDNS", "1")
        .env("OMNIDROP_LAN_BIND", "127.0.0.1:0")
        .env_remove("OMNIDROP_IPC")
        .env_remove("OMNIDROP_DEVICE")
        .env_remove("OMNIDROP_PROTOCOL")
        .env_remove("OMNIDROP_RECEIVE_DIR")
        .env_remove("OMNIDROP_PROMPT_DISABLED");
    cmd
}

fn run_cli(data_dir: &Path, args: &[&str]) -> Output {
    base_cmd(data_dir)
        .args(args)
        .output()
        .expect("failed to run omnidrop")
}

fn run_cli_in_cwd(data_dir: &Path, cwd: &Path, args: &[&str]) -> Output {
    base_cmd(data_dir)
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("failed to run omnidrop")
}

fn run_cli_with_stdin(data_dir: &Path, args: &[&str], stdin_bytes: &[u8]) -> Output {
    let mut child = base_cmd(data_dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn omnidrop with stdin");
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(stdin_bytes).unwrap();
    }
    child
        .wait_with_output()
        .expect("failed waiting on omnidrop with stdin")
}

fn spawn_daemon(data_dir: &Path) -> ChildGuard {
    let child = base_cmd(data_dir)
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
        let out = run_cli(
            data_dir,
            &["daemon", "status", "--json", "owner_kind,epoch,pid"],
        );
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

fn wait_for_trusted(data_dir: &Path, expected_peer_id: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let out = run_cli(
            data_dir,
            &["trust", "list", "--json", "device_id,trust_level"],
        );
        if out.status.success() {
            if let Ok(Value::Array(records)) = serde_json::from_slice::<Value>(&out.stdout) {
                if records.iter().any(|r| {
                    r["device_id"].as_str() == Some(expected_peer_id)
                        && r["trust_level"].as_str() == Some("trusted")
                }) {
                    return;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for peer {expected_peer_id} to become trusted in {}",
            data_dir.display()
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn two_daemon_lan_probe_pair_file_dir_stdin_and_cancel_e2e() {
    let tmp = tempdir().unwrap();
    let alice_dir = tmp.path().join("alice-data");
    let bob_dir = tmp.path().join("bob-data");
    let bob_default_recv = tmp.path().join("bob-default-recv");
    let bob_manual_recv = tmp.path().join("bob-manual-recv");
    let bob_named_recv = tmp.path().join("bob-named-recv");
    let src_cwd = tmp.path().join("alice-src");
    fs::create_dir_all(&bob_default_recv).unwrap();
    fs::create_dir_all(&bob_manual_recv).unwrap();
    fs::create_dir_all(&bob_named_recv).unwrap();
    fs::create_dir_all(&src_cwd).unwrap();

    // 1. Start two real `omnidrop daemon start` processes (Alice & Bob).
    let mut alice_daemon = spawn_daemon(&alice_dir);
    let mut bob_daemon = spawn_daemon(&bob_dir);
    wait_until_daemon_ready(&alice_dir, Duration::from_secs(5));
    wait_until_daemon_ready(&bob_dir, Duration::from_secs(5));

    // Configure distinct display names and Bob's default receive directory.
    assert_eq!(
        run_cli(&alice_dir, &["config", "set", "display_name", "Alice CLI"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        run_cli(&bob_dir, &["config", "set", "display_name", "Bob CLI"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        run_cli(
            &bob_dir,
            &[
                "config",
                "set",
                "receive_directory",
                bob_default_recv.to_str().unwrap(),
            ],
        )
        .status
        .code(),
        Some(0)
    );

    let alice_status = parse_json(
        &run_cli(
            &alice_dir,
            &["status", "--json", "device_id,key_fingerprint"],
        ),
        "alice status",
    );
    let bob_status = parse_json(
        &run_cli(&bob_dir, &["status", "--json", "device_id,key_fingerprint"]),
        "bob status",
    );
    let alice_id = alice_status["device_id"].as_str().unwrap().to_string();
    let alice_fp = alice_status["key_fingerprint"]
        .as_str()
        .unwrap()
        .to_string();
    let bob_id = bob_status["device_id"].as_str().unwrap().to_string();
    let bob_fp = bob_status["key_fingerprint"].as_str().unwrap().to_string();

    // 2. Discover Bob's LAN endpoint via `pair create`, then verify `device probe` & `device list`.
    let bob_inv = parse_json(
        &run_cli(
            &bob_dir,
            &[
                "pair",
                "create",
                "--no-wait",
                "--json",
                "pairing_id,lan_hint,qr_payload,pairing_code,expires_at",
            ],
        ),
        "bob pair create",
    );
    let bob_lan_hint = bob_inv["lan_hint"].as_str().unwrap().to_string();
    assert!(!bob_lan_hint.is_empty());

    let probed = parse_json(
        &run_cli(
            &alice_dir,
            &[
                "device",
                "probe",
                &bob_lan_hint,
                "--json",
                "device_id,display_name,supported_protocols,trust_level,address_hint",
            ],
        ),
        "alice device probe bob",
    );
    assert_eq!(probed["device_id"], bob_id);
    assert_eq!(probed["display_name"], "Bob CLI");
    assert_eq!(
        probed["supported_protocols"],
        serde_json::json!(["omnidrop"])
    );
    assert_eq!(probed["trust_level"], "untrusted");
    assert_eq!(probed["address_hint"], bob_lan_hint);

    let listed = parse_json(
        &run_cli(
            &alice_dir,
            &[
                "device",
                "list",
                "--json",
                "device_id,display_name,supported_protocols,trust_level,address_hint",
            ],
        ),
        "alice device list",
    );
    let devices_arr = listed.as_array().unwrap();
    assert_eq!(devices_arr.len(), 1);
    assert_eq!(devices_arr[0]["device_id"], bob_id);
    assert_eq!(devices_arr[0]["address_hint"], bob_lan_hint);

    // 3. Pair Alice & Bob via `pair create` + `pair join --no-wait` + mutual `pair confirm`.
    let alice_inv = parse_json(
        &run_cli(
            &alice_dir,
            &[
                "pair",
                "create",
                "--json",
                "pairing_id,qr_payload,pairing_code,lan_hint,expires_at",
            ],
        ),
        "alice pair create",
    );
    let pairing_id = alice_inv["pairing_id"].as_str().unwrap().to_string();
    let alice_qr = alice_inv["qr_payload"].as_str().unwrap().to_string();
    assert!(alice_qr.starts_with("omnidrop://"));
    assert!(alice_inv["expires_at"].as_u64().unwrap() > 0);

    // Verify `pair join --no-wait` is rejected in ephemeral standalone mode with exit 2.
    let ephemeral_dir = tmp.path().join("ephemeral-data");
    let eph_join = run_cli(&ephemeral_dir, &["pair", "join", &alice_qr, "--no-wait"]);
    assert_eq!(eph_join.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&eph_join.stderr).contains("RUNTIME_DETACH_UNSUPPORTED"),
        "stderr={}",
        String::from_utf8_lossy(&eph_join.stderr)
    );

    let bob_join_out = run_cli(
        &bob_dir,
        &[
            "pair",
            "join",
            &alice_qr,
            "--no-wait",
            "--json",
            "pairing_id,peer_device_id,key_fingerprint,sas_code",
        ],
    );
    let bob_join = parse_json(&bob_join_out, "bob pair join --no-wait");
    assert_eq!(bob_join["pairing_id"], pairing_id);
    assert_eq!(bob_join["peer_device_id"], alice_id);
    assert_eq!(bob_join["key_fingerprint"], alice_fp);
    let sas_code = bob_join["sas_code"].as_str().unwrap().to_string();
    assert!(!sas_code.is_empty());
    assert!(String::from_utf8_lossy(&bob_join_out.stderr).contains(&sas_code));

    // Mutual confirm on both daemons.
    let confirm_alice = run_cli(
        &alice_dir,
        &["pair", "confirm", &pairing_id, "--fingerprint", &bob_fp],
    );
    assert_eq!(
        confirm_alice.status.code(),
        Some(0),
        "alice pair confirm failed: stderr={}",
        String::from_utf8_lossy(&confirm_alice.stderr)
    );
    let confirm_bob = run_cli(
        &bob_dir,
        &["pair", "confirm", &pairing_id, "--fingerprint", &alice_fp],
    );
    assert_eq!(
        confirm_bob.status.code(),
        Some(0),
        "bob pair confirm failed: stderr={}",
        String::from_utf8_lossy(&confirm_bob.stderr)
    );

    // Verify both daemons persist `trusted` in `omnidrop trust list`!
    wait_for_trusted(&alice_dir, &bob_id, Duration::from_secs(5));
    wait_for_trusted(&bob_dir, &alice_id, Duration::from_secs(5));

    // 4. Real multi-chunk file + nested directory transfer via `omnidrop send` + `omnidrop receive --yes`.
    let bin_bytes: Vec<u8> = (0..(300 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    fs::write(src_cwd.join("payload.bin"), &bin_bytes).unwrap();
    let bundle_dir = src_cwd.join("bundle");
    let nested_dir = bundle_dir.join("sub").join("deep");
    fs::create_dir_all(&nested_dir).unwrap();
    let root_note = b"root bundle note from Alice CLI";
    let deep_note = b"deep nested file content over LAN E2EE";
    fs::write(bundle_dir.join("root.txt"), root_note).unwrap();
    fs::write(nested_dir.join("nested.txt"), deep_note).unwrap();

    // Start Bob's `omnidrop receive --yes --receive-dir <bob_manual_recv> --json transfer_id,state` in background.
    let bob_recv_guard = ChildGuard::new(
        base_cmd(&bob_dir)
            .args([
                "receive",
                "--yes",
                "--receive-dir",
                bob_manual_recv.to_str().unwrap(),
                "--json",
                "transfer_id,state",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn bob receive"),
    );

    // Give Bob's receiver a brief moment to subscribe (also works even if offer arrives first).
    std::thread::sleep(Duration::from_millis(120));

    // Alice sends using RELATIVE paths from `src_cwd` (verifying CWD canonicalization before IPC!).
    let alice_send_out = run_cli_in_cwd(
        &alice_dir,
        &src_cwd,
        &[
            "send",
            "-d",
            &bob_id,
            "./payload.bin",
            "./bundle",
            "--json",
            "transfer_id,state",
        ],
    );
    let alice_send_json = parse_json(&alice_send_out, "alice send file+dir");
    assert_eq!(alice_send_json["state"], "completed");

    let bob_recv_out = bob_recv_guard.wait_with_output(Duration::from_secs(10));
    let bob_recv_json = parse_json(&bob_recv_out, "bob receive file+dir");
    assert_eq!(bob_recv_json["state"], "completed");
    assert_eq!(bob_recv_json["transfer_id"], alice_send_json["transfer_id"]);

    // Verify received files match source byte-for-byte.
    assert_eq!(
        fs::read(bob_manual_recv.join("payload.bin")).unwrap(),
        bin_bytes
    );
    assert_eq!(
        fs::read(bob_manual_recv.join("bundle/root.txt")).unwrap(),
        root_note
    );
    assert_eq!(
        fs::read(bob_manual_recv.join("bundle/sub/deep/nested.txt")).unwrap(),
        deep_note
    );

    // Verify `receive --yes` NEVER mutated persistent `auto_accept_policy`.
    let bob_policy = run_cli(&bob_dir, &["config", "get", "auto_accept_policy"]);
    assert_eq!(bob_policy.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&bob_policy.stdout).trim(),
        "always_ask"
    );

    // 5. Verify targeting by `display_name` ("Bob CLI") with `--from "Alice CLI"` on receiver.
    let bob_recv_named = ChildGuard::new(
        base_cmd(&bob_dir)
            .args([
                "receive",
                "--yes",
                "--from",
                "Alice CLI",
                "--receive-dir",
                bob_named_recv.to_str().unwrap(),
                "--json",
                "transfer_id,state",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn bob receive --from"),
    );
    std::thread::sleep(Duration::from_millis(120));

    let send_by_name = parse_json(
        &run_cli(
            &alice_dir,
            &[
                "send",
                "-d",
                "Bob CLI",
                "--text",
                "hello via display name",
                "--json",
                "transfer_id,state",
            ],
        ),
        "alice send by display_name",
    );
    assert_eq!(send_by_name["state"], "completed");
    let recv_named_json = parse_json(
        &bob_recv_named.wait_with_output(Duration::from_secs(10)),
        "bob receive by --from",
    );
    assert_eq!(recv_named_json["state"], "completed");
    assert_eq!(recv_named_json["transfer_id"], send_by_name["transfer_id"]);

    // 6. Piped `stdin` UTF-8 text transfer with Bob set to `auto_accept_policy = trusted_only`.
    assert_eq!(
        run_cli(
            &bob_dir,
            &["config", "set", "auto_accept_policy", "trusted_only"],
        )
        .status
        .code(),
        Some(0)
    );

    let stdin_send_out = run_cli_with_stdin(
        &alice_dir,
        &["send", "-d", &bob_id, "-", "--json", "transfer_id,state"],
        b"hello omnidrop\n",
    );
    let stdin_send_json = parse_json(&stdin_send_out, "alice piped stdin send");
    assert_eq!(stdin_send_json["state"], "completed");
    let stdin_tid = stdin_send_json["transfer_id"].as_str().unwrap().to_string();

    // Verify Bob's `omnidrop transfer list` & `transfer view` show the auto-accepted completed text transfer.
    let bob_tr_list = parse_json(
        &run_cli(
            &bob_dir,
            &["transfer", "list", "--json", "transfer_id,direction,state"],
        ),
        "bob transfer list",
    );
    assert!(
        bob_tr_list.as_array().unwrap().iter().any(|t| {
            t["transfer_id"].as_str() == Some(stdin_tid.as_str())
                && t["direction"].as_str() == Some("incoming")
                && t["state"].as_str() == Some("completed")
        }),
        "expected completed transfer {stdin_tid} in bob transfer list: {bob_tr_list}"
    );
    let bob_tr_view = parse_json(
        &run_cli(
            &bob_dir,
            &["transfer", "view", &stdin_tid, "--json", "state,items"],
        ),
        "bob transfer view",
    );
    assert_eq!(bob_tr_view["state"], "completed");
    assert_eq!(bob_tr_view["items"][0]["inline_text"], "hello omnidrop\n");

    // Verify non-UTF-8 binary stdin is rejected before IPC with exit 2 (`INVALID_ARGUMENT`).
    let bad_stdin = run_cli_with_stdin(
        &alice_dir,
        &["send", "-d", &bob_id, "-"],
        &[0xff, 0xfe, 0x00, 0x80],
    );
    assert_eq!(bad_stdin.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad_stdin.stderr).contains("INVALID_ARGUMENT"));

    // 7. Verify `--detach` + direct `<host>:<port>` auto-probe targeting on attached daemon.
    let detach_out = parse_json(
        &run_cli(
            &alice_dir,
            &[
                "send",
                "-d",
                &bob_lan_hint,
                "--text",
                "detached host:port transfer",
                "--detach",
                "--json",
                "transfer_id,state",
            ],
        ),
        "alice detached send to host:port",
    );
    let detach_tid = detach_out["transfer_id"].as_str().unwrap().to_string();
    assert!(!detach_tid.is_empty());

    // Wait briefly for the detached transfer to finish in the background daemon.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let view = parse_json(
            &run_cli(
                &alice_dir,
                &["transfer", "view", &detach_tid, "--json", "state"],
            ),
            "alice view detached transfer",
        );
        if view["state"] == "completed" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "detached transfer did not complete in background: {view}"
        );
        std::thread::sleep(Duration::from_millis(30));
    }

    // 8. Verify live `SIGINT` (`Ctrl+C`) cancellation during foreground `send` -> exit 4.
    assert_eq!(
        run_cli(
            &bob_dir,
            &["config", "set", "auto_accept_policy", "always_ask"],
        )
        .status
        .code(),
        Some(0)
    );
    let cancel_send_guard = ChildGuard::new(
        base_cmd(&alice_dir)
            .args(["send", "-d", &bob_id, "--text", "please cancel via sigint"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn foreground send for SIGINT test"),
    );

    // Wait until Bob receives the `waiting_acceptance` offer so Alice is actively waiting.
    let offer_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let pending = parse_json(
            &run_cli(
                &bob_dir,
                &[
                    "transfer",
                    "list",
                    "--direction",
                    "incoming",
                    "--state",
                    "waiting_acceptance",
                    "--json",
                    "transfer_id,state",
                ],
            ),
            "bob list waiting_acceptance",
        );
        if !pending.as_array().unwrap().is_empty() {
            break;
        }
        assert!(
            Instant::now() < offer_deadline,
            "timed out waiting for offer before SIGINT"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    // Send SIGINT to Alice's foreground `omnidrop send` process.
    let sig_status = Command::new("kill")
        .args(["-INT", &cancel_send_guard.pid().to_string()])
        .status()
        .expect("failed invoking kill -INT");
    assert!(sig_status.success());

    let cancel_out = cancel_send_guard.wait_with_output(Duration::from_secs(5));
    assert_eq!(
        cancel_out.status.code(),
        Some(4),
        "expected exit code 4 (Cancelled) on SIGINT; stderr={}",
        String::from_utf8_lossy(&cancel_out.stderr)
    );

    // 9. Cleanly stop both daemons via `omnidrop daemon stop`.
    let stop_alice = run_cli(&alice_dir, &["daemon", "stop"]);
    assert_eq!(
        stop_alice.status.code(),
        Some(0),
        "alice daemon stop failed: stderr={}",
        String::from_utf8_lossy(&stop_alice.stderr)
    );
    assert_eq!(
        alice_daemon.wait_for_exit(Duration::from_secs(5)).code(),
        Some(0)
    );

    let stop_bob = run_cli(&bob_dir, &["daemon", "stop"]);
    assert_eq!(
        stop_bob.status.code(),
        Some(0),
        "bob daemon stop failed: stderr={}",
        String::from_utf8_lossy(&stop_bob.stderr)
    );
    assert_eq!(
        bob_daemon.wait_for_exit(Duration::from_secs(5)).code(),
        Some(0)
    );
}

#[test]
fn foreground_pair_create_yes_and_pair_join_yes_e2e() {
    let tmp = tempdir().unwrap();
    let alice_dir = tmp.path().join("alice-fg-data");
    let bob_dir = tmp.path().join("bob-fg-data");

    let mut alice_daemon = spawn_daemon(&alice_dir);
    let mut bob_daemon = spawn_daemon(&bob_dir);
    wait_until_daemon_ready(&alice_dir, Duration::from_secs(5));
    wait_until_daemon_ready(&bob_dir, Duration::from_secs(5));

    let alice_id = parse_json(
        &run_cli(&alice_dir, &["status", "--json", "device_id"]),
        "alice status",
    )["device_id"]
        .as_str()
        .unwrap()
        .to_string();
    let bob_id = parse_json(
        &run_cli(&bob_dir, &["status", "--json", "device_id"]),
        "bob status",
    )["device_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Start Alice's foreground `pair create --yes --json pairing_id,qr_payload`
    // and read the first NDJSON line containing `qr_payload` while Alice stays waiting!
    let mut alice_pair_child = base_cmd(&alice_dir)
        .args([
            "pair",
            "create",
            "--yes",
            "--json",
            "pairing_id,qr_payload,expires_at",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn foreground pair create --yes");

    let mut stdout_reader = std::io::BufReader::new(alice_pair_child.stdout.take().unwrap());
    let mut first_line = String::new();
    std::io::BufRead::read_line(&mut stdout_reader, &mut first_line)
        .expect("failed reading invitation line from foreground pair create");
    let inv_json: Value = serde_json::from_str(&first_line)
        .unwrap_or_else(|e| panic!("invalid invitation NDJSON ({e}): line={first_line}"));
    let qr_payload = inv_json["qr_payload"].as_str().unwrap().to_string();
    let alice_pair_guard = ChildGuard::new(alice_pair_child);

    // Bob runs foreground `pair join <qr> --yes --json pairing_id,peer_device_id,sas_code`!
    let bob_join_out = run_cli(
        &bob_dir,
        &[
            "pair",
            "join",
            &qr_payload,
            "--yes",
            "--json",
            "pairing_id,peer_device_id,sas_code",
        ],
    );
    let bob_join_json = parse_json(&bob_join_out, "bob foreground pair join --yes");
    assert_eq!(bob_join_json["peer_device_id"], alice_id);
    let sas = bob_join_json["sas_code"].as_str().unwrap().to_string();
    assert!(!sas.is_empty());

    // Alice's foreground `pair create --yes` must complete cleanly with exit 0 and print SAS on stderr!
    let alice_pair_out = alice_pair_guard.wait_with_output(Duration::from_secs(10));
    assert_eq!(
        alice_pair_out.status.code(),
        Some(0),
        "alice foreground pair create --yes failed: stderr={}",
        String::from_utf8_lossy(&alice_pair_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&alice_pair_out.stderr).contains(&sas),
        "expected matching SAS {sas} on Alice stderr: {}",
        String::from_utf8_lossy(&alice_pair_out.stderr)
    );

    // Both daemons must persist `trusted`.
    wait_for_trusted(&alice_dir, &bob_id, Duration::from_secs(5));
    wait_for_trusted(&bob_dir, &alice_id, Duration::from_secs(5));

    // Cleanly stop both daemons.
    assert_eq!(
        run_cli(&alice_dir, &["daemon", "stop"]).status.code(),
        Some(0)
    );
    assert_eq!(
        alice_daemon.wait_for_exit(Duration::from_secs(5)).code(),
        Some(0)
    );
    assert_eq!(
        run_cli(&bob_dir, &["daemon", "stop"]).status.code(),
        Some(0)
    );
    assert_eq!(
        bob_daemon.wait_for_exit(Duration::from_secs(5)).code(),
        Some(0)
    );
}
