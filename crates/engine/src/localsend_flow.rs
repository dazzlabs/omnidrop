//! Live LocalSend v2 interoperability runtime orchestration for [`EngineCore`]
//! (`specs/adapters.md` §5.1, `specs/protocol.md` §4.2 & §6.2–§6.3).

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dazzdrop_adapters::localsend::{
    map_kind_to_device_type, LocalSendBodyStream, LocalSendClient, LocalSendDiscoveryEvent,
    LocalSendEndpoint, LocalSendFileDto, LocalSendInfoDto, LocalSendMulticastConfig,
    LocalSendMulticastDiscovery, LocalSendPeer, LocalSendServer, LocalSendServerConfig,
    LocalSendServerHandler, PrepareUploadRequest, PrepareUploadResponse,
    DEFAULT_SERVER_REQUEST_TIMEOUT, LOCALSEND_DEFAULT_PORT, LOCALSEND_MAX_MANIFEST_ITEMS,
    LOCALSEND_PROTOCOL_VERSION,
};
use dazzdrop_core::{
    sanitize_relative_path, validate_outgoing_route, AutoAcceptPolicy, ChannelKind, ConflictPolicy,
    ConflictResolution, CoreError, CoreResult, Device, DeviceEndpoint, ErrorCode, ItemKind,
    LocalIdentity, ProtocolAdapterCapabilities, ProtocolKind, TimestampMs, Transfer,
    TransferDirection, TransferItem, TransferState, TrustLevel,
};
use dazzdrop_protocol::{sha256_hex, EventKind, Sha256Hasher};
use dazzdrop_storage::{generate_random_token_hex, CredentialStore, StagingPaths, StateStore};
use dazzdrop_transport::{constant_time_eq, TransferProgressTick};
use serde_json::{json, Value};
use tokio::fs::File as TokioFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::current_timestamp_ms;
use crate::hosted::{
    cleanup_transfer_staging_dirs, pin_secret_key, transfer_state_changed_payload, EngineCore,
    TransferOwnership,
};
use crate::lan_flow::{
    expand_and_validate_outgoing_items, finalize_transfer_cancelled, finalize_transfer_completed,
    finalize_transfer_expired, finalize_transfer_failure, finalize_transfer_rejected,
    is_mdns_disabled_by_env, recompute_devices_and_emit, spawn_progress_emitter,
    transition_and_persist, wait_for_flag, IncomingOfferDecision, PendingIncomingOffer,
    ProgressSignal,
};

const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const PREPARE_SYNC_GRACE_WINDOW: Duration = Duration::from_millis(250);
const MAX_INLINE_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Metadata snapshot of the currently bound LocalSend v2 server.
#[derive(Debug, Clone)]
pub(crate) struct LocalSendRuntimeMeta {
    pub(crate) listen_addr: SocketAddr,
    pub(crate) protocol: String,
    pub(crate) fingerprint: String,
}

/// Active LocalSend v2 server + optional multicast discovery resources.
pub(crate) struct LocalSendRuntimeHandle {
    pub(crate) server: LocalSendServer,
    pub(crate) discovery: Option<LocalSendMulticastDiscovery>,
    pub(crate) discovery_task: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for LocalSendRuntimeHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSendRuntimeHandle")
            .field("local_addr", &self.server.local_addr())
            .field("protocol", &self.server.protocol())
            .field("discovery_active", &self.discovery.is_some())
            .finish()
    }
}

/// Per-file upload expectation tracked for an accepted incoming LocalSend v2 transfer.
#[derive(Debug, Clone)]
pub(crate) struct LocalSendExpectedFile {
    pub(crate) upload_token: String,
    pub(crate) sanitized_rel_path: String,
    pub(crate) expected_size: u64,
    pub(crate) expected_sha256: Option<String>,
    pub(crate) in_progress: bool,
    pub(crate) completed: bool,
}

/// Active accepted incoming LocalSend v2 session awaiting `POST /api/localsend/v2/upload`.
#[derive(Debug, Clone)]
pub(crate) struct LocalSendIncomingSession {
    pub(crate) transfer_id: String,
    pub(crate) receive_directory: String,
    pub(crate) conflict_policy: ConflictPolicy,
    pub(crate) total_bytes: u64,
    pub(crate) total_items: u32,
    pub(crate) base_transferred: u64,
    pub(crate) completed_items: u32,
    pub(crate) expected_files: HashMap<String, LocalSendExpectedFile>,
    pub(crate) cancel_rx: watch::Receiver<bool>,
}

// -----------------------------------------------------------------------------
// Environment & Lifecycle Management
// -----------------------------------------------------------------------------

pub(crate) fn resolve_localsend_bind_addr() -> CoreResult<(SocketAddr, bool)> {
    match std::env::var("DAZZDROP_LOCALSEND_BIND") {
        Ok(raw) if !raw.trim().is_empty() => {
            let parsed = raw.trim().parse::<SocketAddr>().map_err(|err| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("invalid DAZZDROP_LOCALSEND_BIND '{}': {err}", raw.trim()),
                )
            })?;
            let fallback = parsed.port() == LOCALSEND_DEFAULT_PORT;
            Ok((parsed, fallback))
        }
        _ => Ok((
            SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::UNSPECIFIED,
                LOCALSEND_DEFAULT_PORT,
            )),
            true,
        )),
    }
}

pub(crate) fn resolve_localsend_use_tls() -> bool {
    !matches!(
        std::env::var("DAZZDROP_LOCALSEND_PROTOCOL"),
        Ok(raw) if raw.trim().eq_ignore_ascii_case("http")
    )
}

pub(crate) fn build_local_info(
    identity: &LocalIdentity,
    meta: Option<&LocalSendRuntimeMeta>,
) -> LocalSendInfoDto {
    let (port, protocol, fingerprint) = match meta {
        Some(m) => (
            m.listen_addr.port(),
            m.protocol.clone(),
            m.fingerprint.clone(),
        ),
        None => (
            LOCALSEND_DEFAULT_PORT,
            if resolve_localsend_use_tls() {
                "https".to_string()
            } else {
                "http".to_string()
            },
            identity.device_id.clone(),
        ),
    };

    LocalSendInfoDto {
        alias: identity.display_name.clone(),
        version: LOCALSEND_PROTOCOL_VERSION.to_string(),
        device_model: Some("DazzDrop".to_string()),
        device_type: Some(map_kind_to_device_type(identity.device_kind).to_string()),
        fingerprint,
        port,
        protocol,
        download: false,
    }
}

