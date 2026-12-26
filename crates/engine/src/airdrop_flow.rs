//! Live AirDrop LAN interoperability runtime orchestration for [`EngineCore`]
//! (`specs/adapters.md` §5.3, `specs/protocol.md` §2–§3 & §4.2).

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dazzdrop_adapters::airdrop::{
    generate_airdrop_peer_id, infer_device_kind_from_model, uti_to_mime, AirDropAdvertiseInfo,
    AirDropAskDecision, AirDropClient, AirDropClientConfig, AirDropDiscoveryEvent, AirDropEndpoint,
    AirDropIncomingAsk, AirDropLocalInfo, AirDropMdnsDiscovery, AirDropOutgoingItem, AirDropPeer,
    AirDropProgress, AirDropServer, AirDropServerConfig, AirDropServerHandler, AirDropUploadSink,
    CpioExtractLimits, AIRDROP_DEFAULT_FLAGS, AIRDROP_MAX_ARCHIVE_ITEMS,
    DEFAULT_AIRDROP_PENDING_SESSION_TTL, DEFAULT_AIRDROP_REQUEST_TIMEOUT,
};
use dazzdrop_core::{
    sanitize_relative_path, validate_outgoing_route, AdapterStatus, AutoAcceptPolicy, ChannelKind,
    ConflictPolicy, ConflictResolution, CoreError, CoreResult, Device, DeviceEndpoint, DeviceKind,
    ErrorCode, ItemKind, LocalIdentity, ProtocolAdapterCapabilities, ProtocolKind, TimestampMs,
    Transfer, TransferDirection, TransferItem, TransferState, TrustLevel,
};
use dazzdrop_protocol::{sha256_hex, EventKind, Sha256Hasher};
use dazzdrop_storage::{StagingPaths, StateStore};
use dazzdrop_transport::TransferProgressTick;
use serde_json::{json, Value};
use tokio::fs::File as TokioFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::current_timestamp_ms;
use crate::hosted::{
    cleanup_transfer_staging_dirs, transfer_state_changed_payload, EngineCore, TransferOwnership,
};
use crate::lan_flow::{
    create_confined_directory, expand_and_validate_outgoing_items, finalize_transfer_cancelled,
    finalize_transfer_completed, finalize_transfer_expired, finalize_transfer_failure,
    finalize_transfer_rejected, is_mdns_disabled_by_env, recompute_devices_and_emit,
    select_stable_lan_ip, spawn_progress_emitter, transition_and_persist, wait_for_flag,
    IncomingOfferDecision, PendingIncomingOffer, ProgressSignal, MDNS_REANNOUNCE_INTERVAL,
};

const STREAM_HASH_CHUNK_BYTES: usize = 64 * 1024;
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(150);
const MAX_INLINE_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Metadata snapshot of the currently bound AirDrop HTTPS/HTTP server.
#[derive(Debug, Clone)]
pub(crate) struct AirDropRuntimeMeta {
    pub(crate) listen_addr: SocketAddr,
    pub(crate) protocol: String,
    pub(crate) fingerprint: Option<String>,
    pub(crate) peer_id: String,
}

/// Active AirDrop HTTPS/HTTP server + optional `_airdrop._tcp.local.` mDNS discovery resources.
pub(crate) struct AirDropRuntimeHandle {
    pub(crate) server: AirDropServer,
    pub(crate) discovery: Option<Arc<AirDropMdnsDiscovery>>,
    pub(crate) discovery_task: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for AirDropRuntimeHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AirDropRuntimeHandle")
            .field("local_addr", &self.server.local_addr())
            .field("protocol", &self.server.protocol())
            .field("discovery_active", &self.discovery.is_some())
            .finish()
    }
}

// -----------------------------------------------------------------------------
// Environment & Lifecycle Management
// -----------------------------------------------------------------------------

pub(crate) fn resolve_airdrop_bind_addr() -> CoreResult<SocketAddr> {
    match std::env::var("DAZZDROP_AIRDROP_BIND") {
        Ok(raw) if !raw.trim().is_empty() => raw.trim().parse::<SocketAddr>().map_err(|err| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid DAZZDROP_AIRDROP_BIND '{}': {err}", raw.trim()),
            )
        }),
        _ => Ok(SocketAddr::from(([0, 0, 0, 0], 0))),
    }
}

pub(crate) fn resolve_airdrop_use_tls() -> bool {
    !matches!(
        std::env::var("DAZZDROP_AIRDROP_PROTOCOL"),
        Ok(raw) if raw.trim().eq_ignore_ascii_case("http")
    )
}

fn default_model_name(kind: DeviceKind) -> String {
    match kind {
        DeviceKind::Mobile => "DazzDropMobile".to_string(),
        DeviceKind::Desktop | DeviceKind::WebGuest => "DazzDropDesktop".to_string(),
    }
}

pub(crate) fn build_local_info(
    identity: &LocalIdentity,
    meta: Option<&AirDropRuntimeMeta>,
) -> AirDropLocalInfo {
    let peer_id = meta
        .map(|m| m.peer_id.clone())
        .unwrap_or_else(generate_airdrop_peer_id);
    AirDropLocalInfo {
        peer_id,
        display_name: identity.display_name.clone(),
        model_name: default_model_name(identity.device_kind),
        device_kind: identity.device_kind,
        flags: AIRDROP_DEFAULT_FLAGS,
    }
}

fn build_advertise_info(
    identity: &LocalIdentity,
    meta: &AirDropRuntimeMeta,
) -> AirDropAdvertiseInfo {
    AirDropAdvertiseInfo {
        display_name: identity.display_name.clone(),
        model_name: default_model_name(identity.device_kind),
        flags: AIRDROP_DEFAULT_FLAGS,
        port: meta.listen_addr.port(),
        protocol: meta.protocol.clone(),
        fingerprint: meta.fingerprint.clone(),
    }
}

