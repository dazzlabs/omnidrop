//! Clientless `WebSession` (`web_local`) runtime orchestration for [`EngineCore`]
//! (`specs/clients/web.md`, `specs/transport.md` §5.2, `specs/protocol.md` §2.6 & §6.4).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use omnidrop_core::{
    can_auto_accept_incoming, sanitize_relative_path, ChannelKind, ConflictPolicy,
    ConflictResolution, CoreError, CoreResult, Device, DeviceEndpoint, DeviceKind, ErrorCode,
    ItemKind, ProtocolKind, RuntimeOwnerKind, TimestampMs, Transfer, TransferDirection,
    TransferItem, TransferState, TrustLevel, WebSession, WebSessionMode, WebSessionState,
};
use omnidrop_protocol::{sha256_hex, EventKind};
use omnidrop_storage::{
    generate_random_token_hex, StagingPaths, StateStore, WebSessionAuditRecord,
};
use omnidrop_transport::{
    constant_time_eq, resolve_web_session_channel, verify_web_guest_proof, WebDownloadSource,
    WebGuestDownloadPayload, WebGuestEvent, WebGuestJoinRequest, WebGuestJoinResponse,
    WebGuestOfferRequest, WebGuestSessionMeta, WebGuestTransferItemView, WebGuestTransferSummary,
    WebGuestZipDownloadPayload, WebGuestZipEntry, WebLocalHandler, WebLocalServer, WebUploadBody,
};
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::{json, Value};
use tokio::fs::File as TokioFile;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::current_timestamp_ms;
use crate::hosted::{
    cleanup_transfer_staging_dirs, transfer_state_changed_payload, EngineCore, TransferOwnership,
};
use crate::lan_flow::{
    compute_lan_hint, expand_and_validate_outgoing_items, finalize_transfer_cancelled,
    finalize_transfer_completed, finalize_transfer_expired, finalize_transfer_failure,
    transition_and_persist, IncomingOfferDecision, PendingIncomingOffer,
};

const DEFAULT_WEB_SESSION_TTL_SECONDS: u32 = 300;
const MAX_WEB_MANIFEST_ITEMS: usize = 10_000;
const MAX_INLINE_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Pending or paired browser guest authenticated against a live `WebSession`.
pub(crate) struct LiveWebGuest {
    pub(crate) guest_id: String,
    pub(crate) guest_label: String,
    pub(crate) guest_auth_token: String,
    pub(crate) approved: bool,
}

impl fmt::Debug for LiveWebGuest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveWebGuest")
            .field("guest_id", &self.guest_id)
            .field("guest_label", &self.guest_label)
            .field("guest_auth_token", &"[REDACTED]")
            .field("approved", &self.approved)
            .finish()
    }
}

/// Live in-memory `WebSession` state held exclusively by the runtime owner.
pub(crate) struct LiveWebSession {
    pub(crate) session: WebSession,
    pub(crate) session_secret: String,
    pub(crate) owner_session_id: String,
    pub(crate) detach_on_disconnect: bool,
    pub(crate) pending_peer: Option<LiveWebGuest>,
    pub(crate) transfer_ids: Vec<String>,
    pub(crate) sse_subscribers: Vec<mpsc::UnboundedSender<WebGuestEvent>>,
    pub(crate) ttl_task: Option<JoinHandle<()>>,
}

impl fmt::Debug for LiveWebSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveWebSession")
            .field("session_id", &self.session.session_id)
            .field("mode", &self.session.mode)
            .field("state", &self.session.state)
            .field("channel", &self.session.channel)
            .field("session_secret", &"[REDACTED]")
            .field("owner_session_id", &self.owner_session_id)
            .field("detach_on_disconnect", &self.detach_on_disconnect)
            .field("has_pending_peer", &self.pending_peer.is_some())
            .field("transfer_count", &self.transfer_ids.len())
            .finish()
    }
}

/// Decision broadcast to waiting `guest_upload_item` HTTP requests for an incoming
/// `web_local` transfer offer.
#[derive(Debug, Clone)]
pub(crate) enum WebIncomingUploadDecision {
    Pending,
    Accepted {
        receive_directory: String,
        conflict_policy: ConflictPolicy,
    },
    Rejected(ErrorCode),
    Cancelled(ErrorCode),
    Expired,
}

/// Runtime tracking state for an incoming `web_local` guest upload transfer.
#[derive(Debug)]
pub(crate) struct WebIncomingUploadState {
    pub(crate) session_id: String,
    pub(crate) decision_tx: watch::Sender<WebIncomingUploadDecision>,
    pub(crate) decision_rx: watch::Receiver<WebIncomingUploadDecision>,
    pub(crate) completed_items: HashSet<String>,
    pub(crate) in_progress_items: HashSet<String>,
    pub(crate) base_transferred: u64,
}

// -----------------------------------------------------------------------------
// WebLocalServer Bind & Shutdown Helpers
// -----------------------------------------------------------------------------

pub(crate) fn resolve_web_bind_addr() -> CoreResult<SocketAddr> {
    match std::env::var("OMNIDROP_WEB_BIND") {
        Ok(raw) if !raw.trim().is_empty() => raw.trim().parse::<SocketAddr>().map_err(|err| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid OMNIDROP_WEB_BIND '{}': {err}", raw.trim()),
            )
        }),
        _ => Ok(SocketAddr::from(([0, 0, 0, 0], 0))),
    }
}

/// Ensures the `web_local` HTTP server is bound and returns its active [`SocketAddr`].
pub(crate) async fn ensure_web_server_started(core: &Arc<EngineCore>) -> CoreResult<SocketAddr> {
    let mut guard = core.web_server.lock().await;
    if let Some(ref srv) = *guard {
        return Ok(srv.local_addr());
    }

    let bind_addr = resolve_web_bind_addr()?;
    let handler: Arc<dyn WebLocalHandler> = Arc::new(EngineWebLocalHandler(Arc::clone(core)));
    let server = WebLocalServer::bind(bind_addr, handler).await?;
    let local_addr = server.local_addr();
    if let Ok(mut addr_guard) = core.web_listen_addr.write() {
        *addr_guard = Some(local_addr);
    }
    *guard = Some(server);
    Ok(local_addr)
}

/// Closes all non-terminal web sessions and cleanly shuts down [`WebLocalServer`].
pub(crate) async fn shutdown_web_runtime(core: &Arc<EngineCore>) {
    let active_ids: Vec<String> = {
        let state = core.state.lock().await;
        state
            .web_sessions
            .values()
            .filter(|s| !s.session.state.is_terminal())
            .map(|s| s.session.session_id.clone())
            .collect()
    };

    for session_id in active_ids {
        let _ = close_or_expire_web_session(
            core,
            &session_id,
            WebSessionState::Closed,
            ErrorCode::TransferCancelledLocal,
            "closed during runtime shutdown drain",
        )
        .await;
    }

    let server = {
        let mut guard = core.web_server.lock().await;
        guard.take()
    };
    if let Some(srv) = server {
        srv.shutdown().await;
    }
    if let Ok(mut addr_guard) = core.web_listen_addr.write() {
        *addr_guard = None;
    }
}

/// Closes all foreground (`detach_on_disconnect == false`) web sessions owned by
/// `client_session_id` during `detach_session`.
pub(crate) async fn detach_web_sessions_for_client(core: &EngineCore, client_session_id: &str) {
    let session_ids: Vec<String> = {
        let state = core.state.lock().await;
        state
            .web_sessions
            .values()
            .filter(|s| {
                !s.session.state.is_terminal()
                    && s.owner_session_id == client_session_id
                    && !s.detach_on_disconnect
            })
            .map(|s| s.session.session_id.clone())
            .collect()
    };

    for session_id in session_ids {
        let _ = close_or_expire_web_session(
            core,
            &session_id,
            WebSessionState::Closed,
            ErrorCode::TransferCancelledLocal,
            "closed because owning client detached",
        )
        .await;
    }
}

/// Returns the set of `preset_transfer_id`s bound to active detached (`detach_on_disconnect == true`)
/// `WebSession`s so `detach_session` preserves those drafts (`specs/protocol.md` §2.6 & §2.8).
pub(crate) fn detached_preset_transfer_ids(
    web_sessions: &HashMap<String, LiveWebSession>,
) -> HashSet<String> {
    web_sessions
        .values()
        .filter(|s| !s.session.state.is_terminal() && s.detach_on_disconnect)
        .filter_map(|s| s.session.preset_transfer_id.clone())
        .collect()
}