/// Starts the LocalSend v2 server and optional multicast discovery if not already running.
pub(crate) async fn start_localsend_runtime(core: &Arc<EngineCore>) -> CoreResult<()> {
    let mut handle_guard = core.localsend_runtime.lock().await;
    if handle_guard.is_some() {
        return Ok(());
    }

    let (bind_addr, allow_fallback) = resolve_localsend_bind_addr()?;
    let use_tls = resolve_localsend_use_tls();
    let handler: Arc<dyn LocalSendServerHandler> =
        Arc::new(EngineLocalSendHandler(Arc::clone(core)));

    let config = LocalSendServerConfig {
        bind_addr,
        use_tls,
        tls_identity: None,
        plain_fingerprint: None,
        request_timeout: DEFAULT_SERVER_REQUEST_TIMEOUT,
    };

    let server = match LocalSendServer::bind(config, Arc::clone(&handler)).await {
        Ok(srv) => srv,
        Err(first_err) if allow_fallback => {
            let fallback_addr = SocketAddr::new(bind_addr.ip(), 0);
            let fallback_cfg = LocalSendServerConfig {
                bind_addr: fallback_addr,
                use_tls,
                tls_identity: None,
                plain_fingerprint: None,
                request_timeout: DEFAULT_SERVER_REQUEST_TIMEOUT,
            };
            LocalSendServer::bind(fallback_cfg, handler)
                .await
                .map_err(|_| first_err)?
        }
        Err(err) => return Err(err),
    };

    let meta = LocalSendRuntimeMeta {
        listen_addr: server.local_addr(),
        protocol: server.protocol().to_string(),
        fingerprint: server.fingerprint().to_string(),
    };
    if let Ok(mut meta_guard) = core.localsend_meta.write() {
        *meta_guard = Some(meta.clone());
    }

    let (identity, discoverable, discovery_active) = {
        let state = core.state.lock().await;
        (
            state.identity.clone(),
            state.settings.discoverable,
            state.discovery_active,
        )
    };

    let (discovery, discovery_task) = if is_mdns_disabled_by_env() {
        (None, None)
    } else {
        let mut cfg = LocalSendMulticastConfig::new(build_local_info(&identity, Some(&meta)));
        cfg.discoverable = discoverable && discovery_active;
        match LocalSendMulticastDiscovery::start(cfg).await {
            Ok((disc, mut rx)) => {
                let core_clone = Arc::clone(core);
                let mut shutdown_rx = core.shutdown_tx.subscribe();
                let task = tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = wait_for_flag(&mut shutdown_rx) => break,
                            maybe_ev = rx.recv() => {
                                let Some(ev) = maybe_ev else {
                                    break;
                                };
                                match ev {
                                    LocalSendDiscoveryEvent::PeerDiscovered(peer) => {
                                        upsert_localsend_peer(&core_clone, peer).await;
                                    }
                                }
                            }
                        }
                    }
                });
                (Some(disc), Some(task))
            }
            Err(_) => {
                // Gracefully ignore `DiscoveryUnavailable` on sandboxed hosts.
                (None, None)
            }
        }
    };

    *handle_guard = Some(LocalSendRuntimeHandle {
        server,
        discovery,
        discovery_task,
    });

    Ok(())
}

/// Stops the LocalSend v2 server & multicast discovery, clears incoming sessions,
/// and prunes all `localsend` endpoints from the live device registry.
pub(crate) async fn stop_localsend_runtime(core: &Arc<EngineCore>) {
    let handle = {
        let mut guard = core.localsend_runtime.lock().await;
        guard.take()
    };

    if let Some(mut handle) = handle {
        handle.server.shutdown();
        if let Some(ref mut disc) = handle.discovery {
            disc.shutdown();
        }
        if let Some(task) = handle.discovery_task.take() {
            task.abort();
            let _ = tokio::time::timeout(Duration::from_millis(250), task).await;
        }
    }

    if let Ok(mut meta_guard) = core.localsend_meta.write() {
        *meta_guard = None;
    }

    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    state.localsend_incoming_sessions.clear();
    let prev_len = state.discovered_observations.len();
    state
        .discovered_observations
        .retain(|(proto, _), _| *proto != ProtocolKind::Localsend);
    if state.discovered_observations.len() != prev_len {
        recompute_devices_and_emit(&mut state, now, "goodbye");
    }
}

/// Synchronizes LocalSend multicast discoverability with `ReceiveSettings.discoverable`
/// and `discovery_active`.
pub(crate) async fn sync_localsend_discoverable(
    core: &EngineCore,
    discoverable: bool,
    discovery_active: bool,
) {
    let guard = core.localsend_runtime.lock().await;
    if let Some(ref handle) = *guard {
        if let Some(ref disc) = handle.discovery {
            disc.set_discoverable(discoverable && discovery_active);
        }
    }
}

/// Triggers an immediate LocalSend multicast announcement when active & discoverable.
pub(crate) async fn refresh_localsend_discovery(core: &EngineCore) {
    let should_announce = {
        let state = core.state.lock().await;
        state.settings.discoverable && state.discovery_active
    };
    if !should_announce {
        return;
    }
    let guard = core.localsend_runtime.lock().await;
    if let Some(ref handle) = *guard {
        if let Some(ref disc) = handle.discovery {
            let _ = disc.announce_now().await;
        }
    }
}

async fn upsert_localsend_peer(core: &EngineCore, peer: LocalSendPeer) -> Option<Device> {
    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return None;
    }
    if !state.adapters.get(ProtocolKind::Localsend).state().enabled {
        return None;
    }

    // Ignore our own fingerprint if looped back.
    if let Ok(meta_guard) = core.localsend_meta.read() {
        if let Some(ref meta) = *meta_guard {
            if peer.fingerprint.eq_ignore_ascii_case(&meta.fingerprint) {
                return None;
            }
        }
    }

    let peer_fp = peer.fingerprint.clone();
    let obs = peer.to_discovered_endpoint();
    state
        .discovered_observations
        .insert((ProtocolKind::Localsend, peer_fp.clone()), obs);
    recompute_devices_and_emit(&mut state, now, "goodbye");

    state
        .devices
        .values()
        .find(|d| {
            d.endpoints
                .iter()
                .any(|ep| ep.protocol == ProtocolKind::Localsend && ep.protocol_peer_id == peer_fp)
        })
        .cloned()
}

// -----------------------------------------------------------------------------
// discovery.probe_endpoint (LocalSend v2)
// -----------------------------------------------------------------------------

pub(crate) async fn probe_localsend_endpoint(
    core: &EngineCore,
    endpoint: Option<String>,
    host: Option<String>,
    port: Option<u16>,
) -> CoreResult<Device> {
    let (identity, ls_enabled) = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        (
            state.identity.clone(),
            state.adapters.get(ProtocolKind::Localsend).state().enabled,
        )
    };

    if !ls_enabled {
        return Err(CoreError::new(
            ErrorCode::AdapterDisabledByUser,
            "protocol adapter 'localsend' is disabled by user",
        ));
    }

    let meta = core.localsend_meta.read().ok().and_then(|g| g.clone());
    let local_info = build_local_info(&identity, meta.as_ref());

    let (primary_ep, fallback_http_ep) = resolve_localsend_probe_target(endpoint, host, port)?;
    let client = LocalSendClient::new();

    let peer = match client.probe_and_register(&primary_ep, &local_info).await {
        Ok(peer) => peer,
        Err(err) => {
            if let Some(http_ep) = fallback_http_ep {
                if matches!(
                    err.code,
                    ErrorCode::AuthHandshakeFailed | ErrorCode::ConnectionReset
                ) {
                    client.probe_and_register(&http_ep, &local_info).await?
                } else {
                    return Err(err);
                }
            } else {
                return Err(err);
            }
        }
    };

    let now = current_timestamp_ms();
    let peer_fp = peer.fingerprint.clone();
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return Err(CoreError::new(
            ErrorCode::RuntimeOwnerShuttingDown,
            "runtime owner is shutting down",
        ));
    }

    state.discovered_observations.insert(
        (ProtocolKind::Localsend, peer_fp.clone()),
        peer.to_discovered_endpoint(),
    );
    recompute_devices_and_emit(&mut state, now, "goodbye");

    state
        .devices
        .values()
        .find(|d| {
            d.endpoints
                .iter()
                .any(|ep| ep.protocol == ProtocolKind::Localsend && ep.protocol_peer_id == peer_fp)
        })
        .cloned()
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::InternalError,
                "probed LocalSend device missing from aggregated device table",
            )
        })
}