/// Starts the AirDrop HTTPS/HTTP server and optional `_airdrop._tcp.local.` mDNS
/// discovery if not already running.
pub(crate) async fn start_airdrop_runtime(core: &Arc<EngineCore>) -> CoreResult<()> {
    let mut handle_guard = core.airdrop_runtime.lock().await;
    if handle_guard.is_some() {
        return Ok(());
    }

    let bind_addr = resolve_airdrop_bind_addr()?;
    let use_tls = resolve_airdrop_use_tls();
    let peer_id = generate_airdrop_peer_id();
    let handler: Arc<dyn AirDropServerHandler> = Arc::new(EngineAirDropHandler(Arc::clone(core)));

    let config = AirDropServerConfig {
        bind_addr,
        use_tls,
        tls_identity: None,
        request_timeout: DEFAULT_AIRDROP_REQUEST_TIMEOUT,
        pending_session_ttl: DEFAULT_AIRDROP_PENDING_SESSION_TTL,
    };
    let server = AirDropServer::bind(config, handler).await?;

    let meta = AirDropRuntimeMeta {
        listen_addr: server.local_addr(),
        protocol: server.protocol().to_string(),
        fingerprint: server.fingerprint().map(str::to_string),
        peer_id: peer_id.clone(),
    };
    if let Ok(mut meta_guard) = core.airdrop_meta.write() {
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
        let adv_info = if discoverable && discovery_active {
            Some(build_advertise_info(&identity, &meta))
        } else {
            None
        };
        match AirDropMdnsDiscovery::start(peer_id, adv_info) {
            Ok((disc, mut rx)) => {
                let disc = Arc::new(disc);
                let core_clone = Arc::clone(core);
                let mut shutdown_rx = core.shutdown_tx.subscribe();
                let task = tokio::spawn(async move {
                    let mut keepalive = tokio::time::interval(MDNS_REANNOUNCE_INTERVAL);
                    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    keepalive.tick().await;
                    loop {
                        tokio::select! {
                            biased;
                            _ = wait_for_flag(&mut shutdown_rx) => break,
                            maybe_ev = rx.recv() => {
                                let Some(ev) = maybe_ev else {
                                    break;
                                };
                                match ev {
                                    AirDropDiscoveryEvent::PeerDiscovered(peer) => {
                                        upsert_airdrop_peer(&core_clone, peer).await;
                                    }
                                    AirDropDiscoveryEvent::PeerLost { peer_id } => {
                                        remove_airdrop_peer(&core_clone, &peer_id).await;
                                    }
                                }
                            }
                            _ = keepalive.tick() => {
                                let (identity, discoverable, discovery_active, enabled, shutting_down) = {
                                    let state = core_clone.state.lock().await;
                                    (
                                        state.identity.clone(),
                                        state.settings.discoverable,
                                        state.discovery_active,
                                        state.adapters.get(ProtocolKind::Airdrop).state().enabled,
                                        state.shutting_down,
                                    )
                                };
                                if shutting_down {
                                    break;
                                }
                                if discoverable && discovery_active && enabled {
                                    sync_airdrop_advertisement(&core_clone, &identity, true, true).await;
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

    *handle_guard = Some(AirDropRuntimeHandle {
        server,
        discovery,
        discovery_task,
    });

    Ok(())
}

/// Stops the AirDrop server & mDNS discovery, clears incoming session mappings,
/// and prunes all `airdrop` endpoints from the live device registry.
pub(crate) async fn stop_airdrop_runtime(core: &Arc<EngineCore>) {
    let handle = {
        let mut guard = core.airdrop_runtime.lock().await;
        guard.take()
    };

    if let Some(mut handle) = handle {
        handle.server.shutdown();
        if let Some(ref disc) = handle.discovery {
            disc.shutdown();
        }
        if let Some(task) = handle.discovery_task.take() {
            task.abort();
            let _ = tokio::time::timeout(Duration::from_millis(250), task).await;
        }
    }

    if let Ok(mut meta_guard) = core.airdrop_meta.write() {
        *meta_guard = None;
    }

    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    state.airdrop_incoming_sessions.clear();
    let prev_len = state.discovered_observations.len();
    state
        .discovered_observations
        .retain(|(proto, _), _| *proto != ProtocolKind::Airdrop);
    if state.discovered_observations.len() != prev_len {
        recompute_devices_and_emit(&mut state, now, "goodbye");
    }
}

/// Synchronizes AirDrop `_airdrop._tcp.local.` mDNS advertisement with
/// `LocalIdentity`, `ReceiveSettings.discoverable`, and `discovery_active`.
pub(crate) async fn sync_airdrop_advertisement(
    core: &EngineCore,
    identity: &LocalIdentity,
    discoverable: bool,
    discovery_active: bool,
) {
    let meta = core.airdrop_meta.read().ok().and_then(|g| g.clone());
    let guard = core.airdrop_runtime.lock().await;
    if let Some(ref handle) = *guard {
        if let Some(ref disc) = handle.discovery {
            if discoverable && discovery_active {
                if let Some(ref meta) = meta {
                    let _ = disc.advertise(&build_advertise_info(identity, meta));
                }
            } else {
                let _ = disc.unadvertise();
            }
        }
    }
}

/// Actively flushes cached AirDrop mDNS browse state and issues a fresh
/// unsuppressed `PTR` query. Returns `true` if AirDrop mDNS refreshed.
pub(crate) async fn refresh_airdrop_discovery(core: &EngineCore) -> bool {
    let disc = {
        let guard = core.airdrop_runtime.lock().await;
        guard
            .as_ref()
            .and_then(|handle| handle.discovery.as_ref().map(Arc::clone))
    };
    let Some(disc) = disc else {
        return false;
    };
    tokio::task::spawn_blocking(move || disc.refresh_browse().is_ok())
        .await
        .unwrap_or(false)
}

async fn upsert_airdrop_peer(core: &EngineCore, mut peer: AirDropPeer) -> Option<Device> {
    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    if state.shutting_down || !state.discovery_active {
        return None;
    }
    if !state.adapters.get(ProtocolKind::Airdrop).state().enabled {
        return None;
    }

    // Ignore our own peer_id if looped back.
    if let Ok(meta_guard) = core.airdrop_meta.read() {
        if let Some(ref meta) = *meta_guard {
            if peer.peer_id.eq_ignore_ascii_case(&meta.peer_id) {
                return None;
            }
        }
    }

    let peer_id = peer.peer_id.clone();
    let existing_hint = state
        .discovered_observations
        .get(&(ProtocolKind::Airdrop, peer_id.clone()))
        .and_then(|obs| obs.endpoint.address_hint.as_deref());
    peer.ip = select_stable_lan_ip(existing_hint, peer.ip, peer.port);
    let obs = peer.to_discovered_endpoint();
    state
        .discovered_observations
        .insert((ProtocolKind::Airdrop, peer_id.clone()), obs);
    recompute_devices_and_emit(&mut state, now, "goodbye");

    state
        .devices
        .values()
        .find(|d| {
            d.endpoints
                .iter()
                .any(|ep| ep.protocol == ProtocolKind::Airdrop && ep.protocol_peer_id == peer_id)
        })
        .cloned()
}

async fn remove_airdrop_peer(core: &EngineCore, peer_id: &str) {
    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return;
    }
    if state
        .discovered_observations
        .remove(&(ProtocolKind::Airdrop, peer_id.to_string()))
        .is_some()
    {
        recompute_devices_and_emit(&mut state, now, "goodbye");
    }
}

/// Helper for `transfer.cancel` / `detach` / adapter disable to clean up any
/// active incoming AirDrop session mapping for `transfer_id`.
pub(crate) fn remove_incoming_session_by_transfer_id(
    sessions: &mut HashMap<String, String>,
    transfer_id: &str,
) {
    sessions.retain(|_, tid| tid != transfer_id);
}

// -----------------------------------------------------------------------------
// discovery.probe_endpoint (AirDrop)
// -----------------------------------------------------------------------------

pub(crate) async fn probe_airdrop_endpoint(
    core: &EngineCore,
    endpoint: Option<String>,
    host: Option<String>,
    port: Option<u16>,
) -> CoreResult<Device> {
    let (identity, adapter_state) = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        (
            state.identity.clone(),
            state.adapters.get(ProtocolKind::Airdrop).state(),
        )
    };

    if adapter_state.status == AdapterStatus::Unsupported {
        return Err(CoreError::new(
            ErrorCode::AdapterUnsupportedOnHost,
            "protocol adapter 'airdrop' is unsupported on this host",
        ));
    }
    if !adapter_state.enabled {
        return Err(CoreError::new(
            ErrorCode::AdapterDisabledByUser,
            "protocol adapter 'airdrop' is disabled by user",
        ));
    }

    let meta = core.airdrop_meta.read().ok().and_then(|g| g.clone());
    let local_info = build_local_info(&identity, meta.as_ref());

    let (primary_ep, fallback_http_ep) = resolve_airdrop_probe_target(endpoint, host, port)?;
    let client = AirDropClient::new();

    let peer = match client.discover_peer(&primary_ep, &local_info).await {
        Ok(peer) => peer,
        Err(err) => {
            if let Some(http_ep) = fallback_http_ep {
                if matches!(
                    err.code,
                    ErrorCode::AuthHandshakeFailed | ErrorCode::ConnectionReset
                ) {
                    client.discover_peer(&http_ep, &local_info).await?
                } else {
                    return Err(err);
                }
            } else {
                return Err(err);
            }
        }
    };

    let now = current_timestamp_ms();
    let peer_id = peer.peer_id.clone();
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return Err(CoreError::new(
            ErrorCode::RuntimeOwnerShuttingDown,
            "runtime owner is shutting down",
        ));
    }
    if !state.adapters.get(ProtocolKind::Airdrop).state().enabled {
        return Err(CoreError::new(
            ErrorCode::AdapterDisabledByUser,
            "protocol adapter 'airdrop' is disabled by user",
        ));
    }

    state.discovered_observations.insert(
        (ProtocolKind::Airdrop, peer_id.clone()),
        peer.to_discovered_endpoint(),
    );
    recompute_devices_and_emit(&mut state, now, "goodbye");

    state
        .devices
        .values()
        .find(|d| {
            d.endpoints
                .iter()
                .any(|ep| ep.protocol == ProtocolKind::Airdrop && ep.protocol_peer_id == peer_id)
        })
        .cloned()
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::InternalError,
                "probed AirDrop device missing from aggregated device table",
            )
        })
}

fn resolve_airdrop_probe_target(
    endpoint: Option<String>,
    host: Option<String>,
    port: Option<u16>,
) -> CoreResult<(AirDropEndpoint, Option<AirDropEndpoint>)> {
    if let Some(ep) = endpoint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let lower = ep.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            return Ok((AirDropEndpoint::parse(ep)?, None));
        }

        // Bare host:port provided with explicit protocol = "airdrop".
        let https_ep = AirDropEndpoint::parse(&format!("https://{ep}"))?;
        let http_ep = AirDropEndpoint::parse(&format!("http://{ep}"))?;
        return Ok((https_ep, Some(http_ep)));
    }

    if let (Some(h), Some(p)) = (
        host.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        port,
    ) {
        let https_ep = AirDropEndpoint::new("https", h, p)?;
        let http_ep = AirDropEndpoint::new("http", h, p)?;
        return Ok((https_ep, Some(http_ep)));
    }

    Err(CoreError::new(
        ErrorCode::InvalidArgument,
        "discovery.probe_endpoint for airdrop requires an http(s):// endpoint, host:port, or host + port",
    ))
}

// -----------------------------------------------------------------------------
// Outgoing AirDrop Transfer
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_outgoing_airdrop_transfer(
    core: &Arc<EngineCore>,
    client_session_id: &str,
    mut transfer: Transfer,
    raw_items: Vec<TransferItem>,
    device: Device,
    preferred_channel: Option<ChannelKind>,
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
            state.adapters.get(ProtocolKind::Airdrop).state(),
            state.settings.offer_timeout_seconds,
            state.identity.clone(),
        )
    };

    // 1. Validate adapter enabled, direction support, channel compatibility,
    //    and `ProtocolAdapterCapabilities` BEFORE mutating any draft state.
    validate_outgoing_route(
        &device.endpoints,
        &adapter_state,
        preferred_channel,
        &raw_items,
    )?;

    if preferred_channel == Some(ChannelKind::ProximityDirect) {
        return Err(CoreError::new(
            ErrorCode::ChannelUnavailable,
            "proximity_direct channel is not available in AirDrop LAN mode",
        ));
    }

    let caps = ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Airdrop);
    for item in &raw_items {
        if !caps.supports_item_kind(item.kind) {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!(
                    "protocol 'airdrop' does not support outgoing '{}' items",
                    item.kind
                ),
            ));
        }
    }

    // 2. Validate & expand source files, directories, and inline payloads BEFORE
    //    mutating any draft state (rejects source symlinks with PATH_SYMLINK_REJECTED
    //    and missing paths with STORAGE_ITEM_NOT_FOUND, preserving draft on submit_draft).
    let expanded_items = expand_and_validate_outgoing_items(&transfer.transfer_id, &raw_items)?;
    let total_bytes: u64 = expanded_items
        .iter()
        .try_fold(0u64, |acc, item| acc.checked_add(item.size_bytes))
        .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "transfer total_bytes overflow"))?;

    // 3. Resolve peer AirDrop endpoint and optional TLS certificate fingerprint.
    let ad_dev_ep = device
        .endpoints
        .iter()
        .find(|ep| ep.protocol == ProtocolKind::Airdrop)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!(
                    "peer '{}' does not expose an airdrop endpoint",
                    device.device_id
                ),
            )
        })?;
    let hint = ad_dev_ep.address_hint.as_deref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ChannelUnavailable,
            format!(
                "peer '{}' has no reachable airdrop address hint",
                device.device_id
            ),
        )
    })?;
    let mut ad_endpoint = AirDropEndpoint::parse(hint)?;
    if ad_endpoint.is_https() {
        if let Some(ref fp) = ad_dev_ep.verification_hint {
            if !fp.trim().is_empty() {
                ad_endpoint = ad_endpoint.with_expected_fingerprint(fp.clone());
            }
        }
    }

    // 4. Construct outgoing `AirDropOutgoingItem` descriptors from `raw_items`
    //    (directories are expanded recursively by `AirDropClient` into CPIO entries).
    let mut outgoing_items = Vec::with_capacity(raw_items.len());
    for item in &raw_items {
        match item.kind {
            ItemKind::File => {
                let src = item.source_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::StorageItemNotFound,
                        "file item missing source_path",
                    )
                })?;
                let rel_name = item
                    .relative_path
                    .clone()
                    .unwrap_or_else(|| item.name.clone());
                let safe_name = sanitize_relative_path(&rel_name)?;
                let mime = item
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".to_string());
                outgoing_items.push(AirDropOutgoingItem::file_from_path(
                    item.item_id.clone(),
                    safe_name,
                    mime,
                    PathBuf::from(src),
                ));
            }
            ItemKind::Directory => {
                let src = item.source_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::StorageItemNotFound,
                        "directory item missing source_path",
                    )
                })?;
                let rel_name = item
                    .relative_path
                    .clone()
                    .unwrap_or_else(|| item.name.clone());
                let safe_name = sanitize_relative_path(&rel_name)?;
                outgoing_items.push(AirDropOutgoingItem::directory_from_path(
                    item.item_id.clone(),
                    safe_name,
                    PathBuf::from(src),
                ));
            }
            ItemKind::Text => {
                let text = item.inline_text.clone().unwrap_or_default();
                outgoing_items.push(AirDropOutgoingItem::text(
                    item.item_id.clone(),
                    item.name.clone(),
                    text,
                ));
            }
            ItemKind::Link => {
                let url = item.inline_text.clone().unwrap_or_default();
                outgoing_items.push(AirDropOutgoingItem::link(
                    item.item_id.clone(),
                    item.name.clone(),
                    url,
                ));
            }
        }
    }

    // 5. Transition Draft -> Offering, persist, register ownership/cancel, spawn driver.
    let now = current_timestamp_ms();
    let offer_timeout = Duration::from_secs(u64::from(offer_timeout_secs.max(1)));
    let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);
    let prev_state = transfer.state;
    transfer.protocol = Some(ProtocolKind::Airdrop);
    transfer.channel = Some(ChannelKind::LanDirect);
    transfer.peer_device_id = Some(device.device_id.clone());
    transfer.peer_display_name = Some(device.display_name.clone());
    transfer.verification_code = None;
    transfer.item_count = expanded_items.len() as u32;
    transfer.total_bytes = total_bytes;
    transfer.transferred_bytes = 0;
    transfer.expires_at = Some(expires_at);

    TransferState::transition_at(&mut transfer, TransferState::Offering, None, now)?;

    let (cancel_tx, cancel_rx) = watch::channel(false);
    {
        let mut state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }

        core.store
            .save_transfer_with_items(&transfer, &expanded_items)?;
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

    let meta = core.airdrop_meta.read().ok().and_then(|g| g.clone());
    let local_info = build_local_info(&identity, meta.as_ref());

    let returned_transfer = transfer.clone();
    let returned_items = expanded_items.clone();

    tokio::spawn(run_outgoing_airdrop_transfer(
        Arc::clone(core),
        transfer,
        expanded_items,
        ad_endpoint,
        local_info,
        outgoing_items,
        cancel_rx,
        offer_timeout,
    ));

    Ok((returned_transfer, returned_items))
}