// -----------------------------------------------------------------------------
// Control API Handlers: web_session.*
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_web_session(
    core: &Arc<EngineCore>,
    client_session_id: &str,
    mode: WebSessionMode,
    preset_transfer_id: Option<String>,
    inline_items: Option<Vec<TransferItem>>,
    preferred_channel: Option<ChannelKind>,
    max_transfers: Option<u32>,
    ttl_seconds: Option<u32>,
    detach_on_disconnect: bool,
) -> CoreResult<WebSession> {
    if detach_on_disconnect && core.owner_kind == RuntimeOwnerKind::CliEphemeral {
        return Err(CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "detach_on_disconnect=true requires a persistent desktop or daemon runtime owner",
        ));
    }

    let ttl_secs = ttl_seconds.unwrap_or(DEFAULT_WEB_SESSION_TTL_SECONDS);
    if ttl_secs == 0 {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "ttl_seconds must be greater than zero",
        ));
    }
    if max_transfers == Some(0) {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "max_transfers must be greater than zero when provided",
        ));
    }

    let preset_transfer_id = preset_transfer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if preset_transfer_id.is_some() && inline_items.is_some() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "web_session.create accepts either preset_transfer_id or items, not both",
        ));
    }

    if (preset_transfer_id.is_some() || inline_items.is_some())
        && mode == WebSessionMode::ReceiveFromWeb
    {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "preset_transfer_id and items are only allowed for send_to_web or bidirectional web sessions",
        ));
    }

    // 1. Check settings & channel policy.
    {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }

        let resolved = resolve_web_session_channel(
            preferred_channel,
            state.settings.allow_web_sessions,
            state.settings.allow_encrypted_relay,
        )?;
        if preferred_channel == Some(ChannelKind::WebRelay) && resolved == ChannelKind::WebRelay {
            return Err(CoreError::new(
                ErrorCode::ChannelUnavailable,
                "web_relay channel is not available in local-only runtime mode",
            ));
        }
    }

    // 2. Validate optional preset_transfer_id or inline items before binding/persisting.
    let session_id = Uuid::new_v4().to_string();
    let now = current_timestamp_ms();
    let expires_at = now.saturating_add(u64::from(ttl_secs).saturating_mul(1000));

    let effective_preset_id: Option<String> = if let Some(ref tid) = preset_transfer_id {
        let mut transfer = core.store.get_transfer(tid).await?.ok_or_else(|| {
            CoreError::new(
                ErrorCode::TransferNotFound,
                format!("preset transfer '{tid}' not found"),
            )
        })?;
        if transfer.state != TransferState::Draft {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "preset_transfer_id '{tid}' must be in draft state (current: {})",
                    transfer.state
                ),
            ));
        }
        if transfer.web_session_id.is_some() {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!("preset_transfer_id '{tid}' is already bound to another web session"),
            ));
        }
        if let Some(target_proto) = transfer.target_protocol {
            if target_proto != ProtocolKind::Omnidrop {
                return Err(CoreError::new(
                    ErrorCode::AdapterCapabilityUnsupported,
                    format!(
                        "web session preset transfer requires protocol omnidrop (got '{target_proto}')"
                    ),
                ));
            }
        }
        let items = core.store.list_transfer_items(tid).await?;
        if items.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "preset_transfer_id must contain at least one item",
            ));
        }
        let _ = expand_and_validate_outgoing_items(tid, &items)?;
        transfer.web_session_id = Some(session_id.clone());
        core.store.save_transfer(&transfer).await?;
        Some(tid.clone())
    } else if let Some(raw_items) = inline_items {
        if raw_items.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "web_session.create items must not be empty",
            ));
        }
        let new_tid = Uuid::new_v4().to_string();
        let expanded = expand_and_validate_outgoing_items(&new_tid, &raw_items)?;
        let total_bytes: u64 = expanded.iter().map(|i| i.size_bytes).sum();
        let draft = Transfer {
            transfer_id: new_tid.clone(),
            direction: TransferDirection::Outgoing,
            state: TransferState::Draft,
            protocol: None,
            target_protocol: Some(ProtocolKind::Omnidrop),
            peer_device_id: None,
            peer_display_name: None,
            channel: None,
            verification_code: None,
            web_session_id: Some(session_id.clone()),
            conflict_policy_applied: None,
            receive_directory_applied: None,
            item_count: expanded.len() as u32,
            total_bytes,
            transferred_bytes: 0,
            error_code: None,
            error_message: None,
            expires_at: None,
            created_at: now,
            started_at: None,
            finished_at: None,
        };
        core.store.save_transfer_with_items(&draft, &expanded)?;
        {
            let mut state = core.state.lock().await;
            state.transfer_owners.insert(
                new_tid.clone(),
                TransferOwnership {
                    owner_session_id: client_session_id.to_string(),
                    detach_on_disconnect,
                },
            );
            state.events.broadcast(
                now,
                EventKind::TransferStateChanged,
                transfer_state_changed_payload(&draft, None),
            );
        }
        Some(new_tid)
    } else {
        None
    };

    // 3. Ensure `WebLocalServer` is bound and construct URL + cryptographic secrets.
    let listen_addr = ensure_web_server_started(core).await?;
    let host_port = compute_lan_hint(listen_addr);
    let session_token = generate_random_token_hex();
    let session_secret = generate_random_token_hex();
    let pairing_code = generate_six_digit_pairing_code();
    let access_url = format!("http://{host_port}/s/{session_token}#k={session_secret}");
    let qr_payload = access_url.clone();
    let session_secret_ref = format!("mem:web_session/{session_id}");

    let session = WebSession {
        session_id: session_id.clone(),
        mode,
        state: WebSessionState::Active,
        channel: ChannelKind::WebLocal,
        access_url,
        qr_payload,
        pairing_code,
        session_secret_ref,
        paired_guest_id: None,
        paired_guest_label: None,
        preset_transfer_id: effective_preset_id,
        max_transfers,
        created_at: now,
        expires_at,
        closed_at: None,
    };

    // 4. Persist non-secret WebSessionAuditRecord in `db.sqlite3`.
    let audit = WebSessionAuditRecord::from_session(&session);
    core.store.save_web_session_audit(&audit).await?;

    // 5. Spawn TTL expiry timer task.
    let ttl_dur = Duration::from_secs(u64::from(ttl_secs));
    let core_for_ttl = Arc::clone(core);
    let sid_for_ttl = session_id.clone();
    let ttl_task = tokio::spawn(async move {
        tokio::time::sleep(ttl_dur).await;
        let _ = close_or_expire_web_session(
            &core_for_ttl,
            &sid_for_ttl,
            WebSessionState::Expired,
            ErrorCode::TimeoutWebSessionExpired,
            "web session reached TTL expiry",
        )
        .await;
    });

    // 6. Register live session and broadcast `web_session.updated`.
    let mut state = core.state.lock().await;
    if state.shutting_down {
        ttl_task.abort();
        return Err(CoreError::new(
            ErrorCode::RuntimeOwnerShuttingDown,
            "runtime owner is shutting down",
        ));
    }
    state
        .web_session_tokens
        .insert(session_token, session_id.clone());
    state.web_sessions.insert(
        session_id,
        LiveWebSession {
            session: session.clone(),
            session_secret,
            owner_session_id: client_session_id.to_string(),
            detach_on_disconnect,
            pending_peer: None,
            transfer_ids: Vec::new(),
            sse_subscribers: Vec::new(),
            ttl_task: Some(ttl_task),
        },
    );
    state.events.broadcast(
        now,
        EventKind::WebSessionUpdated,
        json!({ "web_session": session }),
    );

    Ok(session)
}

pub(crate) async fn approve_web_session_peer(
    core: &EngineCore,
    session_id: &str,
    pending_peer_id: &str,
) -> CoreResult<WebSession> {
    let now = current_timestamp_ms();
    let (updated_session, preset_tid, guest_id, guest_label, sse_subs) = {
        let mut state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }

        let live = state.web_sessions.get_mut(session_id).ok_or_else(|| {
            CoreError::new(
                ErrorCode::WebSessionNotFound,
                format!("web session '{session_id}' not found"),
            )
        })?;

        if live.session.state != WebSessionState::Active {
            return Err(CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!(
                    "web session '{session_id}' is in state {} and cannot approve a peer",
                    live.session.state
                ),
            ));
        }

        let pending = live.pending_peer.as_mut().ok_or_else(|| {
            CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!("web session '{session_id}' has no pending guest peer"),
            )
        })?;

        if pending.guest_id != pending_peer_id {
            return Err(CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!("pending_peer_id '{pending_peer_id}' does not match current waiting guest"),
            ));
        }

        let guest_id = pending.guest_id.clone();
        let guest_label = pending.guest_label.clone();

        // Approve transition (`active -> paired`), NEVER creating a `TrustRecord`!
        WebSessionState::approve_peer(
            &mut live.session,
            guest_id.clone(),
            Some(guest_label.clone()),
        )?;
        pending.approved = true;

        let preset_tid = live.session.preset_transfer_id.clone();
        let sse_subs = live.sse_subscribers.clone();
        (
            live.session.clone(),
            preset_tid,
            guest_id,
            guest_label,
            sse_subs,
        )
    };

    // Persist audit update in `db.sqlite3`.
    let audit = WebSessionAuditRecord::from_session(&updated_session);
    core.store.save_web_session_audit(&audit).await?;

    // Auto-transition bound `preset_transfer_id` draft -> offering & downloadable on `web_local`!
    if let Some(tid) = preset_tid {
        if let Ok(Some(mut transfer)) = core.store.get_transfer(&tid).await {
            if transfer.state == TransferState::Draft {
                let raw_items = core.store.list_transfer_items(&tid).await?;
                if let Ok(expanded) = expand_and_validate_outgoing_items(&tid, &raw_items) {
                    let total_bytes: u64 = expanded.iter().map(|i| i.size_bytes).sum();
                    let prev_state = transfer.state;
                    transfer.protocol = Some(ProtocolKind::Omnidrop);
                    transfer.channel = Some(updated_session.channel);
                    transfer.peer_device_id = Some(guest_id);
                    transfer.peer_display_name = Some(guest_label);
                    transfer.web_session_id = Some(session_id.to_string());
                    transfer.item_count = expanded.len() as u32;
                    transfer.total_bytes = total_bytes;
                    transfer.transferred_bytes = 0;

                    if TransferState::transition_at(
                        &mut transfer,
                        TransferState::Offering,
                        None,
                        now,
                    )
                    .is_ok()
                    {
                        core.store.save_transfer_with_items(&transfer, &expanded)?;
                        let mut state = core.state.lock().await;
                        if let Some(live) = state.web_sessions.get_mut(session_id) {
                            if !live.transfer_ids.contains(&tid) {
                                live.transfer_ids.push(tid.clone());
                            }
                        }
                        state.events.broadcast(
                            now,
                            EventKind::TransferStateChanged,
                            transfer_state_changed_payload(&transfer, Some(prev_state)),
                        );
                    }
                }
            }
        }
    }

    // Emit host event and push SSE `session_updated` to browser!
    {
        let mut state = core.state.lock().await;
        state.events.broadcast(
            now,
            EventKind::WebSessionUpdated,
            json!({ "web_session": updated_session }),
        );
    }

    let sse_ev = WebGuestEvent {
        kind: "session_updated".to_string(),
        payload: json!({
            "session_id": updated_session.session_id,
            "state": updated_session.state,
            "mode": updated_session.mode,
        }),
    };
    for tx in sse_subs {
        let _ = tx.send(sse_ev.clone());
    }

    Ok(updated_session)
}