fn resolve_localsend_probe_target(
    endpoint: Option<String>,
    host: Option<String>,
    port: Option<u16>,
) -> CoreResult<(LocalSendEndpoint, Option<LocalSendEndpoint>)> {
    if let Some(ep) = endpoint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if ep.starts_with("http://")
            || ep.starts_with("https://")
            || ep.to_ascii_lowercase().starts_with("http://")
            || ep.to_ascii_lowercase().starts_with("https://")
        {
            return Ok((LocalSendEndpoint::parse(ep)?, None));
        }

        // Bare host:port provided with explicit protocol = "localsend".
        let https_ep = LocalSendEndpoint::parse(&format!("https://{ep}"))?;
        let http_ep = LocalSendEndpoint::parse(&format!("http://{ep}"))?;
        return Ok((https_ep, Some(http_ep)));
    }

    if let (Some(h), Some(p)) = (
        host.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        port,
    ) {
        let https_ep = LocalSendEndpoint::new("https", h, p)?;
        let http_ep = LocalSendEndpoint::new("http", h, p)?;
        return Ok((https_ep, Some(http_ep)));
    }

    Err(CoreError::new(
        ErrorCode::InvalidArgument,
        "discovery.probe_endpoint for localsend requires an http(s):// endpoint or host + port",
    ))
}

// -----------------------------------------------------------------------------
// Outgoing LocalSend v2 Transfer
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_outgoing_localsend_transfer(
    core: &Arc<EngineCore>,
    client_session_id: &str,
    mut transfer: Transfer,
    raw_items: Vec<TransferItem>,
    device: Device,
    preferred_channel: Option<ChannelKind>,
    verification_pin: Option<String>,
    detach_on_disconnect: bool,
) -> CoreResult<(Transfer, Vec<TransferItem>)> {
    let (adapter_state, offer_timeout_secs, identity) = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        (
            state.adapters.get(ProtocolKind::Localsend).state(),
            state.settings.offer_timeout_seconds,
            state.identity.clone(),
        )
    };

    // 1. Validate adapter enabled, direction support, channel compatibility & capabilities.
    validate_outgoing_route(
        &device.endpoints,
        &adapter_state,
        preferred_channel,
        &raw_items,
    )?;

    let caps = ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Localsend);
    for item in &raw_items {
        if !caps.supports_item_kind(item.kind) || item.kind == ItemKind::Directory {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!(
                    "protocol 'localsend' does not support outgoing '{}' items",
                    item.kind
                ),
            ));
        }
    }

    // 2. Validate source files / inline text payloads before touching peer or mutating draft.
    let mut validated_items =
        expand_and_validate_outgoing_items(&transfer.transfer_id, &raw_items)?;
    let total_bytes: u64 = validated_items
        .iter()
        .try_fold(0u64, |acc, item| acc.checked_add(item.size_bytes))
        .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "transfer total_bytes overflow"))?;

    // 3. Resolve peer LocalSend endpoint and optional TLS certificate fingerprint.
    let ls_dev_ep = device
        .endpoints
        .iter()
        .find(|ep| ep.protocol == ProtocolKind::Localsend)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!(
                    "peer '{}' does not expose a localsend endpoint",
                    device.device_id
                ),
            )
        })?;
    let hint = ls_dev_ep.address_hint.as_deref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ChannelUnavailable,
            format!(
                "peer '{}' has no reachable localsend address hint",
                device.device_id
            ),
        )
    })?;
    let mut ls_endpoint = LocalSendEndpoint::parse(hint)?;
    if ls_endpoint.is_https() {
        if let Some(ref fp) = ls_dev_ep.verification_hint {
            if !fp.trim().is_empty() {
                ls_endpoint = ls_endpoint.with_expected_fingerprint(fp.clone());
            }
        }
    }

    // 4. Build PrepareUploadRequest with SHA-256 digests and inline text previews.
    let mut dto_files: HashMap<String, LocalSendFileDto> =
        HashMap::with_capacity(validated_items.len());
    for item in &mut validated_items {
        match item.kind {
            ItemKind::File => {
                let src = item.source_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::StorageItemNotFound,
                        "file item missing source_path",
                    )
                })?;
                let digest = hash_file_sha256(Path::new(src)).await?;
                item.sha256 = Some(digest.clone());
                let file_name = item
                    .relative_path
                    .clone()
                    .unwrap_or_else(|| item.name.clone());
                dto_files.insert(
                    item.item_id.clone(),
                    LocalSendFileDto {
                        id: item.item_id.clone(),
                        file_name,
                        size: item.size_bytes,
                        file_type: item
                            .mime_type
                            .clone()
                            .unwrap_or_else(|| "application/octet-stream".to_string()),
                        sha256: Some(digest),
                        preview: None,
                        metadata: None,
                    },
                );
            }
            ItemKind::Text | ItemKind::Link => {
                let text = item.inline_text.as_deref().unwrap_or_default();
                let digest = sha256_hex(text.as_bytes());
                item.sha256 = Some(digest.clone());
                let safe_name = sanitize_relative_path(&format!("{}.txt", item.item_id))
                    .unwrap_or_else(|_| "message.txt".to_string());
                dto_files.insert(
                    item.item_id.clone(),
                    LocalSendFileDto {
                        id: item.item_id.clone(),
                        file_name: safe_name,
                        size: text.len() as u64,
                        file_type: "text/plain".to_string(),
                        sha256: Some(digest),
                        preview: Some(text.to_string()),
                        metadata: None,
                    },
                );
            }
            ItemKind::Directory => {
                return Err(CoreError::new(
                    ErrorCode::AdapterCapabilityUnsupported,
                    "protocol 'localsend' does not support outgoing directory items",
                ));
            }
        }
    }

    let meta = core.localsend_meta.read().ok().and_then(|g| g.clone());
    let local_info = build_local_info(&identity, meta.as_ref());
    let prepare_req = PrepareUploadRequest {
        info: local_info,
        files: dto_files,
    };

    // 5. Issue `prepare_upload` and wait a short grace window so fast synchronous
    //    rejections (ADAPTER_PIN_REQUIRED, ADAPTER_PIN_INVALID, TRANSFER_REJECTED_BY_POLICY,
    //    CONNECTION_REFUSED, PATH_TRAVERSAL_REJECTED) fail synchronously while preserving
    //    any draft transfer untouched! If the peer legitimately blocks in `waiting_acceptance`,
    //    hand the in-flight prepare future off to the background driver so the caller never deadlocks.
    let offer_timeout = Duration::from_secs(u64::from(offer_timeout_secs.max(1)));
    let client =
        LocalSendClient::with_config(dazzdrop_adapters::localsend::LocalSendClientConfig {
            connect_timeout: Duration::from_secs(10),
            request_timeout: offer_timeout.saturating_add(Duration::from_secs(5)),
            upload_idle_timeout: Duration::from_secs(60),
        });

    let (prep_tx, mut prep_rx) = oneshot::channel::<CoreResult<PrepareUploadResponse>>();
    let ep_for_prep = ls_endpoint.clone();
    let client_for_prep = client.clone();
    let pin_for_prep = verification_pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let prep_task = tokio::spawn(async move {
        let res = client_for_prep
            .prepare_upload(&ep_for_prep, &prepare_req, pin_for_prep.as_deref())
            .await;
        let _ = prep_tx.send(res);
    });

    let early_outcome = match tokio::time::timeout(PREPARE_SYNC_GRACE_WINDOW, &mut prep_rx).await {
        Ok(Ok(Ok(resp))) => EarlyPrepareOutcome::Accepted(resp),
        Ok(Ok(Err(err))) => {
            // Fast synchronous failure (PIN required/invalid, policy, unreachable, etc.) —
            // leave draft untouched!
            return Err(err);
        }
        Ok(Err(_)) => {
            return Err(CoreError::new(
                ErrorCode::InternalError,
                "LocalSend prepare-upload task terminated unexpectedly",
            ));
        }
        Err(_) => EarlyPrepareOutcome::Pending { prep_rx, prep_task },
    };

    // 6. Transition Draft -> Offering, persist, register ownership/cancel, spawn driver.
    let now = current_timestamp_ms();
    let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);
    let prev_state = transfer.state;
    transfer.protocol = Some(ProtocolKind::Localsend);
    transfer.channel = Some(ChannelKind::LanDirect);
    transfer.peer_device_id = Some(device.device_id.clone());
    transfer.peer_display_name = Some(device.display_name.clone());
    transfer.item_count = validated_items.len() as u32;
    transfer.total_bytes = total_bytes;
    transfer.transferred_bytes = 0;
    transfer.expires_at = Some(expires_at);

    TransferState::transition_at(&mut transfer, TransferState::Offering, None, now)?;

    let (cancel_tx, cancel_rx) = watch::channel(false);
    {
        let mut state = core.state.lock().await;
        if state.shutting_down {
            if let EarlyPrepareOutcome::Pending { prep_task, .. } = early_outcome {
                prep_task.abort();
            }
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }

        core.store
            .save_transfer_with_items(&transfer, &validated_items)?;
        state.transfer_owners.insert(
            transfer.transfer_id.clone(),
            TransferOwnership {
                owner_session_id: client_session_id.to_string(),
                detach_on_disconnect,
            },
        );
        state
            .active_transfer_cancels
            .insert(transfer.transfer_id.clone(), cancel_tx);
        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(&transfer, Some(prev_state)),
        );
    }

    let returned_transfer = transfer.clone();
    let returned_items = validated_items.clone();

    tokio::spawn(run_outgoing_localsend_transfer(
        Arc::clone(core),
        transfer,
        validated_items,
        client,
        ls_endpoint,
        early_outcome,
        cancel_rx,
        offer_timeout,
    ));

    Ok((returned_transfer, returned_items))
}