#[allow(clippy::too_many_arguments)]
async fn run_outgoing_airdrop_transfer(
    core: Arc<EngineCore>,
    mut transfer: Transfer,
    mut items: Vec<TransferItem>,
    endpoint: AirDropEndpoint,
    local_info: AirDropLocalInfo,
    outgoing_items: Vec<AirDropOutgoingItem>,
    cancel_rx: watch::Receiver<bool>,
    offer_timeout: Duration,
) {
    let transfer_id = transfer.transfer_id.clone();
    let total_bytes = transfer.total_bytes;
    let total_items = items.len() as u32;

    // Third-party protocols NEVER use the fast-path Offering -> Transferring edge
    // (`crates/core/src/state_machine.rs`): step Offering -> WaitingAcceptance first.
    if !transition_and_persist(
        &core,
        &mut transfer,
        TransferState::WaitingAcceptance,
        None,
        None,
    )
    .await
    {
        return;
    }

    // Map relative path -> item_id for progress reporting.
    let item_id_by_path: HashMap<String, String> = items
        .iter()
        .filter_map(|it| {
            it.relative_path
                .as_ref()
                .map(|rel| (rel.clone(), it.item_id.clone()))
        })
        .collect();
    let fallback_item_id = items
        .first()
        .map(|it| it.item_id.clone())
        .unwrap_or_else(|| transfer_id.clone());

    let client = AirDropClient::with_config(AirDropClientConfig {
        connect_timeout: Duration::from_secs(10),
        request_timeout: offer_timeout.saturating_add(Duration::from_secs(5)),
        upload_idle_timeout: Duration::from_secs(60),
    });

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AirDropProgress>();
    let (progress_tx, progress_handle) =
        spawn_progress_emitter(Arc::clone(&core), transfer_id.clone(), total_items);

    let core_for_driver = Arc::clone(&core);
    let mut driver_transfer = transfer.clone();
    let driver_task = tokio::spawn(async move {
        let mut last_files_completed: usize = 0;

        while let Some(prog) = ev_rx.recv().await {
            if driver_transfer.state == TransferState::WaitingAcceptance {
                let _ = transition_and_persist(
                    &core_for_driver,
                    &mut driver_transfer,
                    TransferState::Transferring,
                    None,
                    None,
                )
                .await;
            }

            let item_id = item_id_by_path
                .get(&prog.current_path)
                .cloned()
                .unwrap_or_else(|| fallback_item_id.clone());
            let force_flush = prog.files_completed > last_files_completed
                || (prog.total_bytes > 0 && prog.bytes_transferred >= prog.total_bytes);
            last_files_completed = prog.files_completed;

            let _ = progress_tx.send(ProgressSignal {
                tick: TransferProgressTick {
                    transfer_id: driver_transfer.transfer_id.clone(),
                    item_id,
                    bytes_transferred: prog.bytes_transferred.min(total_bytes),
                    total_bytes,
                },
                completed_items: (prog.files_completed as u32).min(total_items),
                force_flush,
            });
        }

        drop(progress_tx);
        let _ = progress_handle.await;
        driver_transfer
    });

    let send_res = client
        .send_transfer(
            &endpoint,
            &local_info,
            outgoing_items,
            cancel_rx.clone(),
            &mut |prog| {
                let _ = ev_tx.send(prog);
            },
        )
        .await;
    drop(ev_tx);

    if let Ok(updated) = driver_task.await {
        transfer = updated;
    }

    match send_res {
        Ok(()) => {
            if transfer.state == TransferState::WaitingAcceptance
                && !transition_and_persist(
                    &core,
                    &mut transfer,
                    TransferState::Transferring,
                    None,
                    None,
                )
                .await
            {
                return;
            }

            for item in &mut items {
                item.transferred_bytes = item.size_bytes;
                if item.sha256.is_none() {
                    match item.kind {
                        ItemKind::File => {
                            if let Some(ref src) = item.source_path {
                                if let Ok(digest) = hash_file_sha256(Path::new(src)).await {
                                    item.sha256 = Some(digest);
                                }
                            }
                        }
                        ItemKind::Text | ItemKind::Link => {
                            if let Some(ref txt) = item.inline_text {
                                item.sha256 = Some(sha256_hex(txt.as_bytes()));
                            }
                        }
                        ItemKind::Directory => {}
                    }
                }
            }

            transfer.transferred_bytes = total_bytes;
            if !transition_and_persist(&core, &mut transfer, TransferState::Verifying, None, None)
                .await
            {
                return;
            }
            finalize_transfer_completed(&core, &mut transfer, &items).await;
        }
        Err(err) => {
            if *cancel_rx.borrow() || err.code == ErrorCode::TransferCancelledLocal {
                finalize_transfer_cancelled(
                    &core,
                    &mut transfer,
                    ErrorCode::TransferCancelledLocal,
                    "AirDrop transfer cancelled locally",
                )
                .await;
            } else if err.code == ErrorCode::TransferCancelledRemote {
                finalize_transfer_cancelled(
                    &core,
                    &mut transfer,
                    ErrorCode::TransferCancelledRemote,
                    "remote AirDrop peer cancelled transfer",
                )
                .await;
            } else if matches!(
                err.code,
                ErrorCode::TransferRejectedByUser | ErrorCode::TransferRejectedByPolicy
            ) {
                finalize_transfer_rejected(&core, &mut transfer, err.code).await;
            } else if err.code == ErrorCode::TimeoutOfferExpired {
                finalize_transfer_expired(&core, &mut transfer).await;
            } else {
                finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
            }
        }
    }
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
    let mut buf = vec![0u8; STREAM_HASH_CHUNK_BYTES];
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
// Incoming AirDrop Server Handler & Streaming Upload Sink
// -----------------------------------------------------------------------------

struct EngineAirDropHandler(Arc<EngineCore>);

#[derive(Debug, Clone)]
struct AirDropExpectedFile {
    item_id: String,
    declared_size: Option<u64>,
}

#[derive(Debug, Clone)]
struct AirDropExpectedText {
    item_id: String,
    name: String,
    kind: ItemKind,
}

#[async_trait]
impl AirDropServerHandler for EngineAirDropHandler {
    async fn local_info(&self) -> AirDropLocalInfo {
        let identity = {
            let state = self.0.state.lock().await;
            state.identity.clone()
        };
        let meta = self.0.airdrop_meta.read().ok().and_then(|g| g.clone());
        build_local_info(&identity, meta.as_ref())
    }

    async fn on_ask(&self, ask: AirDropIncomingAsk) -> AirDropAskDecision {
        let core = &self.0;

        // 1. Check shutdown state, adapter enabled, and AutoAcceptPolicy::NeverReceive
        //    BEFORE creating any Transfer record.
        let offer_timeout_secs = {
            let state = core.state.lock().await;
            if state.shutting_down {
                return AirDropAskDecision::Reject(ErrorCode::RuntimeOwnerShuttingDown);
            }
            if !state.adapters.get(ProtocolKind::Airdrop).state().enabled {
                return AirDropAskDecision::Reject(ErrorCode::AdapterDisabledByUser);
            }
            if state.settings.auto_accept_policy == AutoAcceptPolicy::NeverReceive {
                return AirDropAskDecision::Reject(ErrorCode::TransferRejectedByPolicy);
            }
            state.settings.offer_timeout_seconds
        };

        // 2. Validate manifest count and EVERY filename / `file_bom_path` via
        //    `sanitize_relative_path` (`PATH_TRAVERSAL_REJECTED`).
        let total_entries = ask.files.len().saturating_add(ask.items.len());
        if total_entries == 0 {
            return AirDropAskDecision::Reject(ErrorCode::InvalidArgument);
        }
        if total_entries > AIRDROP_MAX_ARCHIVE_ITEMS {
            return AirDropAskDecision::Reject(ErrorCode::ManifestLimitExceeded);
        }

        let transfer_id = Uuid::new_v4().to_string();
        let now = current_timestamp_ms();
        let offer_timeout = Duration::from_secs(u64::from(offer_timeout_secs.max(1)));
        let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);

        let mut items: Vec<TransferItem> = Vec::with_capacity(total_entries);
        let mut dir_item_ids: HashMap<String, String> = HashMap::new();
        let mut file_expected: HashMap<String, AirDropExpectedFile> = HashMap::new();
        let mut expected_text_items: VecDeque<AirDropExpectedText> = VecDeque::new();
        let mut total_bytes: u64 = 0;

        for file in &ask.files {
            let bom_clean = match sanitize_airdrop_path(&file.file_bom_path, file.file_is_directory)
            {
                Ok(rel) => rel,
                Err(err) => return AirDropAskDecision::Reject(err.code),
            };
            if let Err(err) = sanitize_airdrop_path(&file.file_name, file.file_is_directory) {
                return AirDropAskDecision::Reject(err.code);
            }

            let item_id = Uuid::new_v4().to_string();
            let display_name = bom_clean
                .rsplit('/')
                .next()
                .unwrap_or(&bom_clean)
                .to_string();

            if file.file_is_directory {
                dir_item_ids.insert(bom_clean.clone(), item_id.clone());
                items.push(TransferItem {
                    item_id,
                    transfer_id: transfer_id.clone(),
                    kind: ItemKind::Directory,
                    name: display_name,
                    relative_path: Some(bom_clean),
                    mime_type: Some("inode/directory".to_string()),
                    size_bytes: 0,
                    transferred_bytes: 0,
                    sha256: None,
                    inline_text: None,
                    source_path: None,
                    final_path: None,
                    conflict_resolution: None,
                    is_clipboard_snapshot: false,
                    thumbnail: None,
                });
            } else {
                let declared_size = file.file_size;
                let size_bytes = declared_size.unwrap_or(0);
                total_bytes = match total_bytes.checked_add(size_bytes) {
                    Some(sum) => sum,
                    None => return AirDropAskDecision::Reject(ErrorCode::IntegritySizeMismatch),
                };
                file_expected.insert(
                    bom_clean.clone(),
                    AirDropExpectedFile {
                        item_id: item_id.clone(),
                        declared_size,
                    },
                );
                items.push(TransferItem {
                    item_id,
                    transfer_id: transfer_id.clone(),
                    kind: ItemKind::File,
                    name: display_name,
                    relative_path: Some(bom_clean),
                    mime_type: Some(uti_to_mime(&file.file_type).to_string()),
                    size_bytes,
                    transferred_bytes: 0,
                    sha256: None,
                    inline_text: None,
                    source_path: None,
                    final_path: None,
                    conflict_resolution: None,
                    is_clipboard_snapshot: false,
                    thumbnail: None,
                });
            }
        }

        for inline in &ask.items {
            if !matches!(inline.item_kind, ItemKind::Text | ItemKind::Link) {
                return AirDropAskDecision::Reject(ErrorCode::AdapterCapabilityUnsupported);
            }
            let text_len = inline.inline_text.as_deref().map_or(0, str::len);
            if text_len > MAX_INLINE_TEXT_BYTES {
                return AirDropAskDecision::Reject(ErrorCode::ManifestLimitExceeded);
            }
            total_bytes = match total_bytes.checked_add(text_len as u64) {
                Some(sum) => sum,
                None => return AirDropAskDecision::Reject(ErrorCode::IntegritySizeMismatch),
            };

            let item_id = Uuid::new_v4().to_string();
            let name = if inline.name.trim().is_empty() {
                if inline.item_kind == ItemKind::Link {
                    "link".to_string()
                } else {
                    "text".to_string()
                }
            } else {
                inline.name.clone()
            };
            expected_text_items.push_back(AirDropExpectedText {
                item_id: item_id.clone(),
                name: name.clone(),
                kind: inline.item_kind,
            });
            items.push(TransferItem {
                item_id,
                transfer_id: transfer_id.clone(),
                kind: inline.item_kind,
                name,
                relative_path: None,
                mime_type: Some(uti_to_mime(&inline.uti).to_string()),
                size_bytes: text_len as u64,
                transferred_bytes: 0,
                sha256: None,
                inline_text: None,
                source_path: None,
                final_path: None,
                conflict_resolution: None,
                is_clipboard_snapshot: false,
                thumbnail: None,
            });
        }

        let peer_device_id = format!("airdrop:{}", ask.sender_id);
        let peer_device = build_transient_airdrop_device(&ask, now);

        // 3. MANDATORY CONFIRMATION: ALWAYS create `WaitingAcceptance`
        //    (NEVER auto-accepting even under `TrustedOnly` or merged trusted devices!).
        let mut transfer = Transfer {
            transfer_id: transfer_id.clone(),
            direction: TransferDirection::Incoming,
            state: TransferState::WaitingAcceptance,
            protocol: Some(ProtocolKind::Airdrop),
            target_protocol: None,
            peer_device_id: Some(peer_device_id),
            peer_display_name: Some(ask.sender_name.clone()),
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
                return AirDropAskDecision::Reject(ErrorCode::RuntimeOwnerShuttingDown);
            }
            if !state.adapters.get(ProtocolKind::Airdrop).state().enabled {
                return AirDropAskDecision::Reject(ErrorCode::AdapterDisabledByUser);
            }
            if state.settings.auto_accept_policy == AutoAcceptPolicy::NeverReceive {
                return AirDropAskDecision::Reject(ErrorCode::TransferRejectedByPolicy);
            }

            if core
                .store
                .save_transfer_with_items(&transfer, &items)
                .is_err()
            {
                return AirDropAskDecision::Reject(ErrorCode::StorageIoError);
            }
            state
                .pending_incoming_offers
                .insert(transfer_id.clone(), PendingIncomingOffer { decision_tx });
            state
                .active_transfer_cancels
                .insert(transfer_id.clone(), cancel_tx);
            state
                .airdrop_incoming_sessions
                .insert(ask.session_id.clone(), transfer_id.clone());

            let transfer_val = transfer_with_items_value(&transfer, &items);
            state.events.broadcast(
                now,
                EventKind::TransferOfferReceived,
                json!({
                    "transfer": transfer_val,
                    "protocol": ProtocolKind::Airdrop,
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

        // 4. Wait for host `transfer.accept` / `transfer.reject` / cancel / timeout.
        let decision = tokio::select! {
            biased;
            _ = wait_for_flag(&mut cancel_rx) => {
                {
                    let mut state = core.state.lock().await;
                    state.airdrop_incoming_sessions.remove(&ask.session_id);
                }
                finalize_transfer_cancelled(
                    core,
                    &mut transfer,
                    ErrorCode::TransferCancelledLocal,
                    "AirDrop transfer cancelled locally",
                )
                .await;
                return AirDropAskDecision::Reject(ErrorCode::TransferCancelledRemote);
            }
            res = decision_rx => res,
            _ = tokio::time::sleep(offer_timeout) => {
                let claimed_timeout = {
                    let mut state = core.state.lock().await;
                    state.airdrop_incoming_sessions.remove(&ask.session_id);
                    state.pending_incoming_offers.remove(&transfer_id).is_some()
                };
                if claimed_timeout {
                    finalize_transfer_expired(core, &mut transfer).await;
                }
                return AirDropAskDecision::Reject(ErrorCode::TimeoutOfferExpired);
            }
        };

        match decision {
            Ok(IncomingOfferDecision::Accept {
                receive_directory,
                conflict_policy,
                ..
            }) => {
                // Ensure receive directory exists and is writable before streaming payloads.
                let staging_check = StagingPaths::new(&receive_directory)
                    .and_then(|s| s.ensure_receive_directory_writable());
                if let Err(err) = staging_check {
                    {
                        let mut state = core.state.lock().await;
                        state.airdrop_incoming_sessions.remove(&ask.session_id);
                    }
                    finalize_transfer_failure(
                        core,
                        &mut transfer,
                        err.code,
                        Some(err.message.clone()),
                    )
                    .await;
                    return AirDropAskDecision::Reject(err.code);
                }

                let sink = EngineAirDropUploadSink::new(
                    Arc::clone(core),
                    transfer_id,
                    receive_directory,
                    conflict_policy,
                    total_bytes,
                    items.len() as u32,
                    dir_item_ids,
                    file_expected,
                    expected_text_items,
                    cancel_rx,
                );
                AirDropAskDecision::Accept {
                    sink: Box::new(sink),
                    limits: CpioExtractLimits::default(),
                }
            }
            Ok(IncomingOfferDecision::Reject { reason_code }) => {
                {
                    let mut state = core.state.lock().await;
                    state.airdrop_incoming_sessions.remove(&ask.session_id);
                    state.active_transfer_cancels.remove(&transfer_id);
                }
                AirDropAskDecision::Reject(reason_code)
            }
            Err(_) => {
                {
                    let mut state = core.state.lock().await;
                    state.airdrop_incoming_sessions.remove(&ask.session_id);
                }
                finalize_transfer_cancelled(
                    core,
                    &mut transfer,
                    ErrorCode::TransferCancelledLocal,
                    "AirDrop transfer cancelled locally",
                )
                .await;
                AirDropAskDecision::Reject(ErrorCode::TransferCancelledRemote)
            }
        }
    }

    async fn on_upload_finished(&self, session_id: &str, result: CoreResult<()>) {
        let core = &self.0;
        let (transfer_id, default_receive_dir) = {
            let mut state = core.state.lock().await;
            let tid = state.airdrop_incoming_sessions.remove(session_id);
            let recv_dir = state.settings.receive_directory.clone();
            (tid, recv_dir)
        };

        let Some(transfer_id) = transfer_id else {
            return;
        };

        let Some(mut transfer) = core.store.get_transfer(&transfer_id).await.ok().flatten() else {
            cleanup_transfer_staging_dirs(&transfer_id, &default_receive_dir, None);
            return;
        };

        cleanup_transfer_staging_dirs(
            &transfer_id,
            &default_receive_dir,
            transfer.receive_directory_applied.as_deref(),
        );

        if transfer.state.is_terminal() {
            let mut state = core.state.lock().await;
            state.pending_incoming_offers.remove(&transfer_id);
            state.active_transfer_cancels.remove(&transfer_id);
            return;
        }

        match result {
            Ok(()) => {
                let items = core
                    .store
                    .list_transfer_items(&transfer_id)
                    .await
                    .unwrap_or_default();
                let actual_total: u64 = items.iter().map(|it| it.size_bytes).sum();
                transfer.item_count = items.len() as u32;
                transfer.total_bytes = actual_total;
                transfer.transferred_bytes = actual_total;
                if transition_and_persist(core, &mut transfer, TransferState::Verifying, None, None)
                    .await
                {
                    finalize_transfer_completed(core, &mut transfer, &items).await;
                }
            }
            Err(err) => {
                if err.code == ErrorCode::TransferCancelledLocal {
                    finalize_transfer_cancelled(
                        core,
                        &mut transfer,
                        ErrorCode::TransferCancelledLocal,
                        "AirDrop transfer cancelled locally",
                    )
                    .await;
                } else if err.code == ErrorCode::TransferCancelledRemote {
                    finalize_transfer_cancelled(
                        core,
                        &mut transfer,
                        ErrorCode::TransferCancelledRemote,
                        "remote AirDrop peer cancelled transfer",
                    )
                    .await;
                } else if matches!(
                    err.code,
                    ErrorCode::TransferRejectedByUser | ErrorCode::TransferRejectedByPolicy
                ) {
                    finalize_transfer_rejected(core, &mut transfer, err.code).await;
                } else if err.code == ErrorCode::TimeoutOfferExpired {
                    finalize_transfer_expired(core, &mut transfer).await;
                } else {
                    finalize_transfer_failure(core, &mut transfer, err.code, Some(err.message))
                        .await;
                }
            }
        }
    }
}

struct OpenStagedFile {
    item_id: String,
    part_path: PathBuf,
    file: TokioFile,
    hasher: Sha256Hasher,
    written: u64,
    expected_size: u64,
}

struct EngineAirDropUploadSink {
    core: Arc<EngineCore>,
    transfer_id: String,
    receive_directory: String,
    conflict_policy: ConflictPolicy,
    total_bytes: u64,
    total_items: u32,
    dir_item_ids: HashMap<String, String>,
    file_expected: HashMap<String, AirDropExpectedFile>,
    expected_text_items: VecDeque<AirDropExpectedText>,
    open_files: HashMap<String, OpenStagedFile>,
    cancel_rx: watch::Receiver<bool>,
    cumulative_transferred: u64,
    completed_items: u32,
    started: Instant,
    last_progress: Instant,
    last_emitted_pct: u64,
}

impl EngineAirDropUploadSink {
    #[allow(clippy::too_many_arguments)]
    fn new(
        core: Arc<EngineCore>,
        transfer_id: String,
        receive_directory: String,
        conflict_policy: ConflictPolicy,
        total_bytes: u64,
        total_items: u32,
        dir_item_ids: HashMap<String, String>,
        file_expected: HashMap<String, AirDropExpectedFile>,
        expected_text_items: VecDeque<AirDropExpectedText>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Self {
        let now = Instant::now();
        Self {
            core,
            transfer_id,
            receive_directory,
            conflict_policy,
            total_bytes,
            total_items,
            dir_item_ids,
            file_expected,
            expected_text_items,
            open_files: HashMap::new(),
            cancel_rx,
            cumulative_transferred: 0,
            completed_items: 0,
            started: now,
            last_progress: now - PROGRESS_EMIT_INTERVAL,
            last_emitted_pct: 0,
        }
    }

    fn check_cancelled(&self) -> CoreResult<()> {
        if *self.cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "AirDrop transfer cancelled locally",
            ));
        }
        Ok(())
    }

    async fn emit_progress(&mut self, item_id: &str, force: bool) {
        let denom = self.total_bytes.max(self.cumulative_transferred);
        let pct = self
            .cumulative_transferred
            .saturating_mul(100)
            .checked_div(denom)
            .unwrap_or(100);
        let due = force
            || self.last_progress.elapsed() >= PROGRESS_EMIT_INTERVAL
            || pct >= self.last_emitted_pct.saturating_add(1);
        if !due {
            return;
        }
        self.last_progress = Instant::now();
        self.last_emitted_pct = pct;

        let elapsed = self.started.elapsed().as_secs_f64().max(0.001);
        let bps = (self.cumulative_transferred as f64 / elapsed) as u64;
        let now = current_timestamp_ms();

        let mut state = self.core.state.lock().await;
        state.events.broadcast(
            now,
            EventKind::TransferProgress,
            json!({
                "transfer_id": self.transfer_id,
                "current_item_id": item_id,
                "transferred_bytes": self.cumulative_transferred.min(denom),
                "total_bytes": denom,
                "completed_items": self.completed_items,
                "total_items": self.total_items.max(self.completed_items),
                "bytes_per_second": bps,
            }),
        );
    }
}

#[async_trait]
impl AirDropUploadSink for EngineAirDropUploadSink {
    async fn on_directory(&mut self, relative_path: &str) -> CoreResult<()> {
        self.check_cancelled()?;
        let sanitized = sanitize_relative_path(relative_path)?;
        let dir_path = create_confined_directory(Path::new(&self.receive_directory), &sanitized)?;
        let final_path = dir_path.display().to_string();

        let item_id = if let Some(existing_id) = self.dir_item_ids.remove(&sanitized) {
            let mut items = self
                .core
                .store
                .list_transfer_items(&self.transfer_id)
                .await?;
            for item in &mut items {
                if item.item_id == existing_id {
                    item.final_path = Some(final_path.clone());
                    item.conflict_resolution = Some(ConflictResolution::None);
                    self.core.store.upsert_transfer_item(item).await?;
                    break;
                }
            }
            existing_id
        } else {
            // External AirDrop senders may omit nested subdirectories in `/Ask`.
            let new_id = Uuid::new_v4().to_string();
            let name = sanitized
                .rsplit('/')
                .next()
                .unwrap_or(&sanitized)
                .to_string();
            let new_item = TransferItem {
                item_id: new_id.clone(),
                transfer_id: self.transfer_id.clone(),
                kind: ItemKind::Directory,
                name,
                relative_path: Some(sanitized),
                mime_type: Some("inode/directory".to_string()),
                size_bytes: 0,
                transferred_bytes: 0,
                sha256: None,
                inline_text: None,
                source_path: None,
                final_path: Some(final_path),
                conflict_resolution: Some(ConflictResolution::None),
                is_clipboard_snapshot: false,
                thumbnail: None,
            };
            self.core.store.upsert_transfer_item(&new_item).await?;
            self.total_items = self.total_items.saturating_add(1);
            new_id
        };

        self.completed_items = self.completed_items.saturating_add(1);
        self.emit_progress(&item_id, true).await;
        Ok(())
    }

    async fn on_file_start(&mut self, relative_path: &str, size_bytes: u64) -> CoreResult<()> {
        self.check_cancelled()?;
        let sanitized = sanitize_relative_path(relative_path)?;

        let item_id = if let Some(expected) = self.file_expected.remove(&sanitized) {
            if let Some(declared) = expected.declared_size {
                if size_bytes != declared {
                    return Err(CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        format!(
                            "AirDrop file '{}' size mismatch: /Ask declared {declared}, CPIO header has {size_bytes}",
                            sanitized
                        ),
                    ));
                }
            } else {
                // `/Ask` omitted `FileSize` (e.g. external Apple sender); reconcile size_bytes.
                self.total_bytes = self.total_bytes.saturating_add(size_bytes);
                let mut items = self
                    .core
                    .store
                    .list_transfer_items(&self.transfer_id)
                    .await?;
                for item in &mut items {
                    if item.item_id == expected.item_id {
                        item.size_bytes = size_bytes;
                        self.core.store.upsert_transfer_item(item).await?;
                        break;
                    }
                }
            }
            expected.item_id
        } else {
            // External AirDrop sender streamed a nested file whose parent folder was declared in `/Ask`.
            let new_id = Uuid::new_v4().to_string();
            let name = sanitized
                .rsplit('/')
                .next()
                .unwrap_or(&sanitized)
                .to_string();
            let new_item = TransferItem {
                item_id: new_id.clone(),
                transfer_id: self.transfer_id.clone(),
                kind: ItemKind::File,
                name,
                relative_path: Some(sanitized.clone()),
                mime_type: Some("application/octet-stream".to_string()),
                size_bytes,
                transferred_bytes: 0,
                sha256: None,
                inline_text: None,
                source_path: None,
                final_path: None,
                conflict_resolution: None,
                is_clipboard_snapshot: false,
                thumbnail: None,
            };
            self.core.store.upsert_transfer_item(&new_item).await?;
            self.total_bytes = self.total_bytes.saturating_add(size_bytes);
            self.total_items = self.total_items.saturating_add(1);
            new_id
        };

        let staging = StagingPaths::new(&self.receive_directory)?;
        let (part_path, std_file) =
            staging.prepare_part_file_handle(&self.transfer_id, &item_id)?;
        self.open_files.insert(
            sanitized,
            OpenStagedFile {
                item_id,
                part_path,
                file: TokioFile::from_std(std_file),
                hasher: Sha256Hasher::new(),
                written: 0,
                expected_size: size_bytes,
            },
        );
        Ok(())
    }

    async fn on_file_chunk(&mut self, relative_path: &str, chunk: &[u8]) -> CoreResult<()> {
        self.check_cancelled()?;
        let sanitized = sanitize_relative_path(relative_path)?;

        let item_id = {
            let open = self.open_files.get_mut(&sanitized).ok_or_else(|| {
                CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("AirDrop file chunk received before on_file_start for '{sanitized}'"),
                )
            })?;
            let next_written = open
                .written
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        "AirDrop chunk byte count overflow",
                    )
                })?;
            if next_written > open.expected_size {
                return Err(CoreError::new(
                    ErrorCode::IntegritySizeMismatch,
                    format!(
                        "AirDrop file '{}' exceeded declared size {}",
                        sanitized, open.expected_size
                    ),
                ));
            }
            open.file.write_all(chunk).await.map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed writing AirDrop staged file: {err}"),
                )
            })?;
            open.hasher.update(chunk);
            open.written = next_written;
            open.item_id.clone()
        };

        self.cumulative_transferred = self
            .cumulative_transferred
            .saturating_add(chunk.len() as u64);
        self.emit_progress(&item_id, false).await;
        Ok(())
    }

    async fn on_file_complete(&mut self, relative_path: &str) -> CoreResult<()> {
        self.check_cancelled()?;
        let sanitized = sanitize_relative_path(relative_path)?;

        let mut open = self.open_files.remove(&sanitized).ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("AirDrop on_file_complete for unopened file '{sanitized}'"),
            )
        })?;

        open.file.flush().await.map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed flushing AirDrop staged file: {err}"),
            )
        })?;
        drop(open.file);

        if open.written != open.expected_size {
            return Err(CoreError::new(
                ErrorCode::IntegritySizeMismatch,
                format!(
                    "AirDrop file '{}' size mismatch: expected {}, got {}",
                    sanitized, open.expected_size, open.written
                ),
            ));
        }

        let actual_sha = open.hasher.finalize_hex();

        // Atomic same-volume commit enforcing path confinement, symlink rejection & ConflictPolicy.
        let (final_path, resolution) = match StagingPaths::commit_atomic_with_resolution(
            &open.part_path,
            &self.receive_directory,
            &sanitized,
            self.conflict_policy,
        ) {
            Ok(committed) => (
                Some(committed.final_path.display().to_string()),
                committed.resolution,
            ),
            Err(err) if err.code == ErrorCode::StorageConflictSkipped => {
                (None, ConflictResolution::Skipped)
            }
            Err(err) => return Err(err),
        };

        let mut items = self
            .core
            .store
            .list_transfer_items(&self.transfer_id)
            .await?;
        for item in &mut items {
            if item.item_id == open.item_id {
                item.sha256 = Some(actual_sha.clone());
                item.transferred_bytes = open.written;
                item.final_path = final_path.clone();
                item.conflict_resolution = Some(resolution);
                self.core.store.upsert_transfer_item(item).await?;
                break;
            }
        }

        self.completed_items = self.completed_items.saturating_add(1);
        self.emit_progress(&open.item_id, true).await;
        Ok(())
    }

    async fn on_text_item(&mut self, name: &str, kind: ItemKind, text: String) -> CoreResult<()> {
        self.check_cancelled()?;
        if !matches!(kind, ItemKind::Text | ItemKind::Link) {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!("unsupported AirDrop inline item kind '{kind}'"),
            ));
        }
        if text.len() > MAX_INLINE_TEXT_BYTES {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                format!(
                    "AirDrop inline {} payload ({} bytes) exceeds limit {}",
                    kind,
                    text.len(),
                    MAX_INLINE_TEXT_BYTES
                ),
            ));
        }

        let text_len = text.len() as u64;
        let actual_sha = sha256_hex(text.as_bytes());

        let matched = self
            .expected_text_items
            .iter()
            .position(|e| e.kind == kind && e.name == name)
            .or_else(|| self.expected_text_items.iter().position(|e| e.kind == kind))
            .and_then(|idx| self.expected_text_items.remove(idx));

        let item_id = if let Some(expected) = matched {
            let mut items = self
                .core
                .store
                .list_transfer_items(&self.transfer_id)
                .await?;
            for item in &mut items {
                if item.item_id == expected.item_id {
                    item.inline_text = Some(text.clone());
                    item.sha256 = Some(actual_sha.clone());
                    item.size_bytes = text_len;
                    item.transferred_bytes = text_len;
                    self.core.store.upsert_transfer_item(item).await?;
                    break;
                }
            }
            expected.item_id
        } else {
            let new_id = Uuid::new_v4().to_string();
            let item_name = if name.trim().is_empty() {
                if kind == ItemKind::Link {
                    "link".to_string()
                } else {
                    "text".to_string()
                }
            } else {
                name.to_string()
            };
            let new_item = TransferItem {
                item_id: new_id.clone(),
                transfer_id: self.transfer_id.clone(),
                kind,
                name: item_name,
                relative_path: None,
                mime_type: Some(if kind == ItemKind::Link {
                    "text/uri-list".to_string()
                } else {
                    "text/plain".to_string()
                }),
                size_bytes: text_len,
                transferred_bytes: text_len,
                sha256: Some(actual_sha),
                inline_text: Some(text),
                source_path: None,
                final_path: None,
                conflict_resolution: None,
                is_clipboard_snapshot: false,
                thumbnail: None,
            };
            self.core.store.upsert_transfer_item(&new_item).await?;
            self.total_bytes = self.total_bytes.saturating_add(text_len);
            self.total_items = self.total_items.saturating_add(1);
            new_id
        };

        self.cumulative_transferred = self.cumulative_transferred.saturating_add(text_len);
        self.completed_items = self.completed_items.saturating_add(1);
        self.emit_progress(&item_id, true).await;
        Ok(())
    }

    async fn on_cancel(&mut self) {
        self.open_files.clear();
        let default_dir = {
            let state = self.core.state.lock().await;
            state.settings.receive_directory.clone()
        };
        cleanup_transfer_staging_dirs(
            &self.transfer_id,
            &default_dir,
            Some(&self.receive_directory),
        );
    }
}

fn sanitize_airdrop_path(raw: &str, is_dir: bool) -> CoreResult<String> {
    let stripped = raw.strip_prefix("./").unwrap_or(raw);
    let trimmed =
        if is_dir && stripped.len() > 1 && stripped.ends_with('/') && !stripped.ends_with("//") {
            &stripped[..stripped.len() - 1]
        } else {
            stripped
        };
    sanitize_relative_path(trimmed)
}

fn build_transient_airdrop_device(ask: &AirDropIncomingAsk, now: TimestampMs) -> Device {
    let device_kind = infer_device_kind_from_model(&ask.sender_model);
    let ep = DeviceEndpoint {
        protocol: ProtocolKind::Airdrop,
        protocol_peer_id: ask.sender_id.clone(),
        available_channels: vec![ChannelKind::LanDirect],
        address_hint: Some(ask.peer_addr.to_string()),
        verification_hint: None,
        last_seen_at: now,
    };
    Device {
        device_id: format!("airdrop:{}", ask.sender_id),
        display_name: ask.sender_name.clone(),
        device_kind,
        endpoints: vec![ep],
        preferred_protocol: ProtocolKind::Airdrop,
        supported_protocols: vec![ProtocolKind::Airdrop],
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