pub(crate) async fn reject_web_session_peer(
    core: &EngineCore,
    session_id: &str,
    pending_peer_id: &str,
) -> CoreResult<WebSession> {
    let now = current_timestamp_ms();
    let (session, sse_subs) = {
        let mut state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }

        let live = state.web_sessions.get_mut(session_id).ok_or_else(|| {
            CoreError::new(
                ErrorCode::WebSessionNotFound,
                format!("web session '{session_id}' not found"),
            )
        })?;

        if live.session.state != WebSessionState::Active {
            return Err(CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!(
                    "web session '{session_id}' is in state {} and cannot reject a pending peer",
                    live.session.state
                ),
            ));
        }

        let matches_pending = live
            .pending_peer
            .as_ref()
            .is_some_and(|p| p.guest_id == pending_peer_id);
        if !matches_pending {
            return Err(CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!("pending_peer_id '{pending_peer_id}' does not match current waiting guest"),
            ));
        }

        live.pending_peer = None;
        let sse_subs = std::mem::take(&mut live.sse_subscribers);
        let session = live.session.clone();
        state.events.broadcast(
            now,
            EventKind::WebSessionUpdated,
            json!({ "web_session": session }),
        );
        (session, sse_subs)
    };

    let sse_ev = WebGuestEvent {
        kind: "session_updated".to_string(),
        payload: json!({
            "session_id": session.session_id,
            "state": session.state,
            "rejected": true,
            "error_code": ErrorCode::WebSessionNotApproved,
        }),
    };
    for tx in sse_subs {
        let _ = tx.send(sse_ev.clone());
    }

    Ok(session)
}

pub(crate) async fn close_or_expire_web_session(
    core: &EngineCore,
    session_id: &str,
    target_state: WebSessionState,
    cancel_code: ErrorCode,
    reason_msg: &str,
) -> CoreResult<WebSession> {
    let now = current_timestamp_ms();
    let (
        updated_session,
        prev_state,
        preset_tid,
        transfer_ids,
        sse_subs,
        default_receive_dir,
        already_terminal,
    ) = {
        let mut state = core.state.lock().await;
        let default_receive_dir = state.settings.receive_directory.clone();
        let live = state.web_sessions.get_mut(session_id).ok_or_else(|| {
            CoreError::new(
                ErrorCode::WebSessionNotFound,
                format!("web session '{session_id}' not found"),
            )
        })?;

        if live.session.state.is_terminal() {
            return Ok(live.session.clone());
        }

        let prev_state = live.session.state;
        WebSessionState::transition_at(&mut live.session, target_state, now)?;

        if let Some(handle) = live.ttl_task.take() {
            handle.abort();
        }
        // Revoke active guest auth token on terminal transition.
        live.pending_peer = None;

        let preset_tid = live.session.preset_transfer_id.clone();
        let transfer_ids = live.transfer_ids.clone();
        let sse_subs = std::mem::take(&mut live.sse_subscribers);

        (
            live.session.clone(),
            prev_state,
            preset_tid,
            transfer_ids,
            sse_subs,
            default_receive_dir,
            false,
        )
    };
    let _ = already_terminal;

    // 1. If closed/expired while still `active`, detach `preset_transfer_id` keeping its `draft` intact!
    let mut preserved_draft_id: Option<String> = None;
    if prev_state == WebSessionState::Active {
        if let Some(ref tid) = preset_tid {
            if let Ok(Some(mut tr)) = core.store.get_transfer(tid).await {
                if tr.state == TransferState::Draft {
                    tr.web_session_id = None;
                    let _ = core.store.save_transfer(&tr).await;
                    preserved_draft_id = Some(tid.clone());
                }
            }
        }
    }

    // 2. Cancel all non-terminal transfers bound to this session.
    for tid in transfer_ids {
        if preserved_draft_id.as_deref() == Some(tid.as_str()) {
            continue;
        }
        if let Ok(Some(mut tr)) = core.store.get_transfer(&tid).await {
            if !tr.state.is_terminal() {
                let prev = tr.state;
                if TransferState::transition_at(
                    &mut tr,
                    TransferState::Cancelled,
                    Some(cancel_code),
                    now,
                )
                .is_ok()
                {
                    tr.error_message = Some(reason_msg.to_string());
                    let _ = core.store.save_transfer(&tr).await;
                    cleanup_transfer_staging_dirs(
                        &tid,
                        &default_receive_dir,
                        tr.receive_directory_applied.as_deref(),
                    );
                    let mut state = core.state.lock().await;
                    state.transfer_owners.remove(&tid);
                    state.pending_incoming_offers.remove(&tid);
                    state.volatile_verification_codes.remove(&tid);
                    if let Some(cancel_tx) = state.active_transfer_cancels.remove(&tid) {
                        let _ = cancel_tx.send(true);
                    }
                    if let Some(up) = state.web_incoming_uploads.remove(&tid) {
                        let dec = if target_state == WebSessionState::Expired {
                            WebIncomingUploadDecision::Expired
                        } else {
                            WebIncomingUploadDecision::Cancelled(cancel_code)
                        };
                        let _ = up.decision_tx.send(dec);
                    }
                    state.web_outgoing_downloads.remove(&tid);
                    state.events.broadcast(
                        now,
                        EventKind::TransferStateChanged,
                        transfer_state_changed_payload(&tr, Some(prev)),
                    );
                }
            }
        }
    }

    // 3. Persist updated audit record in `db.sqlite3`.
    let audit = WebSessionAuditRecord::from_session(&updated_session);
    core.store.save_web_session_audit(&audit).await?;

    // 4. Broadcast host event & push SSE terminal notification.
    {
        let mut state = core.state.lock().await;
        state.events.broadcast(
            now,
            EventKind::WebSessionUpdated,
            json!({ "web_session": updated_session }),
        );
    }

    let err_code = if target_state == WebSessionState::Expired {
        Some(ErrorCode::TimeoutWebSessionExpired)
    } else {
        None
    };
    let sse_ev = WebGuestEvent {
        kind: "session_updated".to_string(),
        payload: json!({
            "session_id": updated_session.session_id,
            "state": updated_session.state,
            "error_code": err_code,
        }),
    };
    for tx in sse_subs {
        let _ = tx.send(sse_ev.clone());
    }

    Ok(updated_session)
}

pub(crate) async fn list_web_sessions(core: &EngineCore, include_closed: bool) -> Vec<WebSession> {
    let state = core.state.lock().await;
    let mut sessions: Vec<WebSession> = state
        .web_sessions
        .values()
        .filter(|s| include_closed || !s.session.state.is_terminal())
        .map(|s| s.session.clone())
        .collect();
    sessions.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    sessions
}

/// Starts an outgoing host -> browser transfer targeting a paired `web_session_id`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_outgoing_web_transfer(
    core: &EngineCore,
    client_session_id: &str,
    mut transfer: Transfer,
    raw_items: Vec<TransferItem>,
    web_session_id: &str,
    explicit_protocol: Option<ProtocolKind>,
    detach_on_disconnect: bool,
) -> CoreResult<(Transfer, Vec<TransferItem>)> {
    if let Some(proto) = explicit_protocol {
        if proto != ProtocolKind::Omnidrop {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                "web session targets require protocol omnidrop",
            ));
        }
    }

    let (session_channel, guest_id, guest_label, sse_subs) = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        let live = state.web_sessions.get(web_session_id).ok_or_else(|| {
            CoreError::new(
                ErrorCode::WebSessionNotFound,
                format!("web session '{web_session_id}' not found"),
            )
        })?;
        match live.session.state {
            WebSessionState::Active => {
                return Err(CoreError::new(
                    ErrorCode::WebSessionNotApproved,
                    "web session has not been approved/paired yet",
                ));
            }
            WebSessionState::Closed => {
                return Err(CoreError::new(
                    ErrorCode::InvalidStateTransition,
                    "web session is closed",
                ));
            }
            WebSessionState::Expired => {
                return Err(CoreError::new(
                    ErrorCode::TimeoutWebSessionExpired,
                    "web session has expired",
                ));
            }
            WebSessionState::Paired => {}
        }
        if !matches!(
            live.session.mode,
            WebSessionMode::SendToWeb | WebSessionMode::Bidirectional
        ) {
            return Err(CoreError::new(
                ErrorCode::TransferRejectedByPolicy,
                "web session mode does not allow host-to-web transfers",
            ));
        }
        (
            live.session.channel,
            live.session.paired_guest_id.clone(),
            live.session.paired_guest_label.clone(),
            live.sse_subscribers.clone(),
        )
    };

    let expanded = expand_and_validate_outgoing_items(&transfer.transfer_id, &raw_items)?;
    let total_bytes: u64 = expanded
        .iter()
        .try_fold(0u64, |acc, item| acc.checked_add(item.size_bytes))
        .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "transfer total_bytes overflow"))?;

    let now = current_timestamp_ms();
    let prev_state = transfer.state;
    transfer.protocol = Some(ProtocolKind::Omnidrop);
    transfer.channel = Some(session_channel);
    transfer.peer_device_id = guest_id;
    transfer.peer_display_name = guest_label;
    transfer.web_session_id = Some(web_session_id.to_string());
    transfer.item_count = expanded.len() as u32;
    transfer.total_bytes = total_bytes;
    transfer.transferred_bytes = 0;

    TransferState::transition_at(&mut transfer, TransferState::Offering, None, now)?;
    core.store.save_transfer_with_items(&transfer, &expanded)?;

    {
        let mut state = core.state.lock().await;
        if let Some(live) = state.web_sessions.get_mut(web_session_id) {
            if !live.transfer_ids.contains(&transfer.transfer_id) {
                live.transfer_ids.push(transfer.transfer_id.clone());
            }
        }
        state.transfer_owners.insert(
            transfer.transfer_id.clone(),
            TransferOwnership {
                owner_session_id: client_session_id.to_string(),
                detach_on_disconnect,
            },
        );
        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(&transfer, Some(prev_state)),
        );
    }

    let summary = project_transfer_summary(&transfer, &expanded, None);
    let sse_ev = WebGuestEvent {
        kind: "transfer_created".to_string(),
        payload: serde_json::to_value(&summary).unwrap_or(Value::Null),
    };
    for tx in sse_subs {
        let _ = tx.send(sse_ev.clone());
    }

    Ok((transfer, expanded))
}