enum EarlyPrepareOutcome {
    Accepted(PrepareUploadResponse),
    Pending {
        prep_rx: oneshot::Receiver<CoreResult<PrepareUploadResponse>>,
        prep_task: JoinHandle<()>,
    },
}

#[allow(clippy::too_many_arguments)]
async fn run_outgoing_localsend_transfer(
    core: Arc<EngineCore>,
    mut transfer: Transfer,
    mut items: Vec<TransferItem>,
    client: LocalSendClient,
    endpoint: LocalSendEndpoint,
    early_outcome: EarlyPrepareOutcome,
    mut cancel_rx: watch::Receiver<bool>,
    offer_timeout: Duration,
) {
    let transfer_id = transfer.transfer_id.clone();

    // Third-party protocols NEVER use the fast-path Offering -> Transferring edge
    // (`crates/core/src/state_machine.rs`): always step Offering -> WaitingAcceptance.
    if !transition_and_persist(
        &core,
        &mut transfer,
        TransferState::WaitingAcceptance,
        None,
        None,
    )
    .await
    {
        if let EarlyPrepareOutcome::Pending { prep_task, .. } = early_outcome {
            prep_task.abort();
        }
        return;
    }

    let prep_resp = match early_outcome {
        EarlyPrepareOutcome::Accepted(resp) => resp,
        EarlyPrepareOutcome::Pending { prep_rx, prep_task } => {
            let outcome = tokio::select! {
                biased;
                _ = wait_for_flag(&mut cancel_rx) => {
                    prep_task.abort();
                    finalize_transfer_cancelled(
                        &core,
                        &mut transfer,
                        ErrorCode::TransferCancelledLocal,
                        "transfer cancelled locally",
                    )
                    .await;
                    return;
                }
                res = tokio::time::timeout(offer_timeout, prep_rx) => res,
            };

            match outcome {
                Err(_) => {
                    prep_task.abort();
                    finalize_transfer_expired(&core, &mut transfer).await;
                    return;
                }
                Ok(Err(_)) => {
                    finalize_transfer_failure(
                        &core,
                        &mut transfer,
                        ErrorCode::InternalError,
                        Some("LocalSend prepare-upload task aborted".to_string()),
                    )
                    .await;
                    return;
                }
                Ok(Ok(Err(err))) => {
                    if err.code == ErrorCode::TimeoutOfferExpired {
                        finalize_transfer_expired(&core, &mut transfer).await;
                    } else if matches!(
                        err.code,
                        ErrorCode::TransferRejectedByUser | ErrorCode::TransferRejectedByPolicy
                    ) {
                        finalize_transfer_rejected(&core, &mut transfer, err.code).await;
                    } else if err.code == ErrorCode::TransferCancelledRemote {
                        finalize_transfer_cancelled(
                            &core,
                            &mut transfer,
                            ErrorCode::TransferCancelledRemote,
                            "remote peer cancelled transfer",
                        )
                        .await;
                    } else {
                        finalize_transfer_failure(
                            &core,
                            &mut transfer,
                            err.code,
                            Some(err.message),
                        )
                        .await;
                    }
                    return;
                }
                Ok(Ok(Ok(resp))) => resp,
            }
        }
    };

    if *cancel_rx.borrow() {
        if !prep_resp.session_id.is_empty() {
            let _ = client
                .cancel_session(&endpoint, &prep_resp.session_id)
                .await;
        }
        finalize_transfer_cancelled(
            &core,
            &mut transfer,
            ErrorCode::TransferCancelledLocal,
            "transfer cancelled locally",
        )
        .await;
        return;
    }

    if !transition_and_persist(
        &core,
        &mut transfer,
        TransferState::Transferring,
        None,
        None,
    )
    .await
    {
        if !prep_resp.session_id.is_empty() {
            let _ = client
                .cancel_session(&endpoint, &prep_resp.session_id)
                .await;
        }
        return;
    }

    let total_items = items.len() as u32;
    let (progress_tx, progress_handle) =
        spawn_progress_emitter(Arc::clone(&core), transfer_id.clone(), total_items);
    let mut base_transferred: u64 = 0;
    let mut completed_items: u32 = 0;

    for item in &mut items {
        let item_id = item.item_id.clone();
        let total_bytes = transfer.total_bytes;

        let upload_res: CoreResult<u64> = match item.kind {
            ItemKind::File => {
                let token_res = prep_resp.files.get(&item_id).ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!("LocalSend peer omitted upload token for file '{item_id}'"),
                    )
                });
                match (token_res, item.source_path.as_deref()) {
                    (Ok(token), Some(src_path)) => {
                        let tx_ref = progress_tx.clone();
                        let tid_ref = transfer_id.clone();
                        let iid_ref = item_id.clone();
                        client
                            .upload_file_stream(
                                &endpoint,
                                &prep_resp.session_id,
                                &item_id,
                                token,
                                Path::new(src_path),
                                Some(cancel_rx.clone()),
                                move |sent, _item_total| {
                                    let _ = tx_ref.send(ProgressSignal {
                                        tick: TransferProgressTick {
                                            transfer_id: tid_ref.clone(),
                                            item_id: iid_ref.clone(),
                                            bytes_transferred: base_transferred
                                                .saturating_add(sent),
                                            total_bytes,
                                        },
                                        completed_items,
                                        force_flush: false,
                                    });
                                },
                            )
                            .await
                    }
                    (Err(err), _) => Err(err),
                    (_, None) => Err(CoreError::new(
                        ErrorCode::StorageItemNotFound,
                        "missing source_path for LocalSend file item",
                    )),
                }
            }
            ItemKind::Text | ItemKind::Link => {
                let text_bytes = item.inline_text.as_deref().unwrap_or_default().as_bytes();
                if let Some(token) = prep_resp.files.get(&item_id) {
                    let tx_ref = progress_tx.clone();
                    let tid_ref = transfer_id.clone();
                    let iid_ref = item_id.clone();
                    client
                        .upload_bytes(
                            &endpoint,
                            &prep_resp.session_id,
                            &item_id,
                            token,
                            text_bytes,
                            Some(cancel_rx.clone()),
                            move |sent, _item_total| {
                                let _ = tx_ref.send(ProgressSignal {
                                    tick: TransferProgressTick {
                                        transfer_id: tid_ref.clone(),
                                        item_id: iid_ref.clone(),
                                        bytes_transferred: base_transferred.saturating_add(sent),
                                        total_bytes,
                                    },
                                    completed_items,
                                    force_flush: false,
                                });
                            },
                        )
                        .await
                } else {
                    // Receiver accepted the inline text directly from `preview`.
                    Ok(text_bytes.len() as u64)
                }
            }
            ItemKind::Directory => Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                "LocalSend does not support directory items",
            )),
        };

        match upload_res {
            Ok(sent) => {
                item.transferred_bytes = sent;
                base_transferred = base_transferred.saturating_add(sent);
                completed_items = completed_items.saturating_add(1);
                let _ = core.store.upsert_transfer_item(item).await;
                let _ = progress_tx.send(ProgressSignal {
                    tick: TransferProgressTick {
                        transfer_id: transfer_id.clone(),
                        item_id: item.item_id.clone(),
                        bytes_transferred: base_transferred,
                        total_bytes,
                    },
                    completed_items,
                    force_flush: true,
                });
            }
            Err(err) => {
                drop(progress_tx);
                let _ = progress_handle.await;
                if *cancel_rx.borrow() || err.code == ErrorCode::TransferCancelledLocal {
                    if !prep_resp.session_id.is_empty() {
                        let _ = client
                            .cancel_session(&endpoint, &prep_resp.session_id)
                            .await;
                    }
                    finalize_transfer_cancelled(
                        &core,
                        &mut transfer,
                        ErrorCode::TransferCancelledLocal,
                        "transfer cancelled locally",
                    )
                    .await;
                } else if err.code == ErrorCode::TransferCancelledRemote {
                    finalize_transfer_cancelled(
                        &core,
                        &mut transfer,
                        ErrorCode::TransferCancelledRemote,
                        "remote peer cancelled transfer",
                    )
                    .await;
                } else {
                    if !prep_resp.session_id.is_empty() {
                        let _ = client
                            .cancel_session(&endpoint, &prep_resp.session_id)
                            .await;
                    }
                    finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message))
                        .await;
                }
                return;
            }
        }
    }

    drop(progress_tx);
    let _ = progress_handle.await;

    transfer.transferred_bytes = base_transferred;
    if !transition_and_persist(&core, &mut transfer, TransferState::Verifying, None, None).await {
        return;
    }

    finalize_transfer_completed(&core, &mut transfer, &items).await;
}

