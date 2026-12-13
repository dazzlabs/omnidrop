use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use omnidrop_core::{
    CoreError, CoreResult, ErrorCode, ItemKind, TransferDirection, TransferState, WebSessionMode,
    WebSessionState,
};
use omnidrop_protocol::sha256_hex;
use omnidrop_transport::{
    compute_web_guest_proof, constant_time_eq, map_core_error_to_http_status,
    verify_web_guest_proof, WebDownloadSource, WebGuestDownloadPayload, WebGuestEvent,
    WebGuestJoinRequest, WebGuestJoinResponse, WebGuestOfferItem, WebGuestOfferRequest,
    WebGuestSessionMeta, WebGuestTransferItemView, WebGuestTransferSummary, WebLocalHandler,
    WebLocalServer, WebUploadBody,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

// -----------------------------------------------------------------------------
// In-Memory Reference WebLocalHandler for End-to-End HTTP Verification
// -----------------------------------------------------------------------------

struct MockSession {
    meta: WebGuestSessionMeta,
    secret: String,
    guest_id: Option<String>,
    guest_auth_token: Option<String>,
    expired: bool,
    disconnected: bool,
    transfers: Vec<WebGuestTransferSummary>,
    uploaded_bytes: HashMap<(String, String), Vec<u8>>,
    download_sources: HashMap<(String, String), WebGuestDownloadPayload>,
    sse_subscribers: Vec<mpsc::UnboundedSender<WebGuestEvent>>,
}

struct MockWebHandler {
    sessions: Mutex<HashMap<String, MockSession>>,
    next_transfer_seq: Mutex<u64>,
}

impl MockWebHandler {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            sessions: Mutex::new(HashMap::new()),
            next_transfer_seq: Mutex::new(1),
        })
    }

    fn insert_session(
        &self,
        token: &str,
        secret: &str,
        mode: WebSessionMode,
        host_display_name: &str,
    ) {
        let mut map = self.sessions.lock().unwrap();
        map.insert(
            token.to_owned(),
            MockSession {
                meta: WebGuestSessionMeta {
                    session_id: format!("ws-{token}"),
                    mode,
                    state: WebSessionState::Active,
                    host_display_name: host_display_name.to_owned(),
                    expires_at: 4_102_444_800_000,
                },
                secret: secret.to_owned(),
                guest_id: None,
                guest_auth_token: None,
                expired: false,
                disconnected: false,
                transfers: Vec::new(),
                uploaded_bytes: HashMap::new(),
                download_sources: HashMap::new(),
                sse_subscribers: Vec::new(),
            },
        );
    }

    fn mark_expired(&self, token: &str) {
        let mut map = self.sessions.lock().unwrap();
        if let Some(sess) = map.get_mut(token) {
            sess.expired = true;
            sess.meta.state = WebSessionState::Expired;
        }
    }

    fn approve_guest(&self, token: &str) {
        let mut map = self.sessions.lock().unwrap();
        let sess = map.get_mut(token).expect("session must exist");
        sess.meta.state = WebSessionState::Paired;
        let ev = WebGuestEvent {
            kind: "session_updated".into(),
            payload: json!({
                "session_id": sess.meta.session_id,
                "state": "paired",
                "mode": sess.meta.mode,
            }),
        };
        sess.sse_subscribers
            .retain(|tx| tx.send(ev.clone()).is_ok());
    }

    fn push_event(&self, token: &str, event: WebGuestEvent) {
        let mut map = self.sessions.lock().unwrap();
        if let Some(sess) = map.get_mut(token) {
            sess.sse_subscribers
                .retain(|tx| tx.send(event.clone()).is_ok());
        }
    }

    fn register_host_download(
        &self,
        token: &str,
        transfer_id: &str,
        item_id: &str,
        payload: WebGuestDownloadPayload,
    ) {
        let mut map = self.sessions.lock().unwrap();
        let sess = map.get_mut(token).expect("session must exist");
        let item_view = WebGuestTransferItemView {
            item_id: item_id.to_owned(),
            kind: ItemKind::File,
            name: payload.file_name.clone(),
            relative_path: Some(payload.file_name.clone()),
            size_bytes: payload.size_bytes,
            bytes_transferred: payload.size_bytes,
            mime_type: Some(payload.mime_type.clone()),
            inline_text: None,
            completed: true,
        };
        sess.transfers.push(WebGuestTransferSummary {
            transfer_id: transfer_id.to_owned(),
            direction: TransferDirection::Outgoing,
            state: TransferState::WaitingAcceptance,
            total_bytes: payload.size_bytes,
            bytes_transferred: 0,
            items: vec![item_view],
            error_code: None,
        });
        sess.download_sources
            .insert((transfer_id.to_owned(), item_id.to_owned()), payload);
    }

    fn uploaded_payload(&self, token: &str, transfer_id: &str, item_id: &str) -> Option<Vec<u8>> {
        let map = self.sessions.lock().unwrap();
        map.get(token)
            .and_then(|s| {
                s.uploaded_bytes
                    .get(&(transfer_id.to_owned(), item_id.to_owned()))
            })
            .cloned()
    }

    fn was_disconnected(&self, token: &str) -> bool {
        let map = self.sessions.lock().unwrap();
        map.get(token).is_some_and(|s| s.disconnected)
    }

    fn validate_auth<'a>(
        map: &'a mut HashMap<String, MockSession>,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<&'a mut MockSession> {
        let sess = map.get_mut(session_token).ok_or_else(|| {
            CoreError::new(
                ErrorCode::WebSessionNotFound,
                format!("web session '{session_token}' not found"),
            )
        })?;
        if sess.expired || sess.meta.state == WebSessionState::Expired {
            return Err(CoreError::new(
                ErrorCode::TimeoutWebSessionExpired,
                "web session has expired",
            ));
        }
        let Some(expected) = sess.guest_auth_token.as_deref() else {
            return Err(CoreError::new(
                ErrorCode::WebSessionTokenInvalid,
                "no guest authenticated for this session",
            ));
        };
        if !constant_time_eq(expected.as_bytes(), guest_auth_token.as_bytes()) {
            return Err(CoreError::new(
                ErrorCode::WebSessionTokenInvalid,
                "invalid guest auth token",
            ));
        }
        Ok(sess)
    }
}