// -----------------------------------------------------------------------------
// WebLocalHandler Implementation (HTTP/SSE Endpoints)
// -----------------------------------------------------------------------------

struct EngineWebLocalHandler(Arc<EngineCore>);

impl EngineWebLocalHandler {
    async fn resolve_session_id(&self, session_token: &str) -> CoreResult<String> {
        let state = self.0.state.lock().await;
        let session_id = state
            .web_session_tokens
            .get(session_token)
            .cloned()
            .ok_or_else(|| {
                CoreError::new(ErrorCode::WebSessionNotFound, "web session token not found")
            })?;
        Ok(session_id)
    }

    async fn authenticate_guest(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        require_paired: bool,
    ) -> CoreResult<(String, WebSession)> {
        let session_id = self.resolve_session_id(session_token).await?;
        let now = current_timestamp_ms();
        let should_expire = {
            let state = self.0.state.lock().await;
            let live = state.web_sessions.get(&session_id).ok_or_else(|| {
                CoreError::new(ErrorCode::WebSessionNotFound, "web session not found")
            })?;
            !live.session.state.is_terminal() && now >= live.session.expires_at
        };
        if should_expire {
            let _ = close_or_expire_web_session(
                &self.0,
                &session_id,
                WebSessionState::Expired,
                ErrorCode::TimeoutWebSessionExpired,
                "web session expired",
            )
            .await;
        }

        let state = self.0.state.lock().await;
        let live = state.web_sessions.get(&session_id).ok_or_else(|| {
            CoreError::new(ErrorCode::WebSessionNotFound, "web session not found")
        })?;

        match live.session.state {
            WebSessionState::Expired => {
                return Err(CoreError::new(
                    ErrorCode::TimeoutWebSessionExpired,
                    "web session has expired",
                ));
            }
            WebSessionState::Closed => {
                return Err(CoreError::new(
                    ErrorCode::WebSessionTokenInvalid,
                    "web session has been closed",
                ));
            }
            WebSessionState::Active | WebSessionState::Paired => {}
        }

        let Some(ref guest) = live.pending_peer else {
            return Err(CoreError::new(
                ErrorCode::WebSessionTokenInvalid,
                "no guest authenticated for this web session",
            ));
        };
        if !constant_time_eq(
            guest.guest_auth_token.as_bytes(),
            guest_auth_token.as_bytes(),
        ) {
            return Err(CoreError::new(
                ErrorCode::WebSessionTokenInvalid,
                "invalid guest authentication token",
            ));
        }

        if require_paired && (live.session.state != WebSessionState::Paired || !guest.approved) {
            return Err(CoreError::new(
                ErrorCode::WebSessionNotApproved,
                "web guest has not been approved by host yet",
            ));
        }

        Ok((session_id, live.session.clone()))
    }
}

#[async_trait]
impl WebLocalHandler for EngineWebLocalHandler {
    async fn get_session_meta(&self, session_token: &str) -> CoreResult<WebGuestSessionMeta> {
        let session_id = self.resolve_session_id(session_token).await?;
        let now = current_timestamp_ms();
        let should_expire = {
            let state = self.0.state.lock().await;
            state
                .web_sessions
                .get(&session_id)
                .is_some_and(|l| !l.session.state.is_terminal() && now >= l.session.expires_at)
        };
        if should_expire {
            let _ = close_or_expire_web_session(
                &self.0,
                &session_id,
                WebSessionState::Expired,
                ErrorCode::TimeoutWebSessionExpired,
                "web session expired",
            )
            .await;
        }

        let state = self.0.state.lock().await;
        let live = state.web_sessions.get(&session_id).ok_or_else(|| {
            CoreError::new(ErrorCode::WebSessionNotFound, "web session not found")
        })?;

        match live.session.state {
            WebSessionState::Expired => Err(CoreError::new(
                ErrorCode::TimeoutWebSessionExpired,
                "web session has expired",
            )),
            WebSessionState::Closed => Err(CoreError::new(
                ErrorCode::WebSessionTokenInvalid,
                "web session is closed",
            )),
            WebSessionState::Active | WebSessionState::Paired => Ok(WebGuestSessionMeta {
                session_id: live.session.session_id.clone(),
                mode: live.session.mode,
                state: live.session.state,
                host_display_name: state.identity.display_name.clone(),
                expires_at: live.session.expires_at,
            }),
        }
    }

    async fn guest_join(
        &self,
        session_token: &str,
        req: WebGuestJoinRequest,
    ) -> CoreResult<WebGuestJoinResponse> {
        let session_id = self.resolve_session_id(session_token).await?;
        let now = current_timestamp_ms();
        let should_expire = {
            let state = self.0.state.lock().await;
            state
                .web_sessions
                .get(&session_id)
                .is_some_and(|l| !l.session.state.is_terminal() && now >= l.session.expires_at)
        };
        if should_expire {
            let _ = close_or_expire_web_session(
                &self.0,
                &session_id,
                WebSessionState::Expired,
                ErrorCode::TimeoutWebSessionExpired,
                "web session expired",
            )
            .await;
        }

        let mut state = self.0.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }

        let live = state.web_sessions.get_mut(&session_id).ok_or_else(|| {
            CoreError::new(ErrorCode::WebSessionNotFound, "web session not found")
        })?;

        match live.session.state {
            WebSessionState::Expired => {
                return Err(CoreError::new(
                    ErrorCode::TimeoutWebSessionExpired,
                    "web session has expired",
                ));
            }
            WebSessionState::Closed => {
                return Err(CoreError::new(
                    ErrorCode::WebSessionTokenInvalid,
                    "web session has been closed",
                ));
            }
            WebSessionState::Paired => {
                return Err(CoreError::new(
                    ErrorCode::InvalidStateTransition,
                    "web session already has a paired guest",
                ));
            }
            WebSessionState::Active => {}
        }

        // Verify SHA-256 secret proof derived from client-only `#k=<session_secret>` fragment!
        if !verify_web_guest_proof(
            session_token,
            &live.session_secret,
            &req.guest_nonce,
            &req.proof,
        ) {
            return Err(CoreError::new(
                ErrorCode::WebSessionTokenInvalid,
                "invalid web guest cryptographic proof",
            ));
        }