async fn hash_file_sha256(path: &Path) -> CoreResult<String> {
    let mut file = TokioFile::open(path).await.map_err(|err| {
        let code = if err.kind() == std::io::ErrorKind::NotFound {
            ErrorCode::StorageItemNotFound
        } else {
            ErrorCode::StorageIoError
        };
        CoreError::new(
            code,
            format!("failed to open source file '{}': {err}", path.display()),
        )
    })?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf).await.map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed reading source file '{}': {err}", path.display()),
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

// -----------------------------------------------------------------------------
// Incoming LocalSend v2 Server Handler
// -----------------------------------------------------------------------------

struct EngineLocalSendHandler(Arc<EngineCore>);

#[async_trait]
impl LocalSendServerHandler for EngineLocalSendHandler {
    async fn local_info(&self) -> LocalSendInfoDto {
        let identity = {
            let state = self.0.state.lock().await;
            state.identity.clone()
        };
        let meta = self.0.localsend_meta.read().ok().and_then(|g| g.clone());
        build_local_info(&identity, meta.as_ref())
    }

    async fn on_peer_registered(&self, peer: LocalSendPeer) {
        let _ = upsert_localsend_peer(&self.0, peer).await;
    }

    async fn on_prepare_upload(
        &self,
        peer_addr: SocketAddr,
        req: PrepareUploadRequest,
        pin: Option<String>,
    ) -> CoreResult<PrepareUploadResponse> {
        let core = &self.0;

        // 1. Check adapter enabled, shutdown state, AutoAcceptPolicy::NeverReceive, and PIN requirement.
        let (require_pin, offer_timeout_secs, ls_enabled) = {
            let state = core.state.lock().await;
            if state.shutting_down {
                return Err(CoreError::new(
                    ErrorCode::RuntimeOwnerShuttingDown,
                    "runtime owner is shutting down",
                ));
            }
            let enabled = state.adapters.get(ProtocolKind::Localsend).state().enabled;
            if !enabled {
                return Err(CoreError::new(
                    ErrorCode::AdapterDisabledByUser,
                    "protocol adapter 'localsend' is disabled by user",
                ));
            }
            if state.settings.auto_accept_policy == AutoAcceptPolicy::NeverReceive {
                return Err(CoreError::new(
                    ErrorCode::TransferRejectedByPolicy,
                    "incoming LocalSend transfers are rejected by auto_accept_policy = never_receive",
                ));
            }
            let req_pin = state
                .settings
                .protocol_configs
                .iter()
                .find(|c| c.protocol == ProtocolKind::Localsend)
                .is_some_and(|c| c.require_pin);
            (req_pin, state.settings.offer_timeout_seconds, enabled)
        };
        let _ = ls_enabled;

        // 2. Verify PIN against PrivateFileCredentialStore with constant_time_eq.
        if require_pin {
            let Some(provided_pin) = pin.as_deref().filter(|s| !s.is_empty()) else {
                return Err(CoreError::new(
                    ErrorCode::AdapterPinRequired,
                    "PIN is required to send files via LocalSend",
                ));
            };
            let expected_pin = core
                .credentials
                .get_secret(&pin_secret_key(ProtocolKind::Localsend))
                .await?
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::AdapterPinInvalid,
                        "LocalSend PIN is required but no secret is configured",
                    )
                })?;
            if !constant_time_eq(provided_pin.as_bytes(), expected_pin.as_bytes()) {
                return Err(CoreError::new(
                    ErrorCode::AdapterPinInvalid,
                    "provided LocalSend PIN is invalid",
                ));
            }
        }

        // 3. Validate manifest items & every filename via `sanitize_relative_path`.
        if req.files.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "prepare-upload must contain at least one item",
            ));
        }
        if req.files.len() > LOCALSEND_MAX_MANIFEST_ITEMS {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                format!(
                    "manifest item count {} exceeds maximum {}",
                    req.files.len(),
                    LOCALSEND_MAX_MANIFEST_ITEMS
                ),
            ));
        }

        let transfer_id = Uuid::new_v4().to_string();
        let now = current_timestamp_ms();
        let offer_timeout = Duration::from_secs(u64::from(offer_timeout_secs.max(1)));
        let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);

        // Sort file entries deterministically by file_id.
        let mut sorted_entries: Vec<(&String, &LocalSendFileDto)> = req.files.iter().collect();
        sorted_entries.sort_by(|a, b| a.0.cmp(b.0));

        let mut seen_ids = HashSet::with_capacity(sorted_entries.len());
        let mut items: Vec<TransferItem> = Vec::with_capacity(sorted_entries.len());
        let mut file_metadata_by_id: HashMap<String, (String, u64, Option<String>)> =
            HashMap::new();
        let mut total_bytes: u64 = 0;

        for (file_id, dto) in sorted_entries {
            if file_id.trim().is_empty() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "LocalSend file id must not be empty",
                ));
            }
            let safe_fid = sanitize_relative_path(file_id)?;
            if safe_fid.contains('/') {
                return Err(CoreError::new(
                    ErrorCode::PathTraversalRejected,
                    "LocalSend file id must be a single safe segment",
                ));
            }
            if !seen_ids.insert(file_id.as_str()) {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("duplicate LocalSend file id '{file_id}'"),
                ));
            }

            // Always validate `file_name` through `sanitize_relative_path` (`PATH_TRAVERSAL_REJECTED`).
            let sanitized_rel = sanitize_relative_path(&dto.file_name)?;
            total_bytes = total_bytes.checked_add(dto.size).ok_or_else(|| {
                CoreError::new(
                    ErrorCode::IntegritySizeMismatch,
                    "transfer total_bytes overflow",
                )
            })?;

            let base_mime = dto.file_type.split(';').next().unwrap_or("").trim();
            let is_complete_inline_text = base_mime.eq_ignore_ascii_case("text/plain")
                && dto.preview.as_deref().is_some_and(|p| {
                    p.len() as u64 == dto.size && p.len() <= MAX_INLINE_TEXT_BYTES
                });

            if is_complete_inline_text {
                let preview_text = dto.preview.clone().unwrap_or_default();
                let display_name = sanitized_rel
                    .rsplit('/')
                    .next()
                    .unwrap_or("text")
                    .to_string();
                items.push(TransferItem {
                    item_id: file_id.clone(),
                    transfer_id: transfer_id.clone(),
                    kind: ItemKind::Text,
                    name: display_name,
                    relative_path: None,
                    mime_type: Some("text/plain".to_string()),
                    size_bytes: dto.size,
                    transferred_bytes: 0,
                    sha256: dto.sha256.clone(),
                    inline_text: Some(preview_text),
                    source_path: None,
                    final_path: None,
                    conflict_resolution: None,
                    is_clipboard_snapshot: false,
                    thumbnail: None,
                });
            } else {
                let display_name = sanitized_rel
                    .rsplit('/')
                    .next()
                    .unwrap_or(&sanitized_rel)
                    .to_string();
                file_metadata_by_id.insert(
                    file_id.clone(),
                    (sanitized_rel.clone(), dto.size, dto.sha256.clone()),
                );
                items.push(TransferItem {
                    item_id: file_id.clone(),
                    transfer_id: transfer_id.clone(),
                    kind: ItemKind::File,
                    name: display_name,
                    relative_path: Some(sanitized_rel),
                    mime_type: Some(dto.file_type.clone()),
                    size_bytes: dto.size,
                    transferred_bytes: 0,
                    sha256: dto.sha256.clone(),
                    inline_text: None,
                    source_path: None,
                    final_path: None,
                    conflict_resolution: None,
                    is_clipboard_snapshot: false,
                    thumbnail: None,
                });
            }
        }

        // Build peer view for offer notification (strictly Untrusted, never creating TrustRecord!).
        let peer_info = LocalSendPeer::from_info(req.info.clone(), peer_addr.ip(), now);
        let peer_device_id = format!("localsend:{}", peer_info.fingerprint);
        let peer_display_name = peer_info.alias.clone();
        let peer_device = build_transient_localsend_device(&peer_info, now);

        // 4. MANDATORY CONFIRMATION: ALWAYS create `WaitingAcceptance` and emit
        //    `transfer.offer_received` (`auto_accepted: false`) — NEVER auto-accepting!
        let mut transfer = Transfer {
            transfer_id: transfer_id.clone(),
            direction: TransferDirection::Incoming,
            state: TransferState::WaitingAcceptance,
            protocol: Some(ProtocolKind::Localsend),
            target_protocol: None,
            peer_device_id: Some(peer_device_id),
            peer_display_name: Some(peer_display_name),
            channel: Some(ChannelKind::LanDirect),
            verification_code: None,
            web_session_id: None,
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
        let (cancel_tx, mut cancel_rx) = watch::channel(false);

        {
            let mut state = core.state.lock().await;
            if state.shutting_down {
                return Err(CoreError::new(
                    ErrorCode::RuntimeOwnerShuttingDown,
                    "runtime owner is shutting down",
                ));
            }
            if !state.adapters.get(ProtocolKind::Localsend).state().enabled {
                return Err(CoreError::new(
                    ErrorCode::AdapterDisabledByUser,
                    "protocol adapter 'localsend' is disabled by user",
                ));
            }

            core.store.save_transfer_with_items(&transfer, &items)?;
            state
                .pending_incoming_offers
                .insert(transfer_id.clone(), PendingIncomingOffer { decision_tx });
            state
                .active_transfer_cancels
                .insert(transfer_id.clone(), cancel_tx);

            let transfer_val = transfer_with_items_value(&transfer, &items);
            state.events.broadcast(
                now,
                EventKind::TransferOfferReceived,
                json!({
                    "transfer": transfer_val,
                    "protocol": ProtocolKind::Localsend,
                    "peer_device": peer_device,
                    "channel": ChannelKind::LanDirect,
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

        // 5. Wait for host `transfer.accept` / `transfer.reject` / cancel / timeout.
        let decision = tokio::select! {
            biased;
            _ = wait_for_flag(&mut cancel_rx) => {
                finalize_transfer_cancelled(
                    core,
                    &mut transfer,
                    ErrorCode::TransferCancelledLocal,
                    "transfer cancelled locally",
                )
                .await;
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "transfer cancelled locally",
                ));
            }
            res = decision_rx => res,
            _ = tokio::time::sleep(offer_timeout) => {
                let claimed_timeout = {
                    let mut state = core.state.lock().await;
                    state.pending_incoming_offers.remove(&transfer_id).is_some()
                };
                if claimed_timeout {
                    finalize_transfer_expired(core, &mut transfer).await;
                }
                return Err(CoreError::new(
                    ErrorCode::TimeoutOfferExpired,
                    "LocalSend transfer offer expired before user decision",
                ));
            }
        };

        match decision {
            Ok(IncomingOfferDecision::Accept {
                receive_directory,
                conflict_policy,
                ..
            }) => {
                // Reload transfer transitioned to `Transferring` by `accept_incoming_transfer`.
                if let Ok(Some(updated)) = core.store.get_transfer(&transfer_id).await {
                    transfer = updated;
                }

                let session_id = Uuid::new_v4().to_string();
                let mut upload_tokens: HashMap<String, String> = HashMap::new();
                let mut expected_files: HashMap<String, LocalSendExpectedFile> = HashMap::new();
                let mut base_transferred: u64 = 0;
                let mut completed_items: u32 = 0;

                for item in &mut items {
                    if item.kind == ItemKind::Text {
                        let text_bytes = item.inline_text.as_deref().unwrap_or_default().as_bytes();
                        let actual_sha = sha256_hex(text_bytes);
                        if let Some(ref declared_sha) = item.sha256 {
                            if !declared_sha.is_empty()
                                && !actual_sha.eq_ignore_ascii_case(declared_sha)
                            {
                                finalize_transfer_failure(
                                    core,
                                    &mut transfer,
                                    ErrorCode::IntegrityHashMismatch,
                                    Some("inline text preview SHA-256 mismatch".to_string()),
                                )
                                .await;
                                return Err(CoreError::new(
                                    ErrorCode::IntegrityHashMismatch,
                                    "inline text preview SHA-256 mismatch",
                                ));
                            }
                        }
                        item.sha256 = Some(actual_sha);
                        item.transferred_bytes = item.size_bytes;
                        let _ = core.store.upsert_transfer_item(item).await;
                        base_transferred = base_transferred.saturating_add(item.size_bytes);
                        completed_items = completed_items.saturating_add(1);
                    } else if let Some((sanitized_rel, exp_size, exp_sha)) =
                        file_metadata_by_id.get(&item.item_id)
                    {
                        let token = generate_random_token_hex();
                        upload_tokens.insert(item.item_id.clone(), token.clone());
                        expected_files.insert(
                            item.item_id.clone(),
                            LocalSendExpectedFile {
                                upload_token: token,
                                sanitized_rel_path: sanitized_rel.clone(),
                                expected_size: *exp_size,
                                expected_sha256: exp_sha.clone(),
                                in_progress: false,
                                completed: false,
                            },
                        );
                    }
                }

                if expected_files.is_empty() {
                    // All items were inline text previews — complete transfer immediately!
                    transfer.transferred_bytes = base_transferred;
                    if transition_and_persist(
                        core,
                        &mut transfer,
                        TransferState::Verifying,
                        None,
                        None,
                    )
                    .await
                    {
                        finalize_transfer_completed(core, &mut transfer, &items).await;
                    }
                } else {
                    let mut state = core.state.lock().await;
                    state.localsend_incoming_sessions.insert(
                        session_id.clone(),
                        LocalSendIncomingSession {
                            transfer_id: transfer_id.clone(),
                            receive_directory,
                            conflict_policy,
                            total_bytes,
                            total_items: items.len() as u32,
                            base_transferred,
                            completed_items,
                            expected_files,
                            cancel_rx,
                        },
                    );
                }

                Ok(PrepareUploadResponse {
                    session_id,
                    files: upload_tokens,
                })
            }
            Ok(IncomingOfferDecision::Reject { reason_code }) => {
                {
                    let mut state = core.state.lock().await;
                    state.active_transfer_cancels.remove(&transfer_id);
                }
                Err(CoreError::new(
                    reason_code,
                    format!("LocalSend transfer rejected ({reason_code})"),
                ))
            }
            Err(_) => {
                // Cancelled / disabled / shutting down.
                finalize_transfer_cancelled(
                    core,
                    &mut transfer,
                    ErrorCode::TransferCancelledLocal,
                    "LocalSend transfer cancelled locally",
                )
                .await;
                Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "LocalSend transfer cancelled locally",
                ))
            }
        }
    }

    async fn on_upload_file(
        &self,
        session_id: &str,
        file_id: &str,
        token: &str,
        mut body: LocalSendBodyStream,
    ) -> CoreResult<()> {
        let core = &self.0;

        // 1. Validate session + constant-time upload token & claim item upload slot.
        let (
            transfer_id,
            receive_dir,
            conflict_policy,
            sanitized_rel,
            expected_size,
            expected_sha256,
            total_bytes,
            total_items,
            base_transferred,
            completed_items,
            mut cancel_rx,
        ) = {
            let mut state = core.state.lock().await;
            if state.shutting_down {
                return Err(CoreError::new(
                    ErrorCode::RuntimeOwnerShuttingDown,
                    "runtime owner is shutting down",
                ));
            }
            let session = state
                .localsend_incoming_sessions
                .get_mut(session_id)
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::TransferNotFound,
                        format!("LocalSend upload session '{session_id}' not found"),
                    )
                })?;

            if *session.cancel_rx.borrow() {
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "LocalSend transfer was cancelled",
                ));
            }

            let expected = session.expected_files.get_mut(file_id).ok_or_else(|| {
                CoreError::new(
                    ErrorCode::StorageItemNotFound,
                    format!("LocalSend file '{file_id}' not found in session '{session_id}'"),
                )
            })?;

            if !constant_time_eq(expected.upload_token.as_bytes(), token.as_bytes()) {
                return Err(CoreError::new(
                    ErrorCode::TransferRejectedByUser,
                    "invalid LocalSend upload token",
                ));
            }
            if expected.completed || expected.in_progress {
                return Err(CoreError::new(
                    ErrorCode::InvalidStateTransition,
                    format!("LocalSend file '{file_id}' is already uploading or completed"),
                ));
            }
            expected.in_progress = true;

            (
                session.transfer_id.clone(),
                session.receive_directory.clone(),
                session.conflict_policy,
                expected.sanitized_rel_path.clone(),
                expected.expected_size,
                expected.expected_sha256.clone(),
                session.total_bytes,
                session.total_items,
                session.base_transferred,
                session.completed_items,
                session.cancel_rx.clone(),
            )
        };

        // 2. Prepare same-volume staging `.part` file and stream body directly to disk.
        let staging = match StagingPaths::new(&receive_dir) {
            Ok(s) => s,
            Err(err) => {
                self.fail_or_cancel_incoming_session(session_id, &transfer_id, &err)
                    .await;
                return Err(err);
            }
        };
        let (part_path, std_file) = match staging.prepare_part_file_handle(&transfer_id, file_id) {
            Ok(pair) => pair,
            Err(err) => {
                let _ = staging.cleanup_transfer_staging(&transfer_id);
                self.fail_or_cancel_incoming_session(session_id, &transfer_id, &err)
                    .await;
                return Err(err);
            }
        };
        let mut tokio_file = TokioFile::from_std(std_file);
        let mut hasher = Sha256Hasher::new();
        let mut written: u64 = 0;
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        let mut last_progress = Instant::now();
        let started = Instant::now();

        let stream_res: CoreResult<()> = loop {
            if *cancel_rx.borrow() {
                break Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "LocalSend upload cancelled locally",
                ));
            }

            let read_res = tokio::select! {
                biased;
                _ = wait_for_flag(&mut cancel_rx) => {
                    break Err(CoreError::new(
                        ErrorCode::TransferCancelledLocal,
                        "LocalSend upload cancelled locally",
                    ));
                }
                r = body.read(&mut buf) => r,
            };

            match read_res {
                Ok(0) => break Ok(()),
                Ok(n) => {
                    let slice = &buf[..n];
                    written = written.checked_add(n as u64).ok_or_else(|| {
                        CoreError::new(ErrorCode::IntegritySizeMismatch, "upload byte overflow")
                    })?;
                    if written > expected_size {
                        break Err(CoreError::new(
                            ErrorCode::IntegritySizeMismatch,
                            format!(
                                "LocalSend upload for '{file_id}' exceeded expected size {expected_size}"
                            ),
                        ));
                    }
                    hasher.update(slice);
                    if let Err(err) = tokio_file.write_all(slice).await {
                        break Err(CoreError::new(
                            ErrorCode::StorageIoError,
                            format!("failed writing LocalSend staged part file: {err}"),
                        ));
                    }

                    if last_progress.elapsed() >= Duration::from_millis(150) {
                        last_progress = Instant::now();
                        let current_total = base_transferred.saturating_add(written);
                        let elapsed_secs = started.elapsed().as_secs_f64().max(0.001);
                        let bps = (written as f64 / elapsed_secs) as u64;
                        let now = current_timestamp_ms();
                        let mut state = core.state.lock().await;
                        state.events.broadcast(
                            now,
                            EventKind::TransferProgress,
                            json!({
                                "transfer_id": transfer_id,
                                "current_item_id": file_id,
                                "transferred_bytes": current_total,
                                "total_bytes": total_bytes,
                                "completed_items": completed_items,
                                "total_items": total_items,
                                "bytes_per_second": bps,
                            }),
                        );
                    }
                }
                Err(err) => {
                    break Err(CoreError::new(
                        ErrorCode::ConnectionReset,
                        format!("failed reading LocalSend upload body: {err}"),
                    ));
                }
            }
        };

        if let Err(err) = stream_res {
            drop(tokio_file);
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            self.fail_or_cancel_incoming_session(session_id, &transfer_id, &err)
                .await;
            return Err(err);
        }

        if let Err(err) = tokio_file.flush().await {
            drop(tokio_file);
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            let core_err = CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed flushing LocalSend staged file: {err}"),
            );
            self.fail_or_cancel_incoming_session(session_id, &transfer_id, &core_err)
                .await;
            return Err(core_err);
        }
        // Close handle before atomic rename.
        drop(tokio_file);

        // 3. Verify exact byte count and optional SHA-256 digest before atomic commit.
        if written != expected_size {
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            let err = CoreError::new(
                ErrorCode::IntegritySizeMismatch,
                format!(
                    "LocalSend upload size mismatch for '{file_id}': expected {expected_size}, got {written}"
                ),
            );
            self.fail_or_cancel_incoming_session(session_id, &transfer_id, &err)
                .await;
            return Err(err);
        }

        let actual_sha = hasher.finalize_hex();
        if let Some(ref expected_sha) = expected_sha256 {
            if !expected_sha.is_empty() && !actual_sha.eq_ignore_ascii_case(expected_sha) {
                let _ = staging.cleanup_transfer_staging(&transfer_id);
                let err = CoreError::new(
                    ErrorCode::IntegrityHashMismatch,
                    format!(
                        "LocalSend upload SHA-256 mismatch for '{file_id}': expected {expected_sha}, got {actual_sha}"
                    ),
                );
                self.fail_or_cancel_incoming_session(session_id, &transfer_id, &err)
                    .await;
                return Err(err);
            }
        }

        // 4. Atomic same-volume commit enforcing path confinement, symlink rejection & ConflictPolicy.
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
                let _ = staging.cleanup_transfer_staging(&transfer_id);
                self.fail_or_cancel_incoming_session(session_id, &transfer_id, &err)
                    .await;
                return Err(err);
            }
        };

        // 5. Persist updated TransferItem and check if all items have arrived.
        let mut items = core.store.list_transfer_items(&transfer_id).await?;
        for item in &mut items {
            if item.item_id == file_id {
                item.sha256 = Some(actual_sha.clone());
                item.transferred_bytes = written;
                item.final_path = final_path.clone();
                item.conflict_resolution = Some(resolution);
                core.store.upsert_transfer_item(item).await?;
                break;
            }
        }

        let (all_done, new_base_transferred, new_completed_items) = {
            let mut state = core.state.lock().await;
            let Some(session) = state.localsend_incoming_sessions.get_mut(session_id) else {
                return Ok(());
            };
            if let Some(exp) = session.expected_files.get_mut(file_id) {
                exp.in_progress = false;
                exp.completed = true;
            }
            session.base_transferred = session.base_transferred.saturating_add(written);
            session.completed_items = session.completed_items.saturating_add(1);
            let done = session.expected_files.values().all(|f| f.completed);
            let next_base = session.base_transferred;
            let next_completed = session.completed_items;
            if done {
                state.localsend_incoming_sessions.remove(session_id);
            }

            let now = current_timestamp_ms();
            state.events.broadcast(
                now,
                EventKind::TransferProgress,
                json!({
                    "transfer_id": transfer_id,
                    "current_item_id": file_id,
                    "transferred_bytes": next_base,
                    "total_bytes": total_bytes,
                    "completed_items": next_completed,
                    "total_items": total_items,
                    "bytes_per_second": 0u64,
                }),
            );
            (done, next_base, next_completed)
        };
        let _ = new_completed_items;

        if all_done {
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            if let Ok(Some(mut transfer)) = core.store.get_transfer(&transfer_id).await {
                transfer.transferred_bytes = new_base_transferred;
                if transition_and_persist(core, &mut transfer, TransferState::Verifying, None, None)
                    .await
                {
                    finalize_transfer_completed(core, &mut transfer, &items).await;
                }
            }
        }

        Ok(())
    }

    async fn on_cancel(&self, session_id: &str) {
        let core = &self.0;
        let removed = {
            let mut state = core.state.lock().await;
            state.localsend_incoming_sessions.remove(session_id)
        };
        let Some(session) = removed else {
            return;
        };

        if let Ok(Some(mut transfer)) = core.store.get_transfer(&session.transfer_id).await {
            if !transfer.state.is_terminal() {
                finalize_transfer_cancelled(
                    core,
                    &mut transfer,
                    ErrorCode::TransferCancelledRemote,
                    "remote LocalSend sender cancelled transfer",
                )
                .await;
            }
        }
        let default_dir = {
            let state = core.state.lock().await;
            state.settings.receive_directory.clone()
        };
        cleanup_transfer_staging_dirs(
            &session.transfer_id,
            &default_dir,
            Some(&session.receive_directory),
        );
    }
}

