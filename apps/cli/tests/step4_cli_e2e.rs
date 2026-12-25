//! Real multi-process CLI end-to-end tests for WebSession and LocalSend v2 interop:
//! - Clientless `WebSession` (`web --detach`, `GET /s/<token>` Emerald Teal HTML,
//!   `web ls`, `web approve`/`reject`/`close`, `web ./file --detach` canonicalization +
//!   symlink rejection, foreground `web -y` auto-approve + guest upload + `SIGINT` exit 4,
//!   and `cli_ephemeral` detach rejection)
//! - LocalSend v2 PIN config (`config set localsend.pin` / `localsend.require_pin`,
//!   `config get localsend.pin_configured`, write-only protection, zero PIN leak in `config ls`)
//! - Two-daemon LocalSend v2 `device probe`, directory `ADAPTER_CAPABILITY_UNSUPPORTED` (exit 2),
//!   missing/wrong PIN (`ADAPTER_PIN_REQUIRED` / `ADAPTER_PIN_INVALID`, exit 3), and valid
//!   `--pin-stdin` transfer + `receive -y -o`.

#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use dazzdrop_transport::compute_web_guest_proof;
use serde_json::{json, Value};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_dazzdrop");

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

fn base_cmd_with_ls_proto(data_dir: &Path, localsend_bind: &str, localsend_proto: &str) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env("DAZZDROP_DATA_DIR", data_dir)
        .env("DAZZDROP_DISABLE_MDNS", "1")
        .env("DAZZDROP_LAN_BIND", "127.0.0.1:0")
        .env("DAZZDROP_LOCALSEND_BIND", localsend_bind)
        .env("DAZZDROP_LOCALSEND_PROTOCOL", localsend_proto)
        .env("DAZZDROP_WEB_BIND", "127.0.0.1:0")
        .env_remove("DAZZDROP_IPC")
        .env_remove("DAZZDROP_DEVICE")
        .env_remove("DAZZDROP_PROTOCOL")
        .env_remove("DAZZDROP_RECEIVE_DIR")
        .env_remove("DAZZDROP_PROMPT_DISABLED");
    cmd
}

fn base_cmd(data_dir: &Path, localsend_bind: &str) -> Command {
    base_cmd_with_ls_proto(data_dir, localsend_bind, "http")
}

fn run_cli(data_dir: &Path, args: &[&str]) -> Output {
    base_cmd(data_dir, "127.0.0.1:0")
        .args(args)
        .output()
        .expect("failed to run dazzdrop")
}

fn run_cli_in_cwd(data_dir: &Path, cwd: &Path, args: &[&str]) -> Output {
    base_cmd(data_dir, "127.0.0.1:0")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("failed to run dazzdrop")
}

fn run_cli_with_stdin(data_dir: &Path, args: &[&str], stdin_bytes: &[u8]) -> Output {
    let mut child = base_cmd(data_dir, "127.0.0.1:0")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn dazzdrop with stdin");
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(stdin_bytes).unwrap();
    }
    child
        .wait_with_output()
        .expect("failed waiting on dazzdrop with stdin")
}

fn spawn_daemon(data_dir: &Path, localsend_bind: &str) -> ChildGuard {
    spawn_daemon_with_ls_proto(data_dir, localsend_bind, "http")
}

fn spawn_daemon_with_ls_proto(
    data_dir: &Path,
    localsend_bind: &str,
    localsend_proto: &str,
) -> ChildGuard {
    let child = base_cmd_with_ls_proto(data_dir, localsend_bind, localsend_proto)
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

struct HttpResp {
    status: u16,
    content_type: Option<String>,
    body: Vec<u8>,
}

fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResp {
    let mut stream = TcpStream::connect(addr).expect("failed to connect to web_local server");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    if !body.is_empty() {
        stream.write_all(body).unwrap();
    }
    stream.flush().unwrap();

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line).unwrap();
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
        reader.read_line(&mut line).unwrap();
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
        reader.read_exact(&mut resp_body).unwrap();
    } else {
        reader.read_to_end(&mut resp_body).unwrap();
    }

    HttpResp {
        status,
        content_type,
        body: resp_body,
    }
}