        if live.pending_peer.is_some() {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                "web session already has a pending guest awaiting approval",
            ));
        }

        let guest_label = {
            let trimmed = req.guest_label.trim();
            if trimmed.is_empty() {
                "Web Guest".to_string()
            } else {
                trimmed.chars().take(64).collect()
            }
        };
        let guest_id = format!("web_guest:{}", Uuid::new_v4());
        let guest_auth_token = generate_random_token_hex();
        let mode = live.session.mode;
        let session_state = live.session.state;
        let session_snapshot = live.session.clone();

        live.pending_peer = Some(LiveWebGuest {
            guest_id: guest_id.clone(),
            guest_label: guest_label.clone(),
            guest_auth_token: guest_auth_token.clone(),
            approved: false,
        });

        state.events.broadcast(
            now,
            EventKind::WebSessionUpdated,
            json!({
                "web_session": session_snapshot,
                "pending_peer": {
                    "pending_peer_id": guest_id,
                    "paired_guest_label": guest_label,
                    "remote_hint": "web_local",
                },
            }),
        );

        Ok(WebGuestJoinResponse {
            guest_id,
            guest_auth_token,
            state: session_state,
            mode,
        })
    }

    async fn guest_offer(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        req: WebGuestOfferRequest,
    ) -> CoreResult<WebGuestTransferSummary> {
        let (session_id, session) = self
            .authenticate_guest(session_token, guest_auth_token, true)
            .await?;

        if !matches!(
            session.mode,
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
                "web guest offer must contain at least one item",
            ));
        }
        if req.items.len() > MAX_WEB_MANIFEST_ITEMS {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                format!(
                    "web guest offer item count {} exceeds maximum {}",
                    req.items.len(),
                    MAX_WEB_MANIFEST_ITEMS
                ),
            ));
        }

        let transfer_id = Uuid::new_v4().to_string();
        let now = current_timestamp_ms();

        // Validate every item & relative_path BEFORE checking policy or creating transfer.
        let mut seen_ids = HashSet::with_capacity(req.items.len());
        let mut items: Vec<TransferItem> = Vec::with_capacity(req.items.len());
        let mut total_bytes: u64 = 0;

        for raw in &req.items {
            if raw.item_id.trim().is_empty() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "offer item_id must not be empty",
                ));
            }
            let safe_iid = sanitize_relative_path(&raw.item_id)?;
            if safe_iid.contains('/') {
                return Err(CoreError::new(
                    ErrorCode::PathTraversalRejected,
                    "offer item_id must be a single safe segment",
                ));
            }
            if !seen_ids.insert(raw.item_id.as_str()) {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("duplicate item_id '{}' in web guest offer", raw.item_id),
                ));
            }

            let item = match raw.kind {
                ItemKind::File | ItemKind::Directory => {
                    let rel_raw = raw.relative_path.as_deref().unwrap_or(raw.name.as_str());
                    let sanitized_rel = sanitize_relative_path(rel_raw)?;
                    let display_name = sanitized_rel
                        .rsplit('/')
                        .next()
                        .unwrap_or(&sanitized_rel)
                        .to_string();
                    TransferItem {
                        item_id: raw.item_id.clone(),
                        transfer_id: transfer_id.clone(),
                        kind: raw.kind,
                        name: display_name,
                        relative_path: Some(sanitized_rel),
                        mime_type: raw.mime_type.clone(),
                        size_bytes: raw.size_bytes,
                        transferred_bytes: 0,
                        sha256: None,
                        inline_text: None,
                        source_path: None,
                        final_path: None,
                        conflict_resolution: None,
                        is_clipboard_snapshot: false,
                        thumbnail: None,
                    }
                }
                ItemKind::Text | ItemKind::Link => {
                    let text = raw
                        .inline_text
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            CoreError::new(
                                ErrorCode::InvalidArgument,
                                format!("inline_text is required for '{}' web item", raw.kind),
                            )
                        })?;
                    if text.len() > MAX_INLINE_TEXT_BYTES {
                        return Err(CoreError::new(
                            ErrorCode::ManifestLimitExceeded,
                            format!(
                                "inline web item size {} exceeds maximum {}",
                                text.len(),
                                MAX_INLINE_TEXT_BYTES
                            ),
                        ));
                    }
                    let size = text.len() as u64;
                    TransferItem {
                        item_id: raw.item_id.clone(),
                        transfer_id: transfer_id.clone(),
                        kind: raw.kind,
                        name: if raw.name.trim().is_empty() {
                            "text".to_string()
                        } else {
                            raw.name.trim().to_string()
                        },
                        relative_path: None,
                        mime_type: raw
                            .mime_type
                            .clone()
                            .or_else(|| Some("text/plain".to_string())),
                        size_bytes: size,
                        transferred_bytes: 0,
                        sha256: Some(sha256_hex(text.as_bytes())),
                        inline_text: Some(text.to_string()),
                        source_path: None,
                        final_path: None,
                        conflict_resolution: None,
                        is_clipboard_snapshot: false,
                        thumbnail: None,
                    }
                }
            };

            total_bytes = total_bytes.checked_add(item.size_bytes).ok_or_else(|| {
                CoreError::new(
                    ErrorCode::IntegritySizeMismatch,
                    "offer total_bytes overflow",
                )
            })?;
            items.push(item);
        }

        // Enforce `can_auto_accept_incoming(..., approved_web_session = true)`:
        // ALWAYS permitted even under `AutoAcceptPolicy::NeverReceive`, and ALWAYS
        // returns `Ok(false)` (mandatory `waiting_acceptance`, NEVER auto-accepted!).
        let (offer_timeout_secs, max_transfers_exceeded) = {
            let state = self.0.state.lock().await;
            if state.shutting_down {
                return Err(CoreError::new(
                    ErrorCode::RuntimeOwnerShuttingDown,
                    "runtime owner is shutting down",
                ));
            }
            let auto_accept = can_auto_accept_incoming(
                ProtocolKind::Omnidrop,
                state.settings.auto_accept_policy,
                DeviceKind::WebGuest,
                TrustLevel::Untrusted,
                false,
                total_bytes,
                state.settings.max_auto_accept_bytes,
                true,
            )?;
            debug_assert!(
                !auto_accept,
                "approved web sessions must never auto-accept incoming transfers"
            );

            let exceeded = state.web_sessions.get(&session_id).is_some_and(|l| {
                l.session
                    .max_transfers
                    .is_some_and(|limit| l.transfer_ids.len() >= limit as usize)
            });
            (state.settings.offer_timeout_seconds, exceeded)
        };

        if max_transfers_exceeded {
            return Err(CoreError::new(
                ErrorCode::TransferRejectedByPolicy,
                "web session reached max_transfers limit",
            ));
        }

        let offer_timeout = Duration::from_secs(u64::from(offer_timeout_secs.max(1)));
        let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);

        let guest_id = session
            .paired_guest_id
            .clone()
            .unwrap_or_else(|| "web_guest".to_string());
        let guest_label = session
            .paired_guest_label
            .clone()
            .unwrap_or_else(|| "Web Guest".to_string());

        let transfer = Transfer {
            transfer_id: transfer_id.clone(),
            direction: TransferDirection::Incoming,
            state: TransferState::WaitingAcceptance,
            protocol: Some(ProtocolKind::Omnidrop),
            target_protocol: None,
            peer_device_id: Some(guest_id.clone()),
            peer_display_name: Some(guest_label.clone()),
            channel: Some(ChannelKind::WebLocal),
            verification_code: None,
            web_session_id: Some(session_id.clone()),
            conflict_policy_applied: None,
            receive_directory_applied: None,
            item_count: items.len() as u32,
            total_bytes,
            transferred_bytes: 0,
            error_code: None,
            error_message: None,
            expires_at: Some(expires_at),
            created_at: now,
            started_at: None,
            finished_at: None,
        };

        let (decision_tx, decision_rx) = oneshot::channel::<IncomingOfferDecision>();
        let (upload_dec_tx, upload_dec_rx) = watch::channel(WebIncomingUploadDecision::Pending);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let peer_device = build_transient_web_guest_device(&guest_id, &guest_label, now);

        {
            let mut state = self.0.state.lock().await;
            if state.shutting_down {
                return Err(CoreError::new(
                    ErrorCode::RuntimeOwnerShuttingDown,
                    "runtime owner is shutting down",
                ));
            }
            self.0.store.save_transfer_with_items(&transfer, &items)?;
            if let Some(live) = state.web_sessions.get_mut(&session_id) {
                live.transfer_ids.push(transfer_id.clone());
            }
            state
                .pending_incoming_offers
                .insert(transfer_id.clone(), PendingIncomingOffer { decision_tx });
            state
                .active_transfer_cancels
                .insert(transfer_id.clone(), cancel_tx);
            state.web_incoming_uploads.insert(
                transfer_id.clone(),
                WebIncomingUploadState {
                    session_id: session_id.clone(),
                    decision_tx: upload_dec_tx,
                    decision_rx: upload_dec_rx,
                    completed_items: HashSet::new(),
                    in_progress_items: HashSet::new(),
                    base_transferred: 0,
                },
            );

            let transfer_val = transfer_with_items_value(&transfer, &items);
            state.events.broadcast(
                now,
                EventKind::TransferOfferReceived,
                json!({
                    "transfer": transfer_val,
                    "protocol": ProtocolKind::Omnidrop,
                    "peer_device": peer_device,
                    "channel": ChannelKind::WebLocal,
                    "auto_accepted": false,
                    "expires_at": expires_at,
                }),
            );
            state.events.broadcast(
                now,
                EventKind::TransferStateChanged,
                transfer_state_changed_payload(&transfer, None),
            );
        }

        // Spawn lightweight coordinator waiting for host `transfer.accept` / `transfer.reject` / timeout.
        tokio::spawn(run_web_incoming_offer_waiter(
            Arc::clone(&self.0),
            session_id,
            transfer.clone(),
            items.clone(),
            decision_rx,
            cancel_rx,
            offer_timeout,
        ));

        Ok(project_transfer_summary(&transfer, &items, None))
    }

    async fn guest_upload_item(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
        item_id: &str,
        body: WebUploadBody,
    ) -> CoreResult<WebGuestTransferSummary> {
        let (session_id, _session) = self
            .authenticate_guest(session_token, guest_auth_token, true)
            .await?;

        // Wait for host `transfer.accept` (or fail immediately if rejected/cancelled/expired)
        // BEFORE reading any bytes from the lazy `WebUploadBody`!
        let mut decision_rx = {
            let state = self.0.state.lock().await;
            let upload = state
                .web_incoming_uploads
                .get(transfer_id)
                .filter(|u| u.session_id == session_id)
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::TransferNotFound,
                        format!("web upload transfer '{transfer_id}' not found"),
                    )
                })?;
            upload.decision_rx.clone()
        };

        let (receive_dir, conflict_policy) = loop {
            let current = decision_rx.borrow().clone();
            match current {
                WebIncomingUploadDecision::Accepted {
                    receive_directory,
                    conflict_policy,
                } => break (receive_directory, conflict_policy),
                WebIncomingUploadDecision::Rejected(code) => {
                    return Err(CoreError::new(
                        code,
                        format!("host rejected web guest transfer ({code})"),
                    ));
                }
                WebIncomingUploadDecision::Cancelled(code) => {
                    return Err(CoreError::new(
                        code,
                        format!("web guest transfer was cancelled ({code})"),
                    ));
                }
                WebIncomingUploadDecision::Expired => {
                    return Err(CoreError::new(
                        ErrorCode::TimeoutOfferExpired,
                        "web guest transfer offer expired before acceptance",
                    ));
                }
                WebIncomingUploadDecision::Pending => {
                    if decision_rx.changed().await.is_err() {
                        return Err(CoreError::new(
                            ErrorCode::TransferCancelledLocal,
                            "web guest transfer closed while awaiting acceptance",
                        ));
                    }
                }
            }
        };

        // Load item & claim in-progress upload slot.
        let mut items = self.0.store.list_transfer_items(transfer_id).await?;
        let target_item = items
            .iter()
            .find(|it| it.item_id == item_id)
            .cloned()
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::StorageItemNotFound,
                    format!("item '{item_id}' not found in transfer '{transfer_id}'"),
                )
            })?;

        if target_item.kind != ItemKind::File {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("item '{item_id}' is not a file upload item"),
            ));
        }

        let sanitized_rel = target_item
            .relative_path
            .as_deref()
            .ok_or_else(|| CoreError::new(ErrorCode::PathInvalidName, "item missing relative_path"))
            .and_then(sanitize_relative_path)?;

        {
            let mut state = self.0.state.lock().await;
            let upload = state
                .web_incoming_uploads
                .get_mut(transfer_id)
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::TransferNotFound,
                        format!("web upload transfer '{transfer_id}' no longer active"),
                    )
                })?;
            if upload.completed_items.contains(item_id)
                || upload.in_progress_items.contains(item_id)
            {
                return Err(CoreError::new(
                    ErrorCode::InvalidStateTransition,
                    format!("item '{item_id}' is already uploading or completed"),
                ));
            }
            upload.in_progress_items.insert(item_id.to_string());
        }

        // Stream directly into same-volume `.part` staging file via `WebUploadBody::copy_to_writer`.
        let staging = match StagingPaths::new(&receive_dir) {
            Ok(s) => s,
            Err(err) => {
                self.fail_incoming_web_transfer(&session_id, transfer_id, &err)
                    .await;
                return Err(err);
            }
        };
        let (part_path, std_file) = match staging.prepare_part_file_handle(transfer_id, item_id) {
            Ok(pair) => pair,
            Err(err) => {
                let _ = staging.cleanup_transfer_staging(transfer_id);
                self.fail_incoming_web_transfer(&session_id, transfer_id, &err)
                    .await;
                return Err(err);
            }
        };
        let mut tokio_file = TokioFile::from_std(std_file);
        let copy_res = body.copy_to_writer(&mut tokio_file).await;
        drop(tokio_file);

        let (sha256_digest, bytes_written) = match copy_res {
            Ok(pair) => pair,
            Err(err) => {
                let _ = staging.cleanup_transfer_staging(transfer_id);
                self.fail_incoming_web_transfer(&session_id, transfer_id, &err)
                    .await;
                return Err(err);
            }
        };

        if bytes_written != target_item.size_bytes {
            let _ = staging.cleanup_transfer_staging(transfer_id);
            let err = CoreError::new(
                ErrorCode::IntegritySizeMismatch,
                format!(
                    "web upload size mismatch for '{item_id}': expected {}, got {bytes_written}",
                    target_item.size_bytes
                ),
            );
            self.fail_incoming_web_transfer(&session_id, transfer_id, &err)
                .await;
            return Err(err);
        }

        let (final_path, resolution) = match StagingPaths::commit_atomic_with_resolution(
            &part_path,
            &receive_dir,
            &sanitized_rel,
            conflict_policy,
        ) {
            Ok(committed) => (
                Some(committed.final_path.display().to_string()),
                committed.resolution,
            ),
            Err(err) if err.code == ErrorCode::StorageConflictSkipped => {
                (None, ConflictResolution::Skipped)
            }
            Err(err) => {
                let _ = staging.cleanup_transfer_staging(transfer_id);
                self.fail_incoming_web_transfer(&session_id, transfer_id, &err)
                    .await;
                return Err(err);
            }
        };

        for item in &mut items {
            if item.item_id == item_id {
                item.sha256 = Some(sha256_digest.clone());
                item.transferred_bytes = bytes_written;
                item.final_path = final_path.clone();
                item.conflict_resolution = Some(resolution);
                self.0.store.upsert_transfer_item(item).await?;
                break;
            }
        }

        let (all_done, total_transferred, completed_count) = {
            let mut state = self.0.state.lock().await;
            if let Some(upload) = state.web_incoming_uploads.get_mut(transfer_id) {
                upload.in_progress_items.remove(item_id);
                upload.completed_items.insert(item_id.to_string());
                upload.base_transferred = upload.base_transferred.saturating_add(bytes_written);
                let done = items.iter().all(|it| {
                    it.kind != ItemKind::File || upload.completed_items.contains(&it.item_id)
                });
                let next_base = upload.base_transferred;
                let completed_cnt = upload.completed_items.len() as u32;
                if done {
                    state.web_incoming_uploads.remove(transfer_id);
                }
                (done, next_base, completed_cnt)
            } else {
                (false, bytes_written, 1)
            }
        };

        let mut transfer = self
            .0
            .store
            .get_transfer(transfer_id)
            .await?
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::TransferNotFound,
                    format!("transfer '{transfer_id}' not found"),
                )
            })?;
        transfer.transferred_bytes = total_transferred;
        let _ = self.0.store.save_transfer(&transfer).await;

        {
            let now = current_timestamp_ms();
            let mut state = self.0.state.lock().await;
            state.events.broadcast(
                now,
                EventKind::TransferProgress,
                json!({
                    "transfer_id": transfer_id,
                    "current_item_id": item_id,
                    "transferred_bytes": total_transferred,
                    "total_bytes": transfer.total_bytes,
                    "completed_items": completed_count,
                    "total_items": transfer.item_count,
                    "bytes_per_second": 0u64,
                }),
            );
        }

        if all_done {
            let _ = staging.cleanup_transfer_staging(transfer_id);
            if transition_and_persist(&self.0, &mut transfer, TransferState::Verifying, None, None)
                .await
            {
                finalize_transfer_completed(&self.0, &mut transfer, &items).await;
            }
            if let Ok(Some(reloaded)) = self.0.store.get_transfer(transfer_id).await {
                transfer = reloaded;
            }
        }

        let summary = project_transfer_summary(&transfer, &items, None);
        push_sse_transfer_update(&self.0, &session_id, &summary).await;
        Ok(summary)
    }

    async fn list_transfers(
        &self,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<Vec<WebGuestTransferSummary>> {
        let (session_id, _session) = self
            .authenticate_guest(session_token, guest_auth_token, true)
            .await?;

        let (transfer_ids, downloaded_map) = {
            let state = self.0.state.lock().await;
            let ids = state
                .web_sessions
                .get(&session_id)
                .map(|l| l.transfer_ids.clone())
                .unwrap_or_default();
            let dl = state.web_outgoing_downloads.clone();
            (ids, dl)
        };

        let mut out = Vec::with_capacity(transfer_ids.len());
        for tid in transfer_ids {
            if let Some(tr) = self.0.store.get_transfer(&tid).await? {
                let items = self.0.store.list_transfer_items(&tid).await?;
                out.push(project_transfer_summary(
                    &tr,
                    &items,
                    downloaded_map.get(&tid),
                ));
            }
        }
        Ok(out)
    }

    async fn download_item(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
        item_id: &str,
    ) -> CoreResult<WebGuestDownloadPayload> {
        let (session_id, session) = self
            .authenticate_guest(session_token, guest_auth_token, true)
            .await?;

        if !matches!(
            session.mode,
            WebSessionMode::SendToWeb | WebSessionMode::Bidirectional
        ) {
            return Err(CoreError::new(
                ErrorCode::TransferRejectedByPolicy,
                "web session mode does not allow host downloads",
            ));
        }

        let belongs_to_session = {
            let state = self.0.state.lock().await;
            state
                .web_sessions
                .get(&session_id)
                .is_some_and(|l| l.transfer_ids.iter().any(|id| id == transfer_id))
        };
        if !belongs_to_session {
            return Err(CoreError::new(
                ErrorCode::TransferNotFound,
                format!("transfer '{transfer_id}' not found in web session"),
            ));
        }

        let mut transfer = self
            .0
            .store
            .get_transfer(transfer_id)
            .await?
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::TransferNotFound,
                    format!("transfer '{transfer_id}' not found"),
                )
            })?;

        if transfer.direction != TransferDirection::Outgoing {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                "only outgoing host-to-web transfers can be downloaded",
            ));
        }
        if matches!(
            transfer.state,
            TransferState::Cancelled
                | TransferState::Failed
                | TransferState::Rejected
                | TransferState::Expired
        ) {
            return Err(CoreError::new(
                ErrorCode::InvalidStateTransition,
                format!(
                    "transfer '{transfer_id}' is in terminal state {}",
                    transfer.state
                ),
            ));
        }

        let mut items = self.0.store.list_transfer_items(transfer_id).await?;
        let target_idx = items
            .iter()
            .position(|it| it.item_id == item_id)
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::StorageItemNotFound,
                    format!("item '{item_id}' not found in transfer '{transfer_id}'"),
                )
            })?;

        let payload = match items[target_idx].kind {
            ItemKind::File => {
                let src = items[target_idx].source_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::StorageItemNotFound,
                        format!("file item '{item_id}' missing source_path"),
                    )
                })?;
                let path = PathBuf::from(src);
                let meta = std::fs::symlink_metadata(&path).map_err(|err| {
                    let code = if err.kind() == std::io::ErrorKind::NotFound {
                        ErrorCode::StorageItemNotFound
                    } else {
                        ErrorCode::StorageIoError
                    };
                    CoreError::new(
                        code,
                        format!(
                            "failed to inspect download file '{}': {err}",
                            path.display()
                        ),
                    )
                })?;
                if meta.file_type().is_symlink() {
                    return Err(CoreError::new(
                        ErrorCode::PathSymlinkRejected,
                        "refusing to serve symlink source file",
                    ));
                }
                if !meta.is_file() {
                    return Err(CoreError::new(
                        ErrorCode::StorageItemNotFound,
                        "download source path is not a regular file",
                    ));
                }
                WebGuestDownloadPayload {
                    file_name: items[target_idx].name.clone(),
                    mime_type: items[target_idx]
                        .mime_type
                        .clone()
                        .unwrap_or_else(|| "application/octet-stream".to_string()),
                    size_bytes: meta.len(),
                    source: WebDownloadSource::FilePath(path),
                }
            }
            ItemKind::Text | ItemKind::Link => {
                let bytes = items[target_idx]
                    .inline_text
                    .as_deref()
                    .unwrap_or_default()
                    .as_bytes()
                    .to_vec();
                let len = bytes.len() as u64;
                WebGuestDownloadPayload {
                    file_name: format!("{}.txt", items[target_idx].name),
                    mime_type: items[target_idx]
                        .mime_type
                        .clone()
                        .unwrap_or_else(|| "text/plain; charset=utf-8".to_string()),
                    size_bytes: len,
                    source: WebDownloadSource::InlineBytes(bytes),
                }
            }
            ItemKind::Directory => {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "directory metadata entries cannot be downloaded directly",
                ));
            }
        };

        // Transition Offering -> Transferring and track downloaded items until all are served.
        if transfer.state == TransferState::Offering {
            let _ = transition_and_persist(
                &self.0,
                &mut transfer,
                TransferState::Transferring,
                None,
                None,
            )
            .await;
        }

        items[target_idx].transferred_bytes = items[target_idx].size_bytes;
        let _ = self.0.store.upsert_transfer_item(&items[target_idx]).await;

        let all_downloaded = {
            let mut state = self.0.state.lock().await;
            let set = state
                .web_outgoing_downloads
                .entry(transfer_id.to_string())
                .or_default();
            set.insert(item_id.to_string());
            let done = items
                .iter()
                .filter(|it| it.kind != ItemKind::Directory)
                .all(|it| set.contains(&it.item_id));
            if done {
                state.web_outgoing_downloads.remove(transfer_id);
            }
            done
        };

        let downloaded_bytes: u64 = items.iter().map(|it| it.transferred_bytes).sum();
        transfer.transferred_bytes = downloaded_bytes;

        if all_downloaded && !transfer.state.is_terminal() {
            transfer.transferred_bytes = transfer.total_bytes;
            if transition_and_persist(&self.0, &mut transfer, TransferState::Verifying, None, None)
                .await
            {
                finalize_transfer_completed(&self.0, &mut transfer, &items).await;
            }
            if let Ok(Some(reloaded)) = self.0.store.get_transfer(transfer_id).await {
                transfer = reloaded;
            }
        } else {
            let _ = self.0.store.save_transfer(&transfer).await;
        }

        let summary = project_transfer_summary(&transfer, &items, None);
        push_sse_transfer_update(&self.0, &session_id, &summary).await;

        Ok(payload)
    }

    async fn download_transfer_zip(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
    ) -> CoreResult<WebGuestZipDownloadPayload> {
        let (session_id, session) = self
            .authenticate_guest(session_token, guest_auth_token, true)
            .await?;
        if !matches!(
            session.mode,
            WebSessionMode::SendToWeb | WebSessionMode::Bidirectional
        ) {
            return Err(CoreError::new(
                ErrorCode::TransferRejectedByPolicy,
                "downloads are disabled in receive_from_web mode",
            ));
        }

        let mut transfer = self
            .0
            .store
            .get_transfer(transfer_id)
            .await?
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::TransferNotFound,
                    format!("transfer '{transfer_id}' not found"),
                )
            })?;
        if transfer.web_session_id.as_deref() != Some(session_id.as_str())
            || transfer.direction != TransferDirection::Outgoing
        {
            return Err(CoreError::new(
                ErrorCode::TransferNotFound,
                format!("transfer '{transfer_id}' does not belong to this web session"),
            ));
        }

        let mut items = self.0.store.list_transfer_items(transfer_id).await?;
        let mut entries: Vec<WebGuestZipEntry> = Vec::new();
        for item in &items {
            match item.kind {
                ItemKind::Directory => continue,
                ItemKind::File => {
                    let src = item.source_path.as_deref().ok_or_else(|| {
                        CoreError::new(
                            ErrorCode::StorageItemNotFound,
                            format!("file item '{}' missing source_path", item.item_id),
                        )
                    })?;
                    let path = PathBuf::from(src);
                    let meta = std::fs::symlink_metadata(&path).map_err(|err| {
                        let code = if err.kind() == std::io::ErrorKind::NotFound {
                            ErrorCode::StorageItemNotFound
                        } else {
                            ErrorCode::StorageIoError
                        };
                        CoreError::new(
                            code,
                            format!(
                                "failed to inspect download file '{}': {err}",
                                path.display()
                            ),
                        )
                    })?;
                    if meta.file_type().is_symlink() {
                        return Err(CoreError::new(
                            ErrorCode::PathSymlinkRejected,
                            "refusing to serve symlink source file",
                        ));
                    }
                    if !meta.is_file() {
                        return Err(CoreError::new(
                            ErrorCode::StorageItemNotFound,
                            "download source path is not a regular file",
                        ));
                    }
                    let archive_path = item
                        .relative_path
                        .as_deref()
                        .unwrap_or(&item.name)
                        .trim_start_matches('/')
                        .to_string();
                    entries.push(WebGuestZipEntry {
                        archive_path,
                        size_bytes: meta.len(),
                        expected_sha256: item.sha256.clone(),
                        source: WebDownloadSource::FilePath(path),
                    });
                }
                ItemKind::Text | ItemKind::Link => {
                    let bytes = item
                        .inline_text
                        .as_deref()
                        .unwrap_or_default()
                        .as_bytes()
                        .to_vec();
                    entries.push(WebGuestZipEntry {
                        archive_path: format!("{}.txt", item.name),
                        size_bytes: bytes.len() as u64,
                        expected_sha256: item.sha256.clone(),
                        source: WebDownloadSource::InlineBytes(bytes),
                    });
                }
            }
        }

        if entries.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "transfer contains no downloadable files",
            ));
        }

        if transfer.state == TransferState::Offering {
            let _ = transition_and_persist(
                &self.0,
                &mut transfer,
                TransferState::Transferring,
                None,
                None,
            )
            .await;
        }
        for item in &mut items {
            if item.kind != ItemKind::Directory {
                item.transferred_bytes = item.size_bytes;
                let _ = self.0.store.upsert_transfer_item(item).await;
            }
        }
        {
            let mut state = self.0.state.lock().await;
            state.web_outgoing_downloads.remove(transfer_id);
        }
        transfer.transferred_bytes = transfer.total_bytes;
        if !transfer.state.is_terminal()
            && transition_and_persist(&self.0, &mut transfer, TransferState::Verifying, None, None)
                .await
        {
            finalize_transfer_completed(&self.0, &mut transfer, &items).await;
            if let Ok(Some(reloaded)) = self.0.store.get_transfer(transfer_id).await {
                transfer = reloaded;
            }
        }
        let summary = project_transfer_summary(&transfer, &items, None);
        push_sse_transfer_update(&self.0, &session_id, &summary).await;

        let short_id: String = transfer_id.chars().take(8).collect();
        Ok(WebGuestZipDownloadPayload {
            archive_name: format!("omnidrop-{short_id}.zip"),
            entries,
        })
    }

    async fn guest_cancel(
        &self,
        session_token: &str,
        guest_auth_token: &str,
        transfer_id: &str,
    ) -> CoreResult<()> {
        let (session_id, _session) = self
            .authenticate_guest(session_token, guest_auth_token, true)
            .await?;

        let belongs = {
            let state = self.0.state.lock().await;
            state
                .web_sessions
                .get(&session_id)
                .is_some_and(|l| l.transfer_ids.iter().any(|id| id == transfer_id))
        };
        if !belongs {
            return Err(CoreError::new(
                ErrorCode::TransferNotFound,
                format!("transfer '{transfer_id}' not found in web session"),
            ));
        }

        if let Some(mut transfer) = self.0.store.get_transfer(transfer_id).await? {
            if !transfer.state.is_terminal() {
                finalize_transfer_cancelled(
                    &self.0,
                    &mut transfer,
                    ErrorCode::TransferCancelledRemote,
                    "browser guest cancelled transfer",
                )
                .await;
                {
                    let mut state = self.0.state.lock().await;
                    if let Some(up) = state.web_incoming_uploads.remove(transfer_id) {
                        let _ = up.decision_tx.send(WebIncomingUploadDecision::Cancelled(
                            ErrorCode::TransferCancelledRemote,
                        ));
                    }
                    state.web_outgoing_downloads.remove(transfer_id);
                }
                let items = self.0.store.list_transfer_items(transfer_id).await?;
                let summary = project_transfer_summary(&transfer, &items, None);
                push_sse_transfer_update(&self.0, &session_id, &summary).await;
            }
        }
        Ok(())
    }

    async fn guest_disconnect(
        &self,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<()> {
        // Allow disconnect from both `active` (cancelling waiting join) and `paired` states.
        let (session_id, _session) = self
            .authenticate_guest(session_token, guest_auth_token, false)
            .await?;

        let _ = close_or_expire_web_session(
            &self.0,
            &session_id,
            WebSessionState::Closed,
            ErrorCode::TransferCancelledRemote,
            "browser guest disconnected",
        )
        .await?;
        Ok(())
    }

    async fn subscribe_events(
        &self,
        session_token: &str,
        guest_auth_token: &str,
    ) -> CoreResult<mpsc::UnboundedReceiver<WebGuestEvent>> {
        // Allow SSE subscription in `active` (waiting for host approval) and `paired` states.
        let (session_id, _session) = self
            .authenticate_guest(session_token, guest_auth_token, false)
            .await?;

        let (tx, rx) = mpsc::unbounded_channel();
        let mut state = self.0.state.lock().await;
        let live = state.web_sessions.get_mut(&session_id).ok_or_else(|| {
            CoreError::new(ErrorCode::WebSessionNotFound, "web session not found")
        })?;
        live.sse_subscribers.retain(|s| !s.is_closed());
        live.sse_subscribers.push(tx);
        Ok(rx)
    }
}