impl EngineLocalSendHandler {
    async fn fail_or_cancel_incoming_session(
        &self,
        session_id: &str,
        transfer_id: &str,
        err: &CoreError,
    ) {
        {
            let mut state = self.0.state.lock().await;
            state.localsend_incoming_sessions.remove(session_id);
        }
        if let Ok(Some(mut transfer)) = self.0.store.get_transfer(transfer_id).await {
            if !transfer.state.is_terminal() {
                if err.code == ErrorCode::TransferCancelledLocal {
                    finalize_transfer_cancelled(
                        &self.0,
                        &mut transfer,
                        ErrorCode::TransferCancelledLocal,
                        "LocalSend transfer cancelled locally",
                    )
                    .await;
                } else if err.code == ErrorCode::TransferCancelledRemote {
                    finalize_transfer_cancelled(
                        &self.0,
                        &mut transfer,
                        ErrorCode::TransferCancelledRemote,
                        "LocalSend transfer cancelled by remote peer",
                    )
                    .await;
                } else {
                    finalize_transfer_failure(
                        &self.0,
                        &mut transfer,
                        err.code,
                        Some(err.message.clone()),
                    )
                    .await;
                }
            }
        }
    }
}

fn build_transient_localsend_device(peer: &LocalSendPeer, now: TimestampMs) -> Device {
    let ep = DeviceEndpoint {
        protocol: ProtocolKind::Localsend,
        protocol_peer_id: peer.fingerprint.clone(),
        available_channels: vec![ChannelKind::LanDirect],
        address_hint: Some(peer.base_url()),
        verification_hint: Some(peer.fingerprint.clone()),
        last_seen_at: now,
    };
    Device {
        device_id: format!("localsend:{}", peer.fingerprint),
        display_name: peer.alias.clone(),
        device_kind: peer.device_kind(),
        endpoints: vec![ep],
        preferred_protocol: ProtocolKind::Localsend,
        supported_protocols: vec![ProtocolKind::Localsend],
        public_key: None,
        key_fingerprint: None,
        trust_level: TrustLevel::Untrusted,
        available_channels: vec![ChannelKind::LanDirect],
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

/// Helper for `transfer.cancel` to clean up any active incoming LocalSend session
/// matching `transfer_id`.
pub(crate) fn remove_incoming_session_by_transfer_id(
    sessions: &mut HashMap<String, LocalSendIncomingSession>,
    transfer_id: &str,
) {
    sessions.retain(|_, s| s.transfer_id != transfer_id);
}