#[async_trait]
impl WebLocalHandler for MockWebHandler {
    async fn get_session_meta(&self, session_token: &str) -> CoreResult<WebGuestSessionMeta> {
        let map = self.sessions.lock().unwrap();
        let sess = map.get(session_token).ok_or_else(|| {
            CoreError::new(
                ErrorCode::WebSessionNotFound,
                format!("web session '{session_token}' not found"),
            )
        })?;
        if sess.expired || sess.meta.state == WebSessionState::Expired {
            return Err(CoreError::new(
                ErrorCode::TimeoutWebSessionExpired,
                "web session has expired",
            ));
        }
        Ok(sess.meta.clone())
    }

    async fn guest_join(
        &self,
        session_token: &str,
        req: WebGuestJoinRequest,
    ) -> CoreResult<WebGuestJoinResponse> {
        let mut map = self.sessions.lock().unwrap();
        let sess = map.get_mut(session_token).ok_or_else(|| {
            CoreError::new(
                ErrorCode::WebSessionNotFound,
                format!("web session '{session_token}' not found"),
            )
        })?;
        if sess.expired || sess.meta.state == WebSessionState::Expired {
            return Err(CoreError::new(
                ErrorCode::TimeoutWebSessionExpired,
                "web session has expired",
            ));
        }
        if !verify_web_guest_proof(session_token, &sess.secret, &req.guest_nonce, &req.proof) {
            return Err(CoreError::new(
                ErrorCode::WebSessionTokenInvalid,
                "invalid web guest cryptographic proof",
            ));
        }
        if sess.guest_id.is_some() {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                "web session already has a bound guest",
            ));
        }

        let guest_id = format!("guest-{}", req.guest_label.replace(' ', "-"));
        let auth_token = format!("auth-{session_token}-{}", req.guest_nonce);
        sess.guest_id = Some(guest_id.clone());
        sess.guest_auth_token = Some(auth_token.clone());

        Ok(WebGuestJoinResponse {
            guest_id,
            guest_auth_token: auth_token,
            state: sess.meta.state,
            mode: sess.meta.mode,
        })
    }

    async fn guest_offer(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        req: WebGuestOfferRequest,
    ) -> CoreResult<WebGuestTransferSummary> {
        let mut map = self.sessions.lock().unwrap();
        let sess = Self::validate_auth(&mut map, session_token, guest_auth_token)?;
        if sess.meta.state != WebSessionState::Paired {
            return Err(CoreError::new(
                ErrorCode::WebSessionNotApproved,
                "guest connection has not been approved by host yet",
            ));
        }
        if !matches!(
            sess.meta.mode,
            WebSessionMode::ReceiveFromWeb | WebSessionMode::Bidirectional
        ) {
            return Err(CoreError::new(
                ErrorCode::TransferRejectedByPolicy,
                "web session mode does not allow guest uploads",
            ));
        }
        if req.items.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "offer must include at least one item",
            ));
        }

        let transfer_id = {
            let mut seq = self.next_transfer_seq.lock().unwrap();
            let id = format!("tr-web-{}", *seq);
            *seq += 1;
            id
        };

        let mut total_bytes = 0u64;
        let mut items = Vec::with_capacity(req.items.len());
        let mut all_inline = true;
        for item in req.items {
            total_bytes = total_bytes.saturating_add(item.size_bytes);
            let is_inline = matches!(item.kind, ItemKind::Text | ItemKind::Link);
            if !is_inline {
                all_inline = false;
            }
            items.push(WebGuestTransferItemView {
                item_id: item.item_id,
                kind: item.kind,
                name: item.name,
                relative_path: item.relative_path,
                size_bytes: item.size_bytes,
                bytes_transferred: if is_inline { item.size_bytes } else { 0 },
                mime_type: item.mime_type,
                inline_text: item.inline_text,
                completed: is_inline,
            });
        }

        let summary = WebGuestTransferSummary {
            transfer_id,
            direction: TransferDirection::Incoming,
            state: if all_inline {
                TransferState::Completed
            } else {
                TransferState::Transferring
            },
            total_bytes,
            bytes_transferred: if all_inline { total_bytes } else { 0 },
            items,
            error_code: None,
        };
        sess.transfers.push(summary.clone());
        Ok(summary)
    }

    async fn guest_upload_item(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
        item_id: &str,
        body: WebUploadBody,
    ) -> CoreResult<WebGuestTransferSummary> {
        // Validate auth and approval BEFORE reading any upload body bytes.
        {
            let mut map = self.sessions.lock().unwrap();
            let sess = Self::validate_auth(&mut map, session_token, guest_auth_token)?;
            if sess.meta.state != WebSessionState::Paired {
                return Err(CoreError::new(
                    ErrorCode::WebSessionNotApproved,
                    "guest connection has not been approved by host yet",
                ));
            }
            let tr = sess
                .transfers
                .iter()
                .find(|t| t.transfer_id == transfer_id)
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::TransferNotFound,
                        format!("transfer '{transfer_id}' not found"),
                    )
                })?;
            if !tr.items.iter().any(|i| i.item_id == item_id) {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("item '{item_id}' not found in transfer '{transfer_id}'"),
                ));
            }
        }

        // Stream chunks directly into an in-memory cursor using copy_to_writer
        // to exercise incremental SHA-256 + chunked streaming.
        let mut sink = std::io::Cursor::new(Vec::<u8>::new());
        let (digest, written) = body.copy_to_writer(&mut sink).await?;
        let uploaded = sink.into_inner();
        assert_eq!(written as usize, uploaded.len());
        assert_eq!(digest, sha256_hex(&uploaded));

        let mut map = self.sessions.lock().unwrap();
        let sess = Self::validate_auth(&mut map, session_token, guest_auth_token)?;
        sess.uploaded_bytes
            .insert((transfer_id.to_owned(), item_id.to_owned()), uploaded);

        let tr = sess
            .transfers
            .iter_mut()
            .find(|t| t.transfer_id == transfer_id)
            .ok_or_else(|| CoreError::new(ErrorCode::TransferNotFound, "transfer not found"))?;
        if let Some(item) = tr.items.iter_mut().find(|i| i.item_id == item_id) {
            item.bytes_transferred = written;
            item.completed = true;
        }
        tr.bytes_transferred = tr.items.iter().map(|i| i.bytes_transferred).sum();
        if tr.items.iter().all(|i| i.completed) {
            tr.state = TransferState::Completed;
        }
        Ok(tr.clone())
    }

    async fn list_transfers(
        &self,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<Vec<WebGuestTransferSummary>> {
        let mut map = self.sessions.lock().unwrap();
        let sess = Self::validate_auth(&mut map, session_token, guest_auth_token)?;
        Ok(sess.transfers.clone())
    }

    async fn download_item(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
        item_id: &str,
    ) -> CoreResult<WebGuestDownloadPayload> {
        let mut map = self.sessions.lock().unwrap();
        let sess = Self::validate_auth(&mut map, session_token, guest_auth_token)?;
        if sess.meta.state != WebSessionState::Paired {
            return Err(CoreError::new(
                ErrorCode::WebSessionNotApproved,
                "guest connection has not been approved by host yet",
            ));
        }
        sess.download_sources
            .get(&(transfer_id.to_owned(), item_id.to_owned()))
            .cloned()
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::StorageItemNotFound,
                    format!("download item '{transfer_id}/{item_id}' not found"),
                )
            })
    }

    async fn guest_cancel(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
    ) -> CoreResult<()> {
        let mut map = self.sessions.lock().unwrap();
        let sess = Self::validate_auth(&mut map, session_token, guest_auth_token)?;
        let tr = sess
            .transfers
            .iter_mut()
            .find(|t| t.transfer_id == transfer_id)
            .ok_or_else(|| CoreError::new(ErrorCode::TransferNotFound, "transfer not found"))?;
        tr.state = TransferState::Cancelled;
        tr.error_code = Some(ErrorCode::TransferCancelledLocal);
        Ok(())
    }

    async fn guest_disconnect(
        &self,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<()> {
        let mut map = self.sessions.lock().unwrap();
        let sess = Self::validate_auth(&mut map, session_token, guest_auth_token)?;
        sess.disconnected = true;
        sess.meta.state = WebSessionState::Closed;
        sess.sse_subscribers.clear();
        Ok(())
    }

    async fn subscribe_events(
        &self,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<mpsc::UnboundedReceiver<WebGuestEvent>> {
        let mut map = self.sessions.lock().unwrap();
        let sess = Self::validate_auth(&mut map, session_token, guest_auth_token)?;
        let (tx, rx) = mpsc::unbounded_channel();
        sess.sse_subscribers.push(tx);
        Ok(rx)
    }
}

// -----------------------------------------------------------------------------
// Minimal Raw Tokio HTTP/1.1 Test Client Helpers
// -----------------------------------------------------------------------------

struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("response body should be valid JSON")
    }

    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).expect("response body should be valid UTF-8")
    }
}