impl EngineWebLocalHandler {
    async fn fail_incoming_web_transfer(
        &self,
        session_id: &str,
        transfer_id: &str,
        err: &CoreError,
    ) {
        {
            let mut state = self.0.state.lock().await;
            if let Some(up) = state.web_incoming_uploads.remove(transfer_id) {
                let _ = up
                    .decision_tx
                    .send(WebIncomingUploadDecision::Cancelled(err.code));
            }
        }
        if let Ok(Some(mut tr)) = self.0.store.get_transfer(transfer_id).await {
            if !tr.state.is_terminal() {
                finalize_transfer_failure(&self.0, &mut tr, err.code, Some(err.message.clone()))
                    .await;
                if let Ok(items) = self.0.store.list_transfer_items(transfer_id).await {
                    let summary = project_transfer_summary(&tr, &items, None);
                    push_sse_transfer_update(&self.0, session_id, &summary).await;
                }
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Incoming Web Offer Decision Waiter & Helpers
// -----------------------------------------------------------------------------

async fn run_web_incoming_offer_waiter(
    core: Arc<EngineCore>,
    session_id: String,
    mut transfer: Transfer,
    mut items: Vec<TransferItem>,
    decision_rx: oneshot::Receiver<IncomingOfferDecision>,
    mut cancel_rx: watch::Receiver<bool>,
    offer_timeout: Duration,
) {
    let transfer_id = transfer.transfer_id.clone();

    let decision = tokio::select! {
        biased;
        _ = wait_flag(&mut cancel_rx) => {
            notify_upload_decision(
                &core,
                &transfer_id,
                WebIncomingUploadDecision::Cancelled(ErrorCode::TransferCancelledLocal),
                true,
            )
            .await;
            finalize_transfer_cancelled(
                &core,
                &mut transfer,
                ErrorCode::TransferCancelledLocal,
                "transfer cancelled locally",
            )
            .await;
            let summary = project_transfer_summary(&transfer, &items, None);
            push_sse_transfer_update(&core, &session_id, &summary).await;
            return;
        }
        res = decision_rx => res,
        _ = tokio::time::sleep(offer_timeout) => {
            let claimed = {
                let mut state = core.state.lock().await;
                state.pending_incoming_offers.remove(&transfer_id).is_some()
            };
            if claimed {
                notify_upload_decision(&core, &transfer_id, WebIncomingUploadDecision::Expired, true).await;
                finalize_transfer_expired(&core, &mut transfer).await;
                let summary = project_transfer_summary(&transfer, &items, None);
                push_sse_transfer_update(&core, &session_id, &summary).await;
            }
            return;
        }
    };

    match decision {
        Ok(IncomingOfferDecision::Accept {
            receive_directory,
            conflict_policy,
            ..
        }) => {
            if let Ok(Some(updated)) = core.store.get_transfer(&transfer_id).await {
                transfer = updated;
            }

            // Handle any directory or inline text/link items immediately upon acceptance.
            let mut has_file_items = false;
            let mut inline_bytes: u64 = 0;
            for item in &mut items {
                match item.kind {
                    ItemKind::File => {
                        has_file_items = true;
                    }
                    ItemKind::Directory => {
                        if let Some(ref rel) = item.relative_path {
                            if let Ok(dir_path) =
                                create_web_confined_dir(Path::new(&receive_directory), rel)
                            {
                                item.final_path = Some(dir_path.display().to_string());
                                item.conflict_resolution = Some(ConflictResolution::None);
                                let _ = core.store.upsert_transfer_item(item).await;
                            }
                        }
                    }
                    ItemKind::Text | ItemKind::Link => {
                        item.transferred_bytes = item.size_bytes;
                        inline_bytes = inline_bytes.saturating_add(item.size_bytes);
                        let _ = core.store.upsert_transfer_item(item).await;
                    }
                }
            }

            if !has_file_items {
                // Text/link-only web offer completes immediately upon host acceptance!
                {
                    let mut state = core.state.lock().await;
                    state.web_incoming_uploads.remove(&transfer_id);
                }
                transfer.transferred_bytes = inline_bytes;
                if transition_and_persist(
                    &core,
                    &mut transfer,
                    TransferState::Verifying,
                    None,
                    None,
                )
                .await
                {
                    finalize_transfer_completed(&core, &mut transfer, &items).await;
                }
                if let Ok(Some(reloaded)) = core.store.get_transfer(&transfer_id).await {
                    transfer = reloaded;
                }
            } else {
                {
                    let mut state = core.state.lock().await;
                    if let Some(up) = state.web_incoming_uploads.get_mut(&transfer_id) {
                        up.base_transferred = inline_bytes;
                        for it in &items {
                            if it.kind != ItemKind::File {
                                up.completed_items.insert(it.item_id.clone());
                            }
                        }
                        let _ = up.decision_tx.send(WebIncomingUploadDecision::Accepted {
                            receive_directory,
                            conflict_policy,
                        });
                    }
                }
            }

            let summary = project_transfer_summary(&transfer, &items, None);
            push_sse_transfer_update(&core, &session_id, &summary).await;
        }
        Ok(IncomingOfferDecision::Reject { reason_code }) => {
            notify_upload_decision(
                &core,
                &transfer_id,
                WebIncomingUploadDecision::Rejected(reason_code),
                true,
            )
            .await;
            if let Ok(Some(updated)) = core.store.get_transfer(&transfer_id).await {
                transfer = updated;
            }
            let summary = project_transfer_summary(&transfer, &items, None);
            push_sse_transfer_update(&core, &session_id, &summary).await;
        }
        Err(_) => {
            notify_upload_decision(
                &core,
                &transfer_id,
                WebIncomingUploadDecision::Cancelled(ErrorCode::TransferCancelledLocal),
                true,
            )
            .await;
        }
    }
}

async fn notify_upload_decision(
    core: &EngineCore,
    transfer_id: &str,
    decision: WebIncomingUploadDecision,
    remove: bool,
) {
    let mut state = core.state.lock().await;
    if remove {
        if let Some(up) = state.web_incoming_uploads.remove(transfer_id) {
            let _ = up.decision_tx.send(decision);
        }
    } else if let Some(up) = state.web_incoming_uploads.get(transfer_id) {
        let _ = up.decision_tx.send(decision);
    }
}

async fn push_sse_transfer_update(
    core: &EngineCore,
    session_id: &str,
    summary: &WebGuestTransferSummary,
) {
    let subs = {
        let state = core.state.lock().await;
        state
            .web_sessions
            .get(session_id)
            .map(|l| l.sse_subscribers.clone())
            .unwrap_or_default()
    };
    if subs.is_empty() {
        return;
    }
    let ev = WebGuestEvent {
        kind: "transfer_updated".to_string(),
        payload: serde_json::to_value(summary).unwrap_or(Value::Null),
    };
    for tx in subs {
        let _ = tx.send(ev.clone());
    }
}

fn project_transfer_summary(
    transfer: &Transfer,
    items: &[TransferItem],
    downloaded_ids: Option<&HashSet<String>>,
) -> WebGuestTransferSummary {
    let projected_items: Vec<WebGuestTransferItemView> = items
        .iter()
        .map(|it| {
            let completed = transfer.state == TransferState::Completed
                || it.transferred_bytes >= it.size_bytes && it.size_bytes > 0
                || downloaded_ids.is_some_and(|set| set.contains(&it.item_id));
            WebGuestTransferItemView {
                item_id: it.item_id.clone(),
                kind: it.kind,
                name: it.name.clone(),
                relative_path: it.relative_path.clone(),
                size_bytes: it.size_bytes,
                bytes_transferred: it.transferred_bytes,
                mime_type: it.mime_type.clone(),
                inline_text: it.inline_text.clone(),
                completed,
            }
        })
        .collect();

    WebGuestTransferSummary {
        transfer_id: transfer.transfer_id.clone(),
        direction: transfer.direction,
        state: transfer.state,
        total_bytes: transfer.total_bytes,
        bytes_transferred: transfer.transferred_bytes,
        items: projected_items,
        error_code: transfer.error_code,
    }
}

fn build_transient_web_guest_device(guest_id: &str, guest_label: &str, now: TimestampMs) -> Device {
    Device {
        device_id: guest_id.to_string(),
        display_name: guest_label.to_string(),
        device_kind: DeviceKind::WebGuest,
        endpoints: vec![DeviceEndpoint {
            protocol: ProtocolKind::Omnidrop,
            protocol_peer_id: guest_id.to_string(),
            available_channels: vec![ChannelKind::WebLocal],
            address_hint: None,
            verification_hint: None,
            last_seen_at: now,
        }],
        preferred_protocol: ProtocolKind::Omnidrop,
        supported_protocols: vec![ProtocolKind::Omnidrop],
        public_key: None,
        key_fingerprint: None,
        trust_level: TrustLevel::Untrusted,
        available_channels: vec![ChannelKind::WebLocal],
        is_online: true,
        key_mismatch: false,
        last_seen_at: now,
    }
}

fn transfer_with_items_value(transfer: &Transfer, items: &[TransferItem]) -> Value {
    let mut val = serde_json::to_value(transfer).unwrap_or_else(|_| json!({}));
    if let Value::Object(ref mut map) = val {
        map.insert(
            "items".to_string(),
            serde_json::to_value(items).unwrap_or_else(|_| json!([])),
        );
    }
    val
}

fn generate_six_digit_pairing_code() -> String {
    let num = OsRng.next_u32() % 1_000_000;
    format!("{num:06}")
}

fn create_web_confined_dir(receive_dir: &Path, sanitized_rel_path: &str) -> CoreResult<PathBuf> {
    let normalized = sanitize_relative_path(sanitized_rel_path)?;
    let canonical_root = StagingPaths::new(receive_dir)?.ensure_receive_directory()?;
    let mut current = receive_dir.to_path_buf();
    for segment in normalized.split('/') {
        current.push(segment);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CoreError::new(
                        ErrorCode::PathSymlinkRejected,
                        format!("directory component '{}' is a symlink", current.display()),
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current).map_err(|e| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!("failed to create directory '{}': {e}", current.display()),
                    )
                })?;
            }
            Err(err) => {
                return Err(CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed to inspect directory '{}': {err}", current.display()),
                ));
            }
        }
        let canonical_step = std::fs::canonicalize(&current).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to canonicalize '{}': {err}", current.display()),
            )
        })?;
        if !canonical_step.starts_with(&canonical_root) {
            return Err(CoreError::new(
                ErrorCode::PathSymlinkRejected,
                "resolved directory escapes receive directory",
            ));
        }
    }
    Ok(current)
}

async fn wait_flag(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}