fn reserve_ephemeral_loopback_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().unwrap().port()
}

#[test]
fn web_session_detach_html_list_close_items_symlink_and_localsend_pin_config_e2e() {
    let tmp = tempdir().unwrap();
    let ephemeral_dir = tmp.path().join("ephemeral-data");
    let daemon_dir = tmp.path().join("daemon-data");
    let cli_cwd = tmp.path().join("cli-cwd");
    fs::create_dir_all(&cli_cwd).unwrap();

    // 0. `web --detach` in standalone (`cli_ephemeral`) mode fails with
    //    `RUNTIME_DETACH_UNSUPPORTED` (exit 2).
    let ephem_detach = run_cli(&ephemeral_dir, &["web", "--detach"]);
    assert_eq!(
        ephem_detach.status.code(),
        Some(2),
        "stderr={}",
        String::from_utf8_lossy(&ephem_detach.stderr)
    );
    assert!(String::from_utf8_lossy(&ephem_detach.stderr).contains("RUNTIME_DETACH_UNSUPPORTED"));

    // 1. Spawn real `dazzdrop daemon start` with isolated ephemeral ports.
    let mut daemon = spawn_daemon(&daemon_dir, "127.0.0.1:0");
    let ready = wait_until_daemon_ready(&daemon_dir, Duration::from_secs(5));
    assert_eq!(ready["owner_kind"], "daemon");

    // 2. `dazzdrop web --detach --json` creates bidirectional session!
    let created = parse_json(
        &run_cli(&daemon_dir, &["web", "--ttl", "180", "--detach", "--json"]),
        "web --detach",
    );
    let session_id = created["session_id"].as_str().unwrap().to_string();
    let access_url = created["access_url"].as_str().unwrap().to_string();
    assert_eq!(created["mode"], "bidirectional");
    assert_eq!(created["state"], "active");
    assert!(!created["pairing_code"].as_str().unwrap_or("").is_empty());
    assert!(created["expires_at"].as_u64().unwrap_or(0) > 0);

    // Verify `GET /s/<token>` serves 200 Emerald Teal HTML!
    let (web_addr, session_token, session_secret) = parse_web_access_url(&access_url);
    let connect_addr = SocketAddr::from(([127, 0, 0, 1], web_addr.port()));
    let html_resp = http_request(
        connect_addr,
        "GET",
        &format!("/s/{session_token}"),
        &[],
        b"",
    );
    assert_eq!(html_resp.status, 200);
    assert!(
        html_resp
            .content_type
            .as_deref()
            .unwrap_or("")
            .contains("text/html"),
        "unexpected content-type: {:?}",
        html_resp.content_type
    );
    let html = String::from_utf8_lossy(&html_resp.body);
    assert!(html.contains("DazzDrop"));
    assert!(
        html.to_ascii_lowercase().contains("#009c89")
            && html.to_ascii_lowercase().contains("#007c6d"),
        "expected Emerald Teal tokens (#009C89 / #007C6D) in guest HTML"
    );

    // `dazzdrop web ls --json` shows the active session!
    let active_list = parse_json(
        &run_cli(&daemon_dir, &["web", "ls", "--json"]),
        "web ls active",
    );
    let arr = active_list.as_array().unwrap();
    assert!(arr
        .iter()
        .any(|s| s["session_id"] == session_id && s["state"] == "active"));

    // Exercise `dazzdrop web reject <session_id> <pending_peer_id>` then `web approve`!
    let nonce1 = "detach-nonce-reject";
    let join1_body = serde_json::to_vec(&json!({
        "guest_label": "Guest One",
        "guest_nonce": nonce1,
        "proof": compute_web_guest_proof(&session_token, &session_secret, nonce1),
    }))
    .unwrap();
    let join1 = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/join"),
        &[("Content-Type", "application/json")],
        &join1_body,
    );
    assert_eq!(join1.status, 200);
    let guest1_id = serde_json::from_slice::<Value>(&join1.body).unwrap()["guest_id"]
        .as_str()
        .unwrap()
        .to_string();

    let rejected = parse_json(
        &run_cli(
            &daemon_dir,
            &["web", "reject", &session_id, &guest1_id, "--json"],
        ),
        "web reject",
    );
    assert_eq!(rejected["state"], "active");

    let nonce2 = "detach-nonce-approve";
    let join2_body = serde_json::to_vec(&json!({
        "guest_label": "Guest Two",
        "guest_nonce": nonce2,
        "proof": compute_web_guest_proof(&session_token, &session_secret, nonce2),
    }))
    .unwrap();
    let join2 = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/join"),
        &[("Content-Type", "application/json")],
        &join2_body,
    );
    assert_eq!(join2.status, 200);
    let guest2_id = serde_json::from_slice::<Value>(&join2.body).unwrap()["guest_id"]
        .as_str()
        .unwrap()
        .to_string();

    let approved = parse_json(
        &run_cli(
            &daemon_dir,
            &["web", "approve", &session_id, &guest2_id, "--json"],
        ),
        "web approve",
    );
    assert_eq!(approved["state"], "paired");
    assert_eq!(approved["paired_guest_id"], guest2_id);

    // `dazzdrop web close <id>` transitions to `closed`!
    let closed = parse_json(
        &run_cli(&daemon_dir, &["web", "close", &session_id, "--json"]),
        "web close",
    );
    assert_eq!(closed["session_id"], session_id);
    assert_eq!(closed["state"], "closed");

    let active_after = parse_json(
        &run_cli(&daemon_dir, &["web", "list", "--json"]),
        "web list after close",
    );
    assert!(active_after
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["session_id"] != session_id));

    let closed_list = parse_json(
        &run_cli(&daemon_dir, &["web", "list", "--all", "--json"]),
        "web list --all",
    );
    assert!(closed_list
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["session_id"] == session_id && s["state"] == "closed"));

    // 3. `web ./file --detach` canonicalizes against CLI CWD, creates `send_to_web`,
    //    and rejects symlinks (`PATH_SYMLINK_REJECTED`).
    let preset_file = cli_cwd.join("preset.txt");
    fs::write(&preset_file, b"preset web payload").unwrap();
    let symlink_file = cli_cwd.join("preset-link.txt");
    symlink(&preset_file, &symlink_file).unwrap();

    let symlink_out = run_cli_in_cwd(
        &daemon_dir,
        &cli_cwd,
        &["web", "./preset-link.txt", "--detach"],
    );
    assert_eq!(
        symlink_out.status.code(),
        Some(1),
        "expected symlink rejection, stderr={}",
        String::from_utf8_lossy(&symlink_out.stderr)
    );
    assert!(String::from_utf8_lossy(&symlink_out.stderr).contains("PATH_SYMLINK_REJECTED"));

    let preset_ws = parse_json(
        &run_cli_in_cwd(
            &daemon_dir,
            &cli_cwd,
            &["web", "./preset.txt", "--detach", "--json"],
        ),
        "web ./preset.txt --detach",
    );
    assert_eq!(preset_ws["mode"], "send_to_web");
    assert_eq!(preset_ws["state"], "active");
    let preset_tid = preset_ws["preset_transfer_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .expect("preset_transfer_id should be created")
        .to_string();
    let preset_sid = preset_ws["session_id"].as_str().unwrap();
    assert_eq!(
        run_cli(&daemon_dir, &["web", "close", preset_sid])
            .status
            .code(),
        Some(0)
    );
    // Cancel the preserved preset draft via `status --cancel` before clean `daemon stop`.
    let cancelled = parse_json(
        &run_cli(&daemon_dir, &["status", "--cancel", &preset_tid, "--json"]),
        "status --cancel preset draft",
    );
    assert_eq!(cancelled["state"], "cancelled");

    // 4. `config set localsend.pin 2468` + `config set localsend.require_pin true` ->
    //    `config get localsend.pin_configured` == `true`, raw PIN never in `config ls`.
    let set_pin = run_cli(&daemon_dir, &["config", "set", "localsend.pin", "2468"]);
    assert_eq!(
        set_pin.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&set_pin.stderr)
    );
    assert!(!String::from_utf8_lossy(&set_pin.stdout).contains("2468"));
    assert!(!String::from_utf8_lossy(&set_pin.stderr).contains("2468"));

    let set_req = run_cli(
        &daemon_dir,
        &["config", "set", "localsend.require_pin", "true"],
    );
    assert_eq!(
        set_req.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&set_req.stderr)
    );

    let get_cfg = run_cli(&daemon_dir, &["config", "get", "localsend.pin_configured"]);
    assert_eq!(get_cfg.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&get_cfg.stdout).trim(), "true");

    let get_raw_pin = run_cli(&daemon_dir, &["config", "get", "localsend.pin"]);
    assert_eq!(get_raw_pin.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&get_raw_pin.stderr).contains("INVALID_ARGUMENT"));

    let list_out = run_cli(&daemon_dir, &["config", "ls"]);
    assert_eq!(list_out.status.code(), Some(0));
    let list_text = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_text.contains("localsend.pin_configured\ttrue"));
    assert!(list_text.contains("localsend.require_pin\ttrue"));
    assert!(!list_text.contains("2468"));

    // 5. Clean `daemon stop`.
    let stop = run_cli(&daemon_dir, &["daemon", "stop"]);
    assert_eq!(
        stop.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert_eq!(daemon.wait_for_exit(Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn foreground_web_session_auto_approve_upload_and_sigint_close_e2e() {
    let tmp = tempdir().unwrap();
    let daemon_dir = tmp.path().join("daemon-data");
    let recv_dir = tmp.path().join("web-recv");
    fs::create_dir_all(&recv_dir).unwrap();

    let mut daemon = spawn_daemon(&daemon_dir, "127.0.0.1:0");
    wait_until_daemon_ready(&daemon_dir, Duration::from_secs(5));
    assert_eq!(
        run_cli(
            &daemon_dir,
            &[
                "config",
                "set",
                "receive_directory",
                recv_dir.to_str().unwrap(),
            ],
        )
        .status
        .code(),
        Some(0)
    );

    // Spawn foreground `dazzdrop web -y --json` (defaults to bidirectional) with NDJSON output.
    let mut child = base_cmd(&daemon_dir, "127.0.0.1:0")
        .args(["web", "-y", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn foreground web -y");

    let mut stdout_reader = BufReader::new(child.stdout.take().unwrap());
    let mut first_line = String::new();
    stdout_reader
        .read_line(&mut first_line)
        .expect("expected initial web session line");
    let ws_guard = ChildGuard::new(child);

    let created: Value = serde_json::from_str(first_line.trim())
        .unwrap_or_else(|e| panic!("invalid JSON line ({e}): {first_line}"));
    let session_id = created["session_id"].as_str().unwrap().to_string();
    let access_url = created["access_url"].as_str().unwrap().to_string();
    let (web_addr, session_token, session_secret) = parse_web_access_url(&access_url);
    let connect_addr = SocketAddr::from(([127, 0, 0, 1], web_addr.port()));

    // Browser guest joins with valid SHA-256 fragment proof -> foreground `-y` auto-approves!
    let guest_nonce = "cli-e2e-nonce-01";
    let proof = compute_web_guest_proof(&session_token, &session_secret, guest_nonce);
    let join_body = serde_json::to_vec(&json!({
        "guest_label": "CLI E2E Browser",
        "guest_nonce": guest_nonce,
        "proof": proof,
    }))
    .unwrap();
    let join_resp = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/join"),
        &[("Content-Type", "application/json")],
        &join_body,
    );
    assert_eq!(join_resp.status, 200);
    let join_json: Value = serde_json::from_slice(&join_resp.body).unwrap();
    let guest_auth = format!("Bearer {}", join_json["guest_auth_token"].as_str().unwrap());

    // Wait until foreground `-y` transitions the session to `paired`.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let list = parse_json(
            &run_cli(&daemon_dir, &["web", "ls", "--json=session_id,state"]),
            "poll paired web session",
        );
        if list
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["session_id"] == session_id && s["state"] == "paired")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "foreground web -y did not auto-approve guest in time"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    // Guest offers & uploads a file -> foreground `-y` auto-accepts incoming upload!
    let payload = b"uploaded through foreground dazzdrop web -y!";
    let offer_body = serde_json::to_vec(&json!({
        "items": [{
            "item_id": "item-1",
            "kind": "file",
            "name": "from-browser.txt",
            "relative_path": "from-browser.txt",
            "size_bytes": payload.len(),
            "mime_type": "text/plain",
        }]
    }))
    .unwrap();
    let offer_resp = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/offer"),
        &[
            ("Content-Type", "application/json"),
            ("Authorization", &guest_auth),
        ],
        &offer_body,
    );
    assert_eq!(offer_resp.status, 200);
    let offer_json: Value = serde_json::from_slice(&offer_resp.body).unwrap();
    let upload_tid = offer_json["transfer_id"].as_str().unwrap();

    let upload_resp = http_request(
        connect_addr,
        "POST",
        &format!("/api/web/v1/sessions/{session_token}/upload/{upload_tid}/item-1"),
        &[
            ("Content-Type", "application/octet-stream"),
            ("Authorization", &guest_auth),
        ],
        payload,
    );
    assert_eq!(
        upload_resp.status,
        200,
        "upload failed: {}",
        String::from_utf8_lossy(&upload_resp.body)
    );
    assert_eq!(
        fs::read(recv_dir.join("from-browser.txt")).unwrap(),
        payload
    );

    // Send SIGINT (`Ctrl+C`) -> CLI calls `web_session.close` and exits with code 4!
    let kill_status = Command::new("kill")
        .args(["-INT", &ws_guard.pid().to_string()])
        .status()
        .expect("failed to send SIGINT");
    assert!(kill_status.success());

    let ws_out = ws_guard.wait_with_output(Duration::from_secs(5));
    assert_eq!(
        ws_out.status.code(),
        Some(4),
        "expected exit 4 on SIGINT, stderr={}",
        String::from_utf8_lossy(&ws_out.stderr)
    );
    let ws_stderr = String::from_utf8_lossy(&ws_out.stderr);
    assert!(ws_stderr.contains("web_session.updated"));
    assert!(ws_stderr.contains("transfer.offer_received"));

    // Verify session is closed on the daemon and stop cleanly.
    let closed_list = parse_json(
        &run_cli(&daemon_dir, &["web", "ls", "--all", "--json"]),
        "web ls --all after SIGINT",
    );
    assert!(closed_list
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["session_id"] == session_id && s["state"] == "closed"));

    let stop = run_cli(&daemon_dir, &["daemon", "stop"]);
    assert_eq!(stop.status.code(), Some(0));
    assert_eq!(daemon.wait_for_exit(Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn two_daemon_localsend_probe_pin_and_capability_cli_e2e() {
    let tmp = tempdir().unwrap();
    let alice_dir = tmp.path().join("alice-data");
    let bob_dir = tmp.path().join("bob-data");
    let bob_recv = tmp.path().join("bob-ls-recv");
    let src_dir = tmp.path().join("send-folder");
    fs::create_dir_all(&bob_recv).unwrap();
    fs::create_dir_all(&src_dir).unwrap();

    let src_file = tmp.path().join("localsend-note.txt");
    let payload = b"Hello LocalSend v2 via DazzDrop CLI with --pin-stdin!";
    fs::write(&src_file, payload).unwrap();
    fs::write(src_dir.join("nested.txt"), b"inside dir").unwrap();

    let bob_ls_port = reserve_ephemeral_loopback_port();
    let bob_ls_bind = format!("127.0.0.1:{bob_ls_port}");
    let bob_ls_url = format!("https://127.0.0.1:{bob_ls_port}");

    let mut alice_daemon = spawn_daemon_with_ls_proto(&alice_dir, "127.0.0.1:0", "https");
    let mut bob_daemon = spawn_daemon_with_ls_proto(&bob_dir, &bob_ls_bind, "https");
    wait_until_daemon_ready(&alice_dir, Duration::from_secs(5));
    wait_until_daemon_ready(&bob_dir, Duration::from_secs(5));

    assert_eq!(
        run_cli(
            &bob_dir,
            &["config", "set", "display_name", "Bob LocalSend"]
        )
        .status
        .code(),
        Some(0)
    );

    // 1. `dazzdrop device probe <https://...>` and `device probe <host:port> -p localsend`
    let probed_url = parse_json(
        &run_cli(&alice_dir, &["device", "probe", &bob_ls_url, "--json"]),
        "device probe https URL",
    );
    assert!(probed_url["supported_protocols"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == "localsend"));

    let probed_flag = parse_json(
        &run_cli(
            &alice_dir,
            &["device", "probe", &bob_ls_bind, "-p", "localsend", "--json"],
        ),
        "device probe host:port -p localsend",
    );
    assert_eq!(probed_flag["device_id"], probed_url["device_id"]);

    // 2. Sending a directory over LocalSend fails with `ADAPTER_CAPABILITY_UNSUPPORTED` (exit 2).
    let dir_out = run_cli(
        &alice_dir,
        &[
            "send",
            src_dir.to_str().unwrap(),
            "-d",
            &bob_ls_url,
            "-p",
            "localsend",
        ],
    );
    assert_eq!(
        dir_out.status.code(),
        Some(2),
        "expected exit 2 (ADAPTER_CAPABILITY_UNSUPPORTED), stderr={}",
        String::from_utf8_lossy(&dir_out.stderr)
    );
    assert!(String::from_utf8_lossy(&dir_out.stderr).contains("ADAPTER_CAPABILITY_UNSUPPORTED"));

    // 3. Configure PIN on Bob: missing PIN -> exit 3 (`ADAPTER_PIN_REQUIRED`),
    //    wrong PIN -> exit 3 (`ADAPTER_PIN_INVALID`).
    assert_eq!(
        run_cli(&bob_dir, &["config", "set", "localsend.pin", "2468"])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        run_cli(
            &bob_dir,
            &["config", "set", "localsend.require_pin", "true"],
        )
        .status
        .code(),
        Some(0)
    );

    let no_pin = run_cli(
        &alice_dir,
        &[
            "send",
            src_file.to_str().unwrap(),
            "-d",
            &bob_ls_url,
            "-p",
            "localsend",
        ],
    );
    assert_eq!(
        no_pin.status.code(),
        Some(3),
        "expected exit 3 (ADAPTER_PIN_REQUIRED), stderr={}",
        String::from_utf8_lossy(&no_pin.stderr)
    );
    assert!(String::from_utf8_lossy(&no_pin.stderr).contains("ADAPTER_PIN_REQUIRED"));

    let bad_pin = run_cli(
        &alice_dir,
        &[
            "send",
            src_file.to_str().unwrap(),
            "-d",
            &bob_ls_bind,
            "-p",
            "localsend",
            "--pin",
            "0000",
        ],
    );
    assert_eq!(
        bad_pin.status.code(),
        Some(3),
        "expected exit 3 (ADAPTER_PIN_INVALID), stderr={}",
        String::from_utf8_lossy(&bad_pin.stderr)
    );
    assert!(String::from_utf8_lossy(&bad_pin.stderr).contains("ADAPTER_PIN_INVALID"));

    // 4. Valid PIN via `--pin-stdin` + Bob `dazzdrop receive -y -o` -> exit 0!
    let recv_child = base_cmd(&bob_dir, &bob_ls_bind)
        .args([
            "receive",
            "-y",
            "-o",
            bob_recv.to_str().unwrap(),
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

    let send_ok = run_cli_with_stdin(
        &alice_dir,
        &[
            "send",
            src_file.to_str().unwrap(),
            "-d",
            &bob_ls_bind,
            "-p",
            "localsend",
            "--pin-stdin",
            "--json",
        ],
        b"2468\n",
    );
    let send_json = parse_json(&send_ok, "localsend send --pin-stdin");
    assert_eq!(send_json["state"], "completed");
    assert_eq!(send_json["protocol"], "localsend");

    let recv_out = recv_guard.wait_with_output(Duration::from_secs(10));
    let recv_json = parse_json(&recv_out, "localsend receive -y -o");
    assert_eq!(recv_json["state"], "completed");
    assert_eq!(recv_json["protocol"], "localsend");
    assert_eq!(
        fs::read(bob_recv.join("localsend-note.txt")).unwrap(),
        payload
    );

    // 5. Clean `daemon stop` on both daemons.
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
        bob_daemon.wait_for_exit(Duration::from_secs(5)).code(),
        Some(0)
    );
}