async fn send_raw_http(addr: SocketAddr, raw_request: &[u8]) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(raw_request).await.unwrap();
    stream.flush().await.unwrap();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    parse_http_response(&raw)
}

async fn http_request(
    addr: SocketAddr,
    method: &str,
    target: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> HttpResponse {
    let mut req = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n");
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() || method == "POST" {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("Connection: close\r\n\r\n");

    let mut bytes = req.into_bytes();
    bytes.extend_from_slice(body);
    send_raw_http(addr, &bytes).await
}

fn parse_http_response(raw: &[u8]) -> HttpResponse {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response must contain header/body separator");
    let head = std::str::from_utf8(&raw[..sep]).unwrap();
    let body = raw[sep + 4..].to_vec();

    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    HttpResponse {
        status,
        headers,
        body,
    }
}

// -----------------------------------------------------------------------------
// E2E Test Suite
// -----------------------------------------------------------------------------

#[tokio::test]
async fn guest_page_serves_emerald_teal_ui_with_security_headers_and_hash_stripping() {
    let handler = MockWebHandler::new();
    handler.insert_session(
        "tok-ui-1",
        "super-secret-fragment-key",
        WebSessionMode::Bidirectional,
        "Alice's MacBook",
    );

    let server = WebLocalServer::bind("127.0.0.1:0".parse().unwrap(), handler)
        .await
        .unwrap();

    let resp = http_request(server.local_addr(), "GET", "/s/tok-ui-1", &[], &[]).await;
    assert_eq!(resp.status, 200);
    assert_eq!(
        resp.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(resp.header("cache-control"), Some("no-store"));
    assert_eq!(resp.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(resp.header("x-content-type-options"), Some("nosniff"));

    let html = resp.text();
    // Variant D Emerald Teal palette tokens
    assert!(html.contains("#009C89"), "missing primary Emerald Teal");
    assert!(html.contains("#007C6D"), "missing deep Emerald Teal");
    assert!(html.contains("#E2F7F3"), "missing soft Emerald Teal tint");
    // Hash stripping & pure-JS SHA-256 fallback for plain-HTTP LAN origins
    assert!(html.contains("history.replaceState(null, \"\", location.pathname)"));
    assert!(html.contains("crypto.subtle.digest"));
    assert!(html.contains("sha256Fallback"));
    assert!(html.contains("navigator.sendBeacon"));
    // Secret must never appear in server-rendered HTML
    assert!(!html.contains("super-secret-fragment-key"));

    server.shutdown().await;
}

#[tokio::test]
async fn invalid_token_expired_session_bad_proof_and_unapproved_guest_are_rejected() {
    let handler = MockWebHandler::new();
    handler.insert_session(
        "tok-sec",
        "secret-alpha",
        WebSessionMode::ReceiveFromWeb,
        "Host Mac",
    );
    handler.insert_session(
        "tok-exp",
        "secret-exp",
        WebSessionMode::Bidirectional,
        "Host Mac",
    );
    handler.mark_expired("tok-exp");

    let server = WebLocalServer::bind("127.0.0.1:0".parse().unwrap(), handler.clone())
        .await
        .unwrap();
    let addr = server.local_addr();

    // 1. Unknown token on page and API -> 404
    let page_missing = http_request(addr, "GET", "/s/does-not-exist", &[], &[]).await;
    assert_eq!(page_missing.status, 404);
    assert_eq!(page_missing.header("cache-control"), Some("no-store"));

    let meta_missing = http_request(
        addr,
        "GET",
        "/api/web/v1/sessions/does-not-exist/meta",
        &[],
        &[],
    )
    .await;
    assert_eq!(meta_missing.status, 404);
    assert_eq!(meta_missing.json()["error_code"], "WEB_SESSION_NOT_FOUND");

    // 2. Expired session -> 410 Gone
    let meta_expired =
        http_request(addr, "GET", "/api/web/v1/sessions/tok-exp/meta", &[], &[]).await;
    assert_eq!(meta_expired.status, 410);
    assert_eq!(
        meta_expired.json()["error_code"],
        "TIMEOUT_WEB_SESSION_EXPIRED"
    );

    // 3. Valid meta fetch
    let meta_ok = http_request(addr, "GET", "/api/web/v1/sessions/tok-sec/meta", &[], &[]).await;
    assert_eq!(meta_ok.status, 200);
    assert_eq!(meta_ok.json()["host_display_name"], "Host Mac");
    assert_eq!(meta_ok.json()["mode"], "receive_from_web");
    assert_eq!(meta_ok.json()["state"], "active");

    // 4. Bad secret proof -> 401 WEB_SESSION_TOKEN_INVALID
    let bad_join_body = serde_json::to_vec(&WebGuestJoinRequest {
        guest_label: "Safari".into(),
        guest_nonce: "nonce-1".into(),
        proof: compute_web_guest_proof("tok-sec", "wrong-secret", "nonce-1"),
    })
    .unwrap();
    let bad_join = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-sec/join",
        &[("Content-Type", "application/json")],
        &bad_join_body,
    )
    .await;
    assert_eq!(bad_join.status, 401);
    assert_eq!(bad_join.json()["error_code"], "WEB_SESSION_TOKEN_INVALID");

    // 5. Valid proof -> 200 (enters pending approval: state == active)
    let good_join_body = serde_json::to_vec(&WebGuestJoinRequest {
        guest_label: "Chrome Guest".into(),
        guest_nonce: "nonce-2".into(),
        proof: compute_web_guest_proof("tok-sec", "secret-alpha", "nonce-2"),
    })
    .unwrap();
    let good_join = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-sec/join",
        &[("Content-Type", "application/json")],
        &good_join_body,
    )
    .await;
    assert_eq!(good_join.status, 200);
    let join_resp: WebGuestJoinResponse = serde_json::from_slice(&good_join.body).unwrap();
    assert_eq!(join_resp.state, WebSessionState::Active);
    assert!(!join_resp.guest_auth_token.is_empty());

    // Debug redaction invariant
    let debug_join = format!("{join_resp:?}");
    assert!(!debug_join.contains(&join_resp.guest_auth_token));
    assert!(debug_join.contains("[REDACTED]"));

    // 6. Single-guest exclusion: second join attempt -> 409 INVALID_STATE_TRANSITION
    let second_join_body = serde_json::to_vec(&WebGuestJoinRequest {
        guest_label: "Second Browser".into(),
        guest_nonce: "nonce-3".into(),
        proof: compute_web_guest_proof("tok-sec", "secret-alpha", "nonce-3"),
    })
    .unwrap();
    let second_join = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-sec/join",
        &[("Content-Type", "application/json")],
        &second_join_body,
    )
    .await;
    assert_eq!(second_join.status, 409);
    assert_eq!(second_join.json()["error_code"], "INVALID_STATE_TRANSITION");

    // 7. Missing bearer token -> 401
    let offer_body = serde_json::to_vec(&WebGuestOfferRequest {
        items: vec![WebGuestOfferItem {
            item_id: "i-1".into(),
            kind: ItemKind::File,
            name: "hello.txt".into(),
            relative_path: Some("hello.txt".into()),
            size_bytes: 5,
            mime_type: Some("text/plain".into()),
            inline_text: None,
        }],
    })
    .unwrap();
    let no_auth_offer = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-sec/offer",
        &[("Content-Type", "application/json")],
        &offer_body,
    )
    .await;
    assert_eq!(no_auth_offer.status, 401);
    assert_eq!(
        no_auth_offer.json()["error_code"],
        "WEB_SESSION_TOKEN_INVALID"
    );

    // 8. Unapproved guest offer & upload -> 403 WEB_SESSION_NOT_APPROVED
    let bearer = format!("Bearer {}", join_resp.guest_auth_token);
    let unapproved_offer = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-sec/offer",
        &[
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
        ],
        &offer_body,
    )
    .await;
    assert_eq!(unapproved_offer.status, 403);
    assert_eq!(
        unapproved_offer.json()["error_code"],
        "WEB_SESSION_NOT_APPROVED"
    );

    let unapproved_upload = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-sec/upload/tr-1/i-1",
        &[("Authorization", &bearer)],
        b"hello",
    )
    .await;
    assert_eq!(unapproved_upload.status, 403);
    assert_eq!(
        unapproved_upload.json()["error_code"],
        "WEB_SESSION_NOT_APPROVED"
    );

    // 9. Path traversal in percent-encoded segment -> 400
    let traversal = http_request(
        addr,
        "GET",
        "/api/web/v1/sessions/tok-sec%2Fevil/meta",
        &[],
        &[],
    )
    .await;
    assert_eq!(traversal.status, 400);
    assert_eq!(traversal.json()["error_code"], "PATH_TRAVERSAL_REJECTED");

    server.shutdown().await;
}

#[tokio::test]
async fn approved_guest_full_lifecycle_offer_upload_chunked_download_sse_cancel_and_disconnect() {
    let handler = MockWebHandler::new();
    handler.insert_session(
        "tok-full",
        "top-secret-k-2026",
        WebSessionMode::Bidirectional,
        "Studio Desktop",
    );

    // Prepare a real temporary file (> 128 KiB) to verify streaming disk download
    let temp_dir = tempfile::tempdir().unwrap();
    let disk_file_path: PathBuf = temp_dir.path().join("archive-测试.bin");
    let expected_disk_bytes: Vec<u8> = (0..(150 * 1024))
        .map(|i| ((i * 31 + 7) % 251) as u8)
        .collect();
    std::fs::write(&disk_file_path, &expected_disk_bytes).unwrap();

    handler.register_host_download(
        "tok-full",
        "tr-host-file",
        "item-disk",
        WebGuestDownloadPayload {
            file_name: "archive-测试.bin".into(),
            mime_type: "application/octet-stream".into(),
            size_bytes: expected_disk_bytes.len() as u64,
            source: WebDownloadSource::FilePath(disk_file_path),
        },
    );

    let expected_inline_bytes = b"inline-download-payload-0123456789".to_vec();
    handler.register_host_download(
        "tok-full",
        "tr-host-inline",
        "item-inline",
        WebGuestDownloadPayload {
            file_name: "note.txt".into(),
            mime_type: "text/plain; charset=utf-8".into(),
            size_bytes: expected_inline_bytes.len() as u64,
            source: WebDownloadSource::InlineBytes(expected_inline_bytes.clone()),
        },
    );

    let server = WebLocalServer::bind("127.0.0.1:0".parse().unwrap(), handler.clone())
        .await
        .unwrap();
    let addr = server.local_addr();

    // 1. Join with valid proof
    let join_body = serde_json::to_vec(&WebGuestJoinRequest {
        guest_label: "Mobile Safari".into(),
        guest_nonce: "deadbeef01".into(),
        proof: compute_web_guest_proof("tok-full", "top-secret-k-2026", "deadbeef01"),
    })
    .unwrap();
    let join_resp: WebGuestJoinResponse = serde_json::from_slice(
        &http_request(
            addr,
            "POST",
            "/api/web/v1/sessions/tok-full/join",
            &[("Content-Type", "application/json")],
            &join_body,
        )
        .await
        .body,
    )
    .unwrap();
    let bearer = format!("Bearer {}", join_resp.guest_auth_token);

    // 2. Open live SSE stream BEFORE host approval
    let mut sse_stream = TcpStream::connect(addr).await.unwrap();
    let sse_req = format!(
        "GET /api/web/v1/sessions/tok-full/events HTTP/1.1\r\n\
         Host: 127.0.0.1\r\n\
         Authorization: {bearer}\r\n\r\n"
    );
    sse_stream.write_all(sse_req.as_bytes()).await.unwrap();
    sse_stream.flush().await.unwrap();

    let mut sse_reader = BufReader::new(sse_stream);
    let mut status_line = String::new();
    sse_reader.read_line(&mut status_line).await.unwrap();
    assert!(status_line.starts_with("HTTP/1.1 200"));
    let mut saw_sse_content_type = false;
    loop {
        let mut h = String::new();
        sse_reader.read_line(&mut h).await.unwrap();
        if h == "\r\n" || h == "\n" {
            break;
        }
        if h.to_ascii_lowercase().starts_with("content-type:") && h.contains("text/event-stream") {
            saw_sse_content_type = true;
        }
    }
    assert!(saw_sse_content_type, "SSE must return text/event-stream");

    // Read initial `: connected\n\n`
    let mut connected_line = String::new();
    sse_reader.read_line(&mut connected_line).await.unwrap();
    assert_eq!(connected_line.trim(), ": connected");
    let mut blank = String::new();
    sse_reader.read_line(&mut blank).await.unwrap();

    // 3. Host approves guest -> SSE receives `session_updated` event!
    handler.approve_guest("tok-full");

    let mut ev_line = String::new();
    let mut data_line = String::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        sse_reader.read_line(&mut ev_line).await.unwrap();
        sse_reader.read_line(&mut data_line).await.unwrap();
        let mut sep = String::new();
        sse_reader.read_line(&mut sep).await.unwrap();
    })
    .await
    .expect("should receive SSE approval event promptly");
    assert_eq!(ev_line.trim(), "event: session_updated");
    let ev_json: Value =
        serde_json::from_str(data_line.trim().strip_prefix("data:").unwrap().trim()).unwrap();
    assert_eq!(ev_json["state"], "paired");

    // Also push a custom transfer_updated event and confirm SSE delivers it
    handler.push_event(
        "tok-full",
        WebGuestEvent {
            kind: "transfer_updated".into(),
            payload: json!({ "transfer_id": "tr-host-file", "state": "waiting_acceptance" }),
        },
    );
    let mut ev_line2 = String::new();
    let mut data_line2 = String::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        sse_reader.read_line(&mut ev_line2).await.unwrap();
        sse_reader.read_line(&mut data_line2).await.unwrap();
        let mut sep = String::new();
        sse_reader.read_line(&mut sep).await.unwrap();
    })
    .await
    .expect("should receive second SSE event");
    assert_eq!(ev_line2.trim(), "event: transfer_updated");
    let ev_json2: Value =
        serde_json::from_str(data_line2.trim().strip_prefix("data:").unwrap().trim()).unwrap();
    assert_eq!(ev_json2["transfer_id"], "tr-host-file");

    // 4. Submit guest offer with 2 files (one uploaded via Content-Length, one via Transfer-Encoding: chunked)
    let upload_payload_1: Vec<u8> = (0..(96 * 1024)).map(|i| (i % 239) as u8).collect();
    let upload_payload_2: Vec<u8> = (0..(70 * 1024)).map(|i| ((i * 17) % 251) as u8).collect();
    let offer_body = serde_json::to_vec(&WebGuestOfferRequest {
        items: vec![
            WebGuestOfferItem {
                item_id: "up-1".into(),
                kind: ItemKind::File,
                name: "photo.jpg".into(),
                relative_path: Some("photo.jpg".into()),
                size_bytes: upload_payload_1.len() as u64,
                mime_type: Some("image/jpeg".into()),
                inline_text: None,
            },
            WebGuestOfferItem {
                item_id: "up-2".into(),
                kind: ItemKind::File,
                name: "stream.bin".into(),
                relative_path: Some("stream.bin".into()),
                size_bytes: upload_payload_2.len() as u64,
                mime_type: Some("application/octet-stream".into()),
                inline_text: None,
            },
        ],
    })
    .unwrap();

    let offer_resp = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-full/offer",
        &[
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
        ],
        &offer_body,
    )
    .await;
    assert_eq!(offer_resp.status, 200);
    let summary: WebGuestTransferSummary = serde_json::from_slice(&offer_resp.body).unwrap();
    assert_eq!(summary.state, TransferState::Transferring);
    let transfer_id = summary.transfer_id.clone();

    // 5a. Upload item 1 with Content-Length
    let up1_resp = http_request(
        addr,
        "POST",
        &format!("/api/web/v1/sessions/tok-full/upload/{transfer_id}/up-1"),
        &[("Authorization", &bearer), ("Content-Type", "image/jpeg")],
        &upload_payload_1,
    )
    .await;
    assert_eq!(up1_resp.status, 200);
    assert_eq!(
        handler
            .uploaded_payload("tok-full", &transfer_id, "up-1")
            .as_deref(),
        Some(upload_payload_1.as_slice())
    );

    // 5b. Upload item 2 with HTTP/1.1 Transfer-Encoding: chunked across multiple chunks
    let mut chunked_req = format!(
        "POST /api/web/v1/sessions/tok-full/upload/{transfer_id}/up-2 HTTP/1.1\r\n\
         Host: 127.0.0.1\r\n\
         Authorization: {bearer}\r\n\
         Transfer-Encoding: chunked\r\n\
         Connection: close\r\n\r\n"
    )
    .into_bytes();
    for chunk in upload_payload_2.chunks(16 * 1024) {
        chunked_req.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        chunked_req.extend_from_slice(chunk);
        chunked_req.extend_from_slice(b"\r\n");
    }
    chunked_req.extend_from_slice(b"0\r\n\r\n");

    let up2_resp = send_raw_http(addr, &chunked_req).await;
    assert_eq!(up2_resp.status, 200);
    let up2_summary: WebGuestTransferSummary = serde_json::from_slice(&up2_resp.body).unwrap();
    assert_eq!(up2_summary.state, TransferState::Completed);
    assert_eq!(
        up2_summary.bytes_transferred,
        (upload_payload_1.len() + upload_payload_2.len()) as u64
    );
    assert_eq!(
        handler
            .uploaded_payload("tok-full", &transfer_id, "up-2")
            .as_deref(),
        Some(upload_payload_2.as_slice())
    );

    // 6. List transfers -> includes uploaded + both host downloads
    let list_resp = http_request(
        addr,
        "GET",
        "/api/web/v1/sessions/tok-full/transfers",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(list_resp.status, 200);
    let list: Vec<WebGuestTransferSummary> = serde_json::from_slice(&list_resp.body).unwrap();
    assert_eq!(list.len(), 3);

    // 7a. Download FilePath item -> byte-for-byte identical + RFC 5987 Content-Disposition
    let dl_file = http_request(
        addr,
        "GET",
        "/api/web/v1/sessions/tok-full/download/tr-host-file/item-disk",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(dl_file.status, 200);
    assert_eq!(
        dl_file.header("content-type"),
        Some("application/octet-stream")
    );
    assert!(dl_file
        .header("content-disposition")
        .unwrap()
        .contains("filename*=UTF-8''archive-"));
    assert_eq!(dl_file.body, expected_disk_bytes);

    // 7b. Download InlineBytes item -> byte-for-byte identical
    let dl_inline = http_request(
        addr,
        "GET",
        "/api/web/v1/sessions/tok-full/download/tr-host-inline/item-inline",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(dl_inline.status, 200);
    assert_eq!(dl_inline.body, expected_inline_bytes);

    // 8. Cancel a transfer
    let cancel_resp = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-full/cancel/tr-host-file",
        &[("Authorization", &bearer)],
        &[],
    )
    .await;
    assert_eq!(cancel_resp.status, 200);
    assert_eq!(cancel_resp.json()["ok"], true);

    // 9. Disconnect via `?auth=` query parameter (simulating navigator.sendBeacon on pagehide)
    let disconnect_target = format!(
        "/api/web/v1/sessions/tok-full/disconnect?auth={}",
        join_resp.guest_auth_token
    );
    let disconnect_resp = http_request(addr, "POST", &disconnect_target, &[], &[]).await;
    assert_eq!(disconnect_resp.status, 200);
    assert_eq!(disconnect_resp.json()["ok"], true);
    assert!(handler.was_disconnected("tok-full"));

    drop(sse_reader);
    server.shutdown().await;
}

#[test]
fn guest_proof_and_http_error_status_mapping_are_exact() {
    let proof = compute_web_guest_proof("tok-1", "sec-xyz", "nonce-abc");
    assert_eq!(proof.len(), 64);
    assert_eq!(
        proof,
        sha256_hex(b"omnidrop-web-v1:tok-1:nonce-abc:sec-xyz")
    );
    assert!(verify_web_guest_proof(
        "tok-1",
        "sec-xyz",
        "nonce-abc",
        &proof
    ));
    assert!(verify_web_guest_proof(
        "tok-1",
        "sec-xyz",
        "nonce-abc",
        &proof.to_ascii_uppercase()
    ));
    assert!(!verify_web_guest_proof(
        "tok-1",
        "wrong",
        "nonce-abc",
        &proof
    ));
    assert!(!verify_web_guest_proof("", "sec-xyz", "nonce-abc", &proof));
    assert!(!verify_web_guest_proof(
        "tok-1",
        "sec-xyz",
        "nonce-abc",
        "not-hex"
    ));

    assert_eq!(
        map_core_error_to_http_status(ErrorCode::WebSessionTokenInvalid),
        401
    );
    assert_eq!(
        map_core_error_to_http_status(ErrorCode::WebSessionNotApproved),
        403
    );
    assert_eq!(
        map_core_error_to_http_status(ErrorCode::WebSessionNotFound),
        404
    );
    assert_eq!(
        map_core_error_to_http_status(ErrorCode::InvalidStateTransition),
        409
    );
    assert_eq!(
        map_core_error_to_http_status(ErrorCode::TimeoutWebSessionExpired),
        410
    );
    assert_eq!(
        map_core_error_to_http_status(ErrorCode::InvalidArgument),
        400
    );
    assert_eq!(
        map_core_error_to_http_status(ErrorCode::PathTraversalRejected),
        400
    );
    assert_eq!(
        map_core_error_to_http_status(ErrorCode::PathSymlinkRejected),
        400
    );
    assert_eq!(
        map_core_error_to_http_status(ErrorCode::PathInvalidName),
        400
    );
}

#[tokio::test]
async fn mode_enforcement_request_smuggling_guard_and_upload_body_limit() {
    let handler = MockWebHandler::new();
    handler.insert_session(
        "tok-send-only",
        "sec-send",
        WebSessionMode::SendToWeb,
        "Host Mac",
    );

    let server = WebLocalServer::bind("127.0.0.1:0".parse().unwrap(), handler.clone())
        .await
        .unwrap();
    let addr = server.local_addr();

    // Join and approve on send_to_web session
    let join_body = serde_json::to_vec(&WebGuestJoinRequest {
        guest_label: "Guest".into(),
        guest_nonce: "n1".into(),
        proof: compute_web_guest_proof("tok-send-only", "sec-send", "n1"),
    })
    .unwrap();
    let join_resp: WebGuestJoinResponse = serde_json::from_slice(
        &http_request(
            addr,
            "POST",
            "/api/web/v1/sessions/tok-send-only/join",
            &[("Content-Type", "application/json")],
            &join_body,
        )
        .await
        .body,
    )
    .unwrap();
    handler.approve_guest("tok-send-only");

    // Guest offer on send_to_web session -> 403 TRANSFER_REJECTED_BY_POLICY
    let bearer = format!("Bearer {}", join_resp.guest_auth_token);
    let offer_body = serde_json::to_vec(&WebGuestOfferRequest {
        items: vec![WebGuestOfferItem {
            item_id: "i-1".into(),
            kind: ItemKind::Text,
            name: "Snippet".into(),
            relative_path: None,
            size_bytes: 5,
            mime_type: Some("text/plain".into()),
            inline_text: Some("hello".into()),
        }],
    })
    .unwrap();
    let offer_resp = http_request(
        addr,
        "POST",
        "/api/web/v1/sessions/tok-send-only/offer",
        &[
            ("Authorization", &bearer),
            ("Content-Type", "application/json"),
        ],
        &offer_body,
    )
    .await;
    assert_eq!(offer_resp.status, 403);
    assert_eq!(
        offer_resp.json()["error_code"],
        "TRANSFER_REJECTED_BY_POLICY"
    );

    // Conflicting Transfer-Encoding + Content-Length -> 400 Bad Request
    let smuggled = b"POST /api/web/v1/sessions/tok-send-only/join HTTP/1.1\r\n\
                     Host: 127.0.0.1\r\n\
                     Transfer-Encoding: chunked\r\n\
                     Content-Length: 4\r\n\
                     Connection: close\r\n\r\n0\r\n\r\n";
    let smuggled_resp = send_raw_http(addr, smuggled).await;
    assert_eq!(smuggled_resp.status, 400);
    assert_eq!(smuggled_resp.json()["error_code"], "INVALID_ARGUMENT");

    // WebUploadBody::into_bytes enforces max_bytes
    let body = WebUploadBody::from_bytes(vec![42u8; 64]);
    assert_eq!(body.content_length(), Some(64));
    let err = body.into_bytes(32).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::ManifestLimitExceeded);

    server.shutdown().await;
}
