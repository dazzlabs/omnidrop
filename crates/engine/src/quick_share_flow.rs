//! Live Quick Share LAN interoperability runtime orchestration for [`EngineCore`]
//! (`specs/adapters.md` §5.2, `specs/protocol.md` §2–§3 & §4.2).

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dazzdrop_adapters::quick_share::{
    generate_endpoint_id, QuickShareAcceptDecision, QuickShareClient, QuickShareDiscoveryEvent,
    QuickShareIncomingOffer, QuickShareLocalInfo, QuickShareMdnsDiscovery, QuickShareOutgoingItem,
    QuickSharePayloadSink, QuickSharePeer, QuickShareProgress, QuickShareServer,
    QuickShareServerHandler, DEFAULT_QS_HANDSHAKE_TIMEOUT, DEFAULT_QS_IO_TIMEOUT,
    MAX_QS_MANIFEST_ITEMS,
};
use dazzdrop_core::{
    sanitize_relative_path, validate_outgoing_route, AutoAcceptPolicy, ChannelKind, ConflictPolicy,
    ConflictResolution, CoreError, CoreResult, Device, DeviceEndpoint, ErrorCode, ItemKind,
    LocalIdentity, ProtocolAdapterCapabilities, ProtocolKind, TimestampMs, Transfer,
    TransferDirection, TransferItem, TransferState, TrustLevel,
};
use dazzdrop_protocol::{sha256_hex, EventKind, Sha256Hasher};
use dazzdrop_storage::{StagingPaths, StateStore};
use dazzdrop_transport::TransferProgressTick;
use serde_json::{json, Value};
use tokio::fs::File as TokioFile;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::current_timestamp_ms;
use crate::hosted::{
    cleanup_transfer_staging_dirs, transfer_state_changed_payload, EngineCore, TransferOwnership,
};
use crate::lan_flow::{
    expand_and_validate_outgoing_items, finalize_transfer_cancelled, finalize_transfer_completed,
    finalize_transfer_expired, finalize_transfer_failure, finalize_transfer_rejected,
    is_mdns_disabled_by_env, recompute_devices_and_emit, resolve_probe_socket_addr,
    select_stable_lan_ip, spawn_progress_emitter, transition_and_persist, wait_for_flag,
    IncomingOfferDecision, PendingIncomingOffer, ProgressSignal, MDNS_REANNOUNCE_INTERVAL,
};

const STREAM_HASH_CHUNK_BYTES: usize = 64 * 1024;
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(150);

/// Metadata snapshot of the currently bound Quick Share LAN server.
#[derive(Debug, Clone)]
pub(crate) struct QuickShareRuntimeMeta {
    pub(crate) listen_addr: SocketAddr,
    pub(crate) endpoint_id: String,
}

/// Active Quick Share LAN server + optional mDNS discovery resources.
pub(crate) struct QuickShareRuntimeHandle {
    pub(crate) server: QuickShareServer,
    pub(crate) discovery: Option<Arc<QuickShareMdnsDiscovery>>,
    pub(crate) discovery_task: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for QuickShareRuntimeHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuickShareRuntimeHandle")
            .field("local_addr", &self.server.local_addr())
            .field("discovery_active", &self.discovery.is_some())
            .finish()
    }
}

// -----------------------------------------------------------------------------
// Environment & Lifecycle Management
// -----------------------------------------------------------------------------

pub(crate) fn resolve_quick_share_bind_addr() -> CoreResult<SocketAddr> {
    match std::env::var("DAZZDROP_QUICKSHARE_BIND") {
        Ok(raw) if !raw.trim().is_empty() => raw.trim().parse::<SocketAddr>().map_err(|err| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid DAZZDROP_QUICKSHARE_BIND '{}': {err}", raw.trim()),
            )
        }),
        _ => Ok(SocketAddr::from(([0, 0, 0, 0], 0))),
    }
}

pub(crate) fn build_local_info(
    identity: &LocalIdentity,
    meta: Option<&QuickShareRuntimeMeta>,
) -> QuickShareLocalInfo {
    let endpoint_id = meta
        .map(|m| m.endpoint_id.clone())
        .unwrap_or_else(generate_endpoint_id);
    QuickShareLocalInfo {
        endpoint_id,
        display_name: identity.display_name.clone(),
        device_kind: identity.device_kind,
    }
}

/// Starts the Quick Share TCP server and optional `_FC9F5ED42C8A._tcp.local.`
/// mDNS discovery if not already running.
pub(crate) async fn start_quick_share_runtime(core: &Arc<EngineCore>) -> CoreResult<()> {
    let mut handle_guard = core.quick_share_runtime.lock().await;
    if handle_guard.is_some() {
        return Ok(());
    }

    let bind_addr = resolve_quick_share_bind_addr()?;
    let endpoint_id = generate_endpoint_id();
    let handler: Arc<dyn QuickShareServerHandler> =
        Arc::new(EngineQuickShareHandler(Arc::clone(core)));

    let server = QuickShareServer::bind(bind_addr, handler).await?;
    let listen_addr = server.local_addr();

    let meta = QuickShareRuntimeMeta {
        listen_addr,
        endpoint_id: endpoint_id.clone(),
    };
    if let Ok(mut meta_guard) = core.quick_share_meta.write() {
        *meta_guard = Some(meta);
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
        match QuickShareMdnsDiscovery::start(
            endpoint_id,
            identity.display_name,
            identity.device_kind,
            listen_addr.port(),
            discoverable && discovery_active,
        ) {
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
                                    QuickShareDiscoveryEvent::PeerDiscovered(peer) => {
                                        upsert_quick_share_peer(&core_clone, peer).await;
                                    }
                                    QuickShareDiscoveryEvent::PeerLost { endpoint_id } => {
                                        remove_quick_share_peer(&core_clone, &endpoint_id).await;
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
                                        state.adapters.get(ProtocolKind::QuickShare).state().enabled,
                                        state.shutting_down,
                                    )
                                };
                                if shutting_down {
                                    break;
                                }
                                if discoverable && discovery_active && enabled {
                                    sync_quick_share_advertisement(&core_clone, &identity, true, true).await;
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

    *handle_guard = Some(QuickShareRuntimeHandle {
        server,
        discovery,
        discovery_task,
    });

    Ok(())
}

/// Stops the Quick Share server & mDNS discovery, clears incoming session
/// mappings, and prunes all `quick_share` endpoints from the live device registry.
pub(crate) async fn stop_quick_share_runtime(core: &Arc<EngineCore>) {
    let handle = {
        let mut guard = core.quick_share_runtime.lock().await;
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

    if let Ok(mut meta_guard) = core.quick_share_meta.write() {
        *meta_guard = None;
    }

    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    state.quick_share_incoming_sessions.clear();
    let prev_len = state.discovered_observations.len();
    state
        .discovered_observations
        .retain(|(proto, _), _| *proto != ProtocolKind::QuickShare);
    if state.discovered_observations.len() != prev_len {
        recompute_devices_and_emit(&mut state, now, "goodbye");
    }
}

/// Synchronizes Quick Share mDNS advertisement with `LocalIdentity`,
/// `ReceiveSettings.discoverable`, and `discovery_active`.
pub(crate) async fn sync_quick_share_advertisement(
    core: &EngineCore,
    identity: &LocalIdentity,
    discoverable: bool,
    discovery_active: bool,
) {
    let port = core
        .quick_share_meta
        .read()
        .ok()
        .and_then(|g| g.as_ref().map(|m| m.listen_addr.port()));
    let guard = core.quick_share_runtime.lock().await;
    if let Some(ref handle) = *guard {
        if let Some(ref disc) = handle.discovery {
            if discoverable && discovery_active {
                if let Some(port) = port {
                    let _ = disc.advertise(&identity.display_name, identity.device_kind, port);
                }
            } else {
                let _ = disc.unadvertise();
            }
        }
    }
}

/// Actively flushes cached Quick Share mDNS browse state and issues a fresh
/// unsuppressed `PTR` query. Returns `true` if Quick Share mDNS refreshed.
pub(crate) async fn refresh_quick_share_discovery(core: &EngineCore) -> bool {
    let disc = {
        let guard = core.quick_share_runtime.lock().await;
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

async fn upsert_quick_share_peer(core: &EngineCore, mut peer: QuickSharePeer) -> Option<Device> {
    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    if state.shutting_down || !state.discovery_active {
        return None;
    }
    if !state.adapters.get(ProtocolKind::QuickShare).state().enabled {
        return None;
    }

    // Ignore our own endpoint_id if looped back.
    if let Ok(meta_guard) = core.quick_share_meta.read() {
        if let Some(ref meta) = *meta_guard {
            if peer.endpoint_id == meta.endpoint_id {
                return None;
            }
        }
    }

    let peer_id = peer.endpoint_id.clone();
    let existing_hint = state
        .discovered_observations
        .get(&(ProtocolKind::QuickShare, peer_id.clone()))
        .and_then(|obs| obs.endpoint.address_hint.as_deref());
    peer.ip = select_stable_lan_ip(existing_hint, peer.ip, peer.port);
    let obs = peer.to_discovered_endpoint();
    state
        .discovered_observations
        .insert((ProtocolKind::QuickShare, peer_id.clone()), obs);
    recompute_devices_and_emit(&mut state, now, "goodbye");

    state
        .devices
        .values()
        .find(|d| {
            d.endpoints
                .iter()
                .any(|ep| ep.protocol == ProtocolKind::QuickShare && ep.protocol_peer_id == peer_id)
        })
        .cloned()
}

async fn remove_quick_share_peer(core: &EngineCore, endpoint_id: &str) {
    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return;
    }
    if state
        .discovered_observations
        .remove(&(ProtocolKind::QuickShare, endpoint_id.to_string()))
        .is_some()
    {
        recompute_devices_and_emit(&mut state, now, "goodbye");
    }
}

/// Helper for `transfer.cancel` / `detach` to clean up any active incoming
/// Quick Share session mapping for `transfer_id`.
pub(crate) fn remove_incoming_session_by_transfer_id(
    sessions: &mut HashMap<String, String>,
    transfer_id: &str,
) {
    sessions.retain(|_, tid| tid != transfer_id);
}

// -----------------------------------------------------------------------------
// discovery.probe_endpoint (Quick Share)
// -----------------------------------------------------------------------------

pub(crate) async fn probe_quick_share_endpoint(
    core: &EngineCore,
    endpoint: Option<String>,
    host: Option<String>,
    port: Option<u16>,
) -> CoreResult<Device> {
    let (identity, qs_enabled) = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        (
            state.identity.clone(),
            state.adapters.get(ProtocolKind::QuickShare).state().enabled,
        )
    };

    if !qs_enabled {
        return Err(CoreError::new(
            ErrorCode::AdapterDisabledByUser,
            "protocol adapter 'quick_share' is disabled by user",
        ));
    }

    let (addr, _) = resolve_probe_socket_addr(endpoint, host, port).await?;
    let meta = core.quick_share_meta.read().ok().and_then(|g| g.clone());
    let local_info = build_local_info(&identity, meta.as_ref());

    let peer = QuickShareClient::new()
        .probe_endpoint(addr, local_info, DEFAULT_QS_HANDSHAKE_TIMEOUT)
        .await?;

    let now = current_timestamp_ms();
    let peer_ep_id = peer.endpoint_id.clone();
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return Err(CoreError::new(
            ErrorCode::RuntimeOwnerShuttingDown,
            "runtime owner is shutting down",
        ));
    }
    if !state.adapters.get(ProtocolKind::QuickShare).state().enabled {
        return Err(CoreError::new(
            ErrorCode::AdapterDisabledByUser,
            "protocol adapter 'quick_share' is disabled by user",
        ));
    }

    state.discovered_observations.insert(
        (ProtocolKind::QuickShare, peer_ep_id.clone()),
        peer.to_discovered_endpoint(),
    );
    recompute_devices_and_emit(&mut state, now, "goodbye");

    state
        .devices
        .values()
        .find(|d| {
            d.endpoints.iter().any(|ep| {
                ep.protocol == ProtocolKind::QuickShare && ep.protocol_peer_id == peer_ep_id
            })
        })
        .cloned()
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::InternalError,
                "probed Quick Share device missing from aggregated device table",
            )
        })
}

// -----------------------------------------------------------------------------
// Outgoing Quick Share Transfer
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_outgoing_quick_share_transfer(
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
            state.adapters.get(ProtocolKind::QuickShare).state(),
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
            "proximity_direct channel is not available in Quick Share LAN mode",
        ));
    }

    let caps = ProtocolAdapterCapabilities::for_protocol(ProtocolKind::QuickShare);
    for item in &raw_items {
        if !caps.supports_item_kind(item.kind) || item.kind == ItemKind::Directory {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!(
                    "protocol 'quick_share' does not support outgoing '{}' items",
                    item.kind
                ),
            ));
        }
    }

    // 2. Validate source files / inline payloads without modifying draft on error.
    let validated_items = expand_and_validate_outgoing_items(&transfer.transfer_id, &raw_items)?;
    for item in &validated_items {
        if !caps.supports_item_kind(item.kind) || item.kind == ItemKind::Directory {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!(
                    "protocol 'quick_share' does not support outgoing '{}' items",
                    item.kind
                ),
            ));
        }
    }

    let total_bytes: u64 = validated_items
        .iter()
        .try_fold(0u64, |acc, item| acc.checked_add(item.size_bytes))
        .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "transfer total_bytes overflow"))?;

    // 3. Resolve peer Quick Share LAN endpoint address.
    let qs_dev_ep = device
        .endpoints
        .iter()
        .find(|ep| ep.protocol == ProtocolKind::QuickShare)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!(
                    "peer '{}' does not expose a quick_share endpoint",
                    device.device_id
                ),
            )
        })?;
    let hint = qs_dev_ep.address_hint.clone().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ChannelUnavailable,
            format!(
                "peer '{}' has no reachable quick_share address hint",
                device.device_id
            ),
        )
    })?;
    let (peer_addr, _) = resolve_probe_socket_addr(Some(hint), None, None).await?;

    // 4. Construct outgoing QuickShareOutgoingItem descriptors.
    let mut outgoing_items = Vec::with_capacity(validated_items.len());
    for item in &validated_items {
        match item.kind {
            ItemKind::File => {
                let src = item.source_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::StorageItemNotFound,
                        "file item missing source_path",
                    )
                })?;
                let raw_name = item
                    .relative_path
                    .as_deref()
                    .and_then(|rel| rel.rsplit('/').next())
                    .unwrap_or(&item.name);
                let safe_name = sanitize_relative_path(raw_name)?;
                if safe_name.contains('/') {
                    return Err(CoreError::new(
                        ErrorCode::AdapterCapabilityUnsupported,
                        "Quick Share only supports flat file names",
                    ));
                }
                let mime = item
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".to_string());
                outgoing_items.push(QuickShareOutgoingItem::file_from_path(
                    item.item_id.clone(),
                    safe_name,
                    mime,
                    item.size_bytes,
                    PathBuf::from(src),
                ));
            }
            ItemKind::Text => {
                let text = item.inline_text.clone().unwrap_or_default();
                outgoing_items.push(QuickShareOutgoingItem::text(
                    item.item_id.clone(),
                    item.name.clone(),
                    text,
                ));
            }
            ItemKind::Link => {
                let url = item.inline_text.clone().unwrap_or_default();
                outgoing_items.push(QuickShareOutgoingItem::link(
                    item.item_id.clone(),
                    item.name.clone(),
                    url,
                ));
            }
            ItemKind::Directory => {
                return Err(CoreError::new(
                    ErrorCode::AdapterCapabilityUnsupported,
                    "protocol 'quick_share' does not support outgoing directory items",
                ));
            }
        }
    }

    // 5. Transition Draft -> Offering, persist, register ownership/cancel, spawn driver.
    let now = current_timestamp_ms();
    let offer_timeout = Duration::from_secs(u64::from(offer_timeout_secs.max(1)));
    let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);
    let prev_state = transfer.state;
    transfer.protocol = Some(ProtocolKind::QuickShare);
    transfer.channel = Some(ChannelKind::LanDirect);
    transfer.peer_device_id = Some(device.device_id.clone());
    transfer.peer_display_name = Some(device.display_name.clone());
    transfer.verification_code = None;
    transfer.item_count = validated_items.len() as u32;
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

    let meta = core.quick_share_meta.read().ok().and_then(|g| g.clone());
    let local_info = build_local_info(&identity, meta.as_ref());

    let returned_transfer = transfer.clone();
    let returned_items = validated_items.clone();

    tokio::spawn(run_outgoing_quick_share_transfer(
        Arc::clone(core),
        transfer,
        validated_items,
        peer_addr,
        local_info,
        outgoing_items,
        cancel_rx,
        offer_timeout,
    ));

    Ok((returned_transfer, returned_items))
}

enum OutgoingQsEvent {
    PinDerived(String),
    Progress(QuickShareProgress),
}

#[allow(clippy::too_many_arguments)]
async fn run_outgoing_quick_share_transfer(
    core: Arc<EngineCore>,
    mut transfer: Transfer,
    mut items: Vec<TransferItem>,
    peer_addr: SocketAddr,
    local_info: QuickShareLocalInfo,
    outgoing_items: Vec<QuickShareOutgoingItem>,
    cancel_rx: watch::Receiver<bool>,
    offer_timeout: Duration,
) {
    let transfer_id = transfer.transfer_id.clone();
    let total_bytes = transfer.total_bytes;
    let total_items = items.len() as u32;

    // Give the peer slightly longer than offer_timeout so the receiver's
    // `offer_timeout_seconds` expiry triggers cleanly when applicable.
    let io_timeout = offer_timeout
        .saturating_add(Duration::from_secs(5))
        .max(DEFAULT_QS_IO_TIMEOUT.min(offer_timeout.saturating_add(Duration::from_secs(5))));
    let client = QuickShareClient::with_timeouts(DEFAULT_QS_HANDSHAKE_TIMEOUT, io_timeout);

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<OutgoingQsEvent>();
    let (progress_tx, progress_handle) =
        spawn_progress_emitter(Arc::clone(&core), transfer_id.clone(), total_items);

    // Sequential driver task preserves strict ordering:
    // Offering -> WaitingAcceptance (with volatile verification_code) -> Transferring (clears code) -> progress.
    let core_for_driver = Arc::clone(&core);
    let mut driver_transfer = transfer.clone();
    let driver_task = tokio::spawn(async move {
        let mut per_item_transferred: HashMap<String, u64> = HashMap::new();
        let mut completed_item_ids: HashSet<String> = HashSet::new();

        while let Some(ev) = ev_rx.recv().await {
            match ev {
                OutgoingQsEvent::PinDerived(pin_code) => {
                    transition_waiting_acceptance_with_pin(
                        &core_for_driver,
                        &mut driver_transfer,
                        pin_code,
                    )
                    .await;
                }
                OutgoingQsEvent::Progress(prog) => {
                    if driver_transfer.state == TransferState::Offering {
                        // Defensive: ensure third-party transfers never skip WaitingAcceptance.
                        let _ = transition_and_persist(
                            &core_for_driver,
                            &mut driver_transfer,
                            TransferState::WaitingAcceptance,
                            None,
                            None,
                        )
                        .await;
                    }
                    if driver_transfer.state == TransferState::WaitingAcceptance {
                        {
                            let mut state = core_for_driver.state.lock().await;
                            state
                                .volatile_verification_codes
                                .remove(&driver_transfer.transfer_id);
                        }
                        driver_transfer.verification_code = None;
                        let _ = transition_and_persist(
                            &core_for_driver,
                            &mut driver_transfer,
                            TransferState::Transferring,
                            None,
                            None,
                        )
                        .await;
                    }

                    per_item_transferred.insert(prog.item_id.clone(), prog.bytes_transferred);
                    let item_done = prog.bytes_transferred >= prog.total_bytes;
                    let newly_done = item_done && completed_item_ids.insert(prog.item_id.clone());
                    let sum_transferred: u64 = per_item_transferred.values().copied().sum();
                    let completed_items = completed_item_ids.len() as u32;

                    let _ = progress_tx.send(ProgressSignal {
                        tick: TransferProgressTick {
                            transfer_id: driver_transfer.transfer_id.clone(),
                            item_id: prog.item_id,
                            bytes_transferred: sum_transferred.min(total_bytes),
                            total_bytes,
                        },
                        completed_items,
                        force_flush: newly_done,
                    });
                }
            }
        }

        drop(progress_tx);
        let _ = progress_handle.await;
        driver_transfer
    });

    let pin_tx = ev_tx.clone();
    let prog_tx = ev_tx;

    let send_res = client
        .send_transfer(
            peer_addr,
            local_info,
            outgoing_items,
            cancel_rx.clone(),
            move |pin| {
                let _ = pin_tx.send(OutgoingQsEvent::PinDerived(pin));
            },
            move |prog| {
                let _ = prog_tx.send(OutgoingQsEvent::Progress(prog));
            },
        )
        .await;

    // Wait for all queued PinDerived & Progress events to flush in exact order.
    if let Ok(updated) = driver_task.await {
        transfer = updated;
    }

    match send_res {
        Ok(()) => {
            // Ensure we have left WaitingAcceptance and cleared any volatile PIN.
            if transfer.state == TransferState::Offering {
                let _ = transition_and_persist(
                    &core,
                    &mut transfer,
                    TransferState::WaitingAcceptance,
                    None,
                    None,
                )
                .await;
            }
            if transfer.state == TransferState::WaitingAcceptance {
                {
                    let mut state = core.state.lock().await;
                    state.volatile_verification_codes.remove(&transfer_id);
                }
                transfer.verification_code = None;
                if !transition_and_persist(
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
            }

            // Populate completed byte counts & digests on outgoing items.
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
                    "Quick Share transfer cancelled locally",
                )
                .await;
            } else if err.code == ErrorCode::TransferCancelledRemote {
                finalize_transfer_cancelled(
                    &core,
                    &mut transfer,
                    ErrorCode::TransferCancelledRemote,
                    "remote Quick Share peer cancelled transfer",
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

/// Transitions an outgoing Quick Share transfer `Offering -> WaitingAcceptance`,
/// keeping `verification_code` strictly in volatile memory (NEVER written to SQLite)
/// while emitting `transfer.state_changed` carrying `verification_code`.
async fn transition_waiting_acceptance_with_pin(
    core: &EngineCore,
    transfer: &mut Transfer,
    pin_code: String,
) {
    let mut state = core.state.lock().await;
    if let Ok(Some(current)) = core.store.get_transfer(&transfer.transfer_id).await {
        if current.state.is_terminal() {
            *transfer = current;
            return;
        }
        transfer.state = current.state;
        transfer.started_at = current.started_at;
    }

    let prev = transfer.state;
    let now = current_timestamp_ms();
    if TransferState::transition_at(transfer, TransferState::WaitingAcceptance, None, now).is_err()
    {
        return;
    }

    // Persist with `verification_code = None` (volatile PIN is never written to db.sqlite3).
    transfer.verification_code = None;
    let _ = core.store.save_transfer(transfer).await;
    state
        .volatile_verification_codes
        .insert(transfer.transfer_id.clone(), pin_code.clone());

    let mut event_transfer = transfer.clone();
    event_transfer.verification_code = Some(pin_code);
    state.events.broadcast(
        now,
        EventKind::TransferStateChanged,
        transfer_state_changed_payload(&event_transfer, Some(prev)),
    );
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
// Incoming Quick Share Server Handler & Streaming Payload Sink
// -----------------------------------------------------------------------------

struct EngineQuickShareHandler(Arc<EngineCore>);

#[derive(Debug, Clone)]
struct QuickShareExpectedItemMeta {
    item_id: String,
    kind: ItemKind,
    sanitized_rel_path: Option<String>,
    expected_size: u64,
}

#[async_trait]
impl QuickShareServerHandler for EngineQuickShareHandler {
    async fn local_info(&self) -> QuickShareLocalInfo {
        let identity = {
            let state = self.0.state.lock().await;
            state.identity.clone()
        };
        let meta = self.0.quick_share_meta.read().ok().and_then(|g| g.clone());
        build_local_info(&identity, meta.as_ref())
    }

    async fn on_incoming_offer(&self, offer: QuickShareIncomingOffer) -> QuickShareAcceptDecision {
        let core = &self.0;

        // 1. Check shutdown state, adapter enabled, and AutoAcceptPolicy::NeverReceive
        //    BEFORE creating any Transfer record.
        let offer_timeout_secs = {
            let state = core.state.lock().await;
            if state.shutting_down {
                return QuickShareAcceptDecision::Reject(ErrorCode::RuntimeOwnerShuttingDown);
            }
            if !state.adapters.get(ProtocolKind::QuickShare).state().enabled {
                return QuickShareAcceptDecision::Reject(ErrorCode::AdapterDisabledByUser);
            }
            if state.settings.auto_accept_policy == AutoAcceptPolicy::NeverReceive {
                return QuickShareAcceptDecision::Reject(ErrorCode::TransferRejectedByPolicy);
            }
            state.settings.offer_timeout_seconds
        };

        // 2. Validate manifest items and every filename via `sanitize_relative_path`.
        if offer.items.is_empty() {
            return QuickShareAcceptDecision::Reject(ErrorCode::InvalidArgument);
        }
        if offer.items.len() > MAX_QS_MANIFEST_ITEMS {
            return QuickShareAcceptDecision::Reject(ErrorCode::ManifestLimitExceeded);
        }

        let transfer_id = Uuid::new_v4().to_string();
        let now = current_timestamp_ms();
        let offer_timeout = Duration::from_secs(u64::from(offer_timeout_secs.max(1)));
        let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);

        let mut items: Vec<TransferItem> = Vec::with_capacity(offer.items.len());
        let mut expected_meta: HashMap<i64, QuickShareExpectedItemMeta> =
            HashMap::with_capacity(offer.items.len());
        let mut total_bytes: u64 = 0;

        for offer_item in &offer.items {
            total_bytes = match total_bytes.checked_add(offer_item.size_bytes) {
                Some(sum) => sum,
                None => return QuickShareAcceptDecision::Reject(ErrorCode::IntegritySizeMismatch),
            };

            let safe_item_id = match sanitize_relative_path(&offer_item.item_id) {
                Ok(id) if !id.contains('/') => id,
                Ok(_) => return QuickShareAcceptDecision::Reject(ErrorCode::PathTraversalRejected),
                Err(err) => return QuickShareAcceptDecision::Reject(err.code),
            };

            match offer_item.kind {
                ItemKind::File => {
                    let sanitized_rel = match sanitize_relative_path(&offer_item.name) {
                        Ok(rel) => rel,
                        Err(err) => return QuickShareAcceptDecision::Reject(err.code),
                    };
                    if sanitized_rel.contains('/') {
                        return QuickShareAcceptDecision::Reject(
                            ErrorCode::AdapterCapabilityUnsupported,
                        );
                    }
                    expected_meta.insert(
                        offer_item.payload_id,
                        QuickShareExpectedItemMeta {
                            item_id: safe_item_id.clone(),
                            kind: ItemKind::File,
                            sanitized_rel_path: Some(sanitized_rel.clone()),
                            expected_size: offer_item.size_bytes,
                        },
                    );
                    items.push(TransferItem {
                        item_id: safe_item_id,
                        transfer_id: transfer_id.clone(),
                        kind: ItemKind::File,
                        name: sanitized_rel.clone(),
                        relative_path: Some(sanitized_rel),
                        mime_type: Some(offer_item.mime_type.clone()),
                        size_bytes: offer_item.size_bytes,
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
                ItemKind::Text | ItemKind::Link => {
                    expected_meta.insert(
                        offer_item.payload_id,
                        QuickShareExpectedItemMeta {
                            item_id: safe_item_id.clone(),
                            kind: offer_item.kind,
                            sanitized_rel_path: None,
                            expected_size: offer_item.size_bytes,
                        },
                    );
                    items.push(TransferItem {
                        item_id: safe_item_id,
                        transfer_id: transfer_id.clone(),
                        kind: offer_item.kind,
                        name: offer_item.name.clone(),
                        relative_path: None,
                        mime_type: Some(offer_item.mime_type.clone()),
                        size_bytes: offer_item.size_bytes,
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
                ItemKind::Directory => {
                    return QuickShareAcceptDecision::Reject(
                        ErrorCode::AdapterCapabilityUnsupported,
                    );
                }
            }
        }

        let peer_device_id = format!("quick_share:{}", offer.peer_endpoint_id);
        let peer_device = build_transient_quick_share_device(&offer, now);

        // 3. MANDATORY CONFIRMATION: ALWAYS create `WaitingAcceptance` with volatile
        //    memory-only `verification_code` (NEVER auto-accepting even under `TrustedOnly`,
        //    NEVER persisting `verification_code` to `db.sqlite3`!).
        let mut transfer = Transfer {
            transfer_id: transfer_id.clone(),
            direction: TransferDirection::Incoming,
            state: TransferState::WaitingAcceptance,
            protocol: Some(ProtocolKind::QuickShare),
            target_protocol: None,
            peer_device_id: Some(peer_device_id),
            peer_display_name: Some(offer.peer_display_name.clone()),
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
                return QuickShareAcceptDecision::Reject(ErrorCode::RuntimeOwnerShuttingDown);
            }
            if !state.adapters.get(ProtocolKind::QuickShare).state().enabled {
                return QuickShareAcceptDecision::Reject(ErrorCode::AdapterDisabledByUser);
            }
            if state.settings.auto_accept_policy == AutoAcceptPolicy::NeverReceive {
                return QuickShareAcceptDecision::Reject(ErrorCode::TransferRejectedByPolicy);
            }

            if core
                .store
                .save_transfer_with_items(&transfer, &items)
                .is_err()
            {
                return QuickShareAcceptDecision::Reject(ErrorCode::StorageIoError);
            }
            state
                .volatile_verification_codes
                .insert(transfer_id.clone(), offer.verification_code.clone());
            state
                .pending_incoming_offers
                .insert(transfer_id.clone(), PendingIncomingOffer { decision_tx });
            state
                .active_transfer_cancels
                .insert(transfer_id.clone(), cancel_tx);
            state
                .quick_share_incoming_sessions
                .insert(offer.session_id.clone(), transfer_id.clone());

            let mut event_transfer = transfer.clone();
            event_transfer.verification_code = Some(offer.verification_code.clone());
            let transfer_val = transfer_with_items_value(&event_transfer, &items);

            state.events.broadcast(
                now,
                EventKind::TransferOfferReceived,
                json!({
                    "transfer": transfer_val,
                    "protocol": ProtocolKind::QuickShare,
                    "peer_device": peer_device,
                    "channel": ChannelKind::LanDirect,
                    "auto_accepted": false,
                    "verification_code": offer.verification_code,
                    "expires_at": expires_at,
                }),
            );
            state.events.broadcast(
                now,
                EventKind::TransferStateChanged,
                transfer_state_changed_payload(&event_transfer, None),
            );
        }

        // 4. Wait for host `transfer.accept` / `transfer.reject` / cancel / timeout.
        let decision = tokio::select! {
            biased;
            _ = wait_for_flag(&mut cancel_rx) => {
                finalize_transfer_cancelled(
                    core,
                    &mut transfer,
                    ErrorCode::TransferCancelledLocal,
                    "Quick Share transfer cancelled locally",
                )
                .await;
                return QuickShareAcceptDecision::Reject(ErrorCode::TransferCancelledLocal);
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
                return QuickShareAcceptDecision::Reject(ErrorCode::TimeoutOfferExpired);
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
                    finalize_transfer_failure(
                        core,
                        &mut transfer,
                        err.code,
                        Some(err.message.clone()),
                    )
                    .await;
                    return QuickShareAcceptDecision::Reject(err.code);
                }

                let sink = EngineQuickSharePayloadSink::new(
                    Arc::clone(core),
                    transfer_id,
                    receive_directory,
                    conflict_policy,
                    total_bytes,
                    items.len() as u32,
                    expected_meta,
                    cancel_rx,
                );
                QuickShareAcceptDecision::Accept {
                    sink: Box::new(sink),
                }
            }
            Ok(IncomingOfferDecision::Reject { reason_code }) => {
                {
                    let mut state = core.state.lock().await;
                    state.active_transfer_cancels.remove(&transfer_id);
                }
                QuickShareAcceptDecision::Reject(reason_code)
            }
            Err(_) => {
                finalize_transfer_cancelled(
                    core,
                    &mut transfer,
                    ErrorCode::TransferCancelledLocal,
                    "Quick Share transfer cancelled locally",
                )
                .await;
                QuickShareAcceptDecision::Reject(ErrorCode::TransferCancelledLocal)
            }
        }
    }

    async fn on_transfer_finished(&self, session_id: &str, result: CoreResult<()>) {
        let core = &self.0;
        let (transfer_id, default_receive_dir) = {
            let mut state = core.state.lock().await;
            let tid = state.quick_share_incoming_sessions.remove(session_id);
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
            state.volatile_verification_codes.remove(&transfer_id);
            return;
        }

        match result {
            Ok(()) => {
                let items = core
                    .store
                    .list_transfer_items(&transfer_id)
                    .await
                    .unwrap_or_default();
                transfer.transferred_bytes = transfer.total_bytes;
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
                        "Quick Share transfer cancelled locally",
                    )
                    .await;
                } else if err.code == ErrorCode::TransferCancelledRemote {
                    finalize_transfer_cancelled(
                        core,
                        &mut transfer,
                        ErrorCode::TransferCancelledRemote,
                        "remote Quick Share peer cancelled transfer",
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
    part_path: PathBuf,
    file: TokioFile,
    hasher: Sha256Hasher,
    written: u64,
}

struct SinkState {
    expected_meta: HashMap<i64, QuickShareExpectedItemMeta>,
    open_files: HashMap<i64, OpenStagedFile>,
    cumulative_transferred: u64,
    completed_items: u32,
    started: Instant,
    last_progress: Instant,
    last_emitted_pct: u64,
}

struct EngineQuickSharePayloadSink {
    core: Arc<EngineCore>,
    transfer_id: String,
    receive_directory: String,
    conflict_policy: ConflictPolicy,
    total_bytes: u64,
    total_items: u32,
    cancel_rx: watch::Receiver<bool>,
    inner: AsyncMutex<SinkState>,
}

impl EngineQuickSharePayloadSink {
    #[allow(clippy::too_many_arguments)]
    fn new(
        core: Arc<EngineCore>,
        transfer_id: String,
        receive_directory: String,
        conflict_policy: ConflictPolicy,
        total_bytes: u64,
        total_items: u32,
        expected_meta: HashMap<i64, QuickShareExpectedItemMeta>,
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
            cancel_rx,
            inner: AsyncMutex::new(SinkState {
                expected_meta,
                open_files: HashMap::new(),
                cumulative_transferred: 0,
                completed_items: 0,
                started: now,
                last_progress: now - PROGRESS_EMIT_INTERVAL,
                last_emitted_pct: 0,
            }),
        }
    }

    async fn emit_progress(
        &self,
        item_id: &str,
        transferred_bytes: u64,
        completed_items: u32,
        bps: u64,
    ) {
        let now = current_timestamp_ms();
        let mut state = self.core.state.lock().await;
        state.events.broadcast(
            now,
            EventKind::TransferProgress,
            json!({
                "transfer_id": self.transfer_id,
                "current_item_id": item_id,
                "transferred_bytes": transferred_bytes.min(self.total_bytes),
                "total_bytes": self.total_bytes,
                "completed_items": completed_items,
                "total_items": self.total_items,
                "bytes_per_second": bps,
            }),
        );
    }
}

#[async_trait]
impl QuickSharePayloadSink for EngineQuickSharePayloadSink {
    async fn on_file_chunk(&self, payload_id: i64, offset: u64, chunk: &[u8]) -> CoreResult<()> {
        if *self.cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "Quick Share transfer cancelled locally",
            ));
        }

        let maybe_progress = {
            let mut inner = self.inner.lock().await;
            let meta = inner
                .expected_meta
                .get(&payload_id)
                .cloned()
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        format!("unexpected Quick Share file payload_id {payload_id}"),
                    )
                })?;
            if meta.kind != ItemKind::File {
                return Err(CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("Quick Share payload_id {payload_id} is not a file item"),
                ));
            }

            let open = match inner.open_files.entry(payload_id) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let staging = StagingPaths::new(&self.receive_directory)?;
                    let (part_path, std_file) =
                        staging.prepare_part_file_handle(&self.transfer_id, &meta.item_id)?;
                    entry.insert(OpenStagedFile {
                        part_path,
                        file: TokioFile::from_std(std_file),
                        hasher: Sha256Hasher::new(),
                        written: 0,
                    })
                }
            };

            if offset != open.written {
                return Err(CoreError::new(
                    ErrorCode::IntegritySizeMismatch,
                    format!(
                        "Quick Share chunk offset {offset} != written {} for '{}'",
                        open.written, meta.item_id
                    ),
                ));
            }
            let next_written = open
                .written
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::IntegritySizeMismatch,
                        "chunk byte count overflow",
                    )
                })?;
            if next_written > meta.expected_size {
                return Err(CoreError::new(
                    ErrorCode::IntegritySizeMismatch,
                    format!(
                        "Quick Share file '{}' exceeded declared size {}",
                        meta.item_id, meta.expected_size
                    ),
                ));
            }

            open.file.write_all(chunk).await.map_err(|err| {
                CoreError::new(
                    ErrorCode::StorageIoError,
                    format!("failed writing Quick Share staged file: {err}"),
                )
            })?;
            open.hasher.update(chunk);
            open.written = next_written;

            inner.cumulative_transferred = inner
                .cumulative_transferred
                .saturating_add(chunk.len() as u64);

            let pct = inner
                .cumulative_transferred
                .saturating_mul(100)
                .checked_div(self.total_bytes)
                .unwrap_or(100);
            let due = inner.last_progress.elapsed() >= PROGRESS_EMIT_INTERVAL
                || pct >= inner.last_emitted_pct.saturating_add(1);
            if due {
                inner.last_progress = Instant::now();
                inner.last_emitted_pct = pct;
                let elapsed = inner.started.elapsed().as_secs_f64().max(0.001);
                let bps = (inner.cumulative_transferred as f64 / elapsed) as u64;
                Some((
                    meta.item_id,
                    inner.cumulative_transferred,
                    inner.completed_items,
                    bps,
                ))
            } else {
                None
            }
        };

        if let Some((item_id, transferred, completed, bps)) = maybe_progress {
            self.emit_progress(&item_id, transferred, completed, bps)
                .await;
        }

        Ok(())
    }

    async fn on_file_complete(&self, payload_id: i64) -> CoreResult<()> {
        if *self.cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "Quick Share transfer cancelled locally",
            ));
        }

        let (meta, open_opt) = {
            let mut inner = self.inner.lock().await;
            let meta = inner.expected_meta.remove(&payload_id).ok_or_else(|| {
                CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("unexpected Quick Share file completion for payload_id {payload_id}"),
                )
            })?;
            let open = inner.open_files.remove(&payload_id);
            (meta, open)
        };

        let sanitized_rel = meta.sanitized_rel_path.as_deref().ok_or_else(|| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!(
                    "Quick Share file item '{}' missing sanitized relative path",
                    meta.item_id
                ),
            )
        })?;

        let (part_path, written, actual_sha) = match open_opt {
            Some(mut open) => {
                open.file.flush().await.map_err(|err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!("failed flushing Quick Share staged file: {err}"),
                    )
                })?;
                // Drop handle explicitly before atomic rename.
                drop(open.file);
                (open.part_path, open.written, open.hasher.finalize_hex())
            }
            None => {
                // Zero-byte file: `on_file_chunk` is not invoked for empty payloads.
                let staging = StagingPaths::new(&self.receive_directory)?;
                let (part_path, std_file) =
                    staging.prepare_part_file_handle(&self.transfer_id, &meta.item_id)?;
                drop(std_file);
                (part_path, 0u64, sha256_hex(&[]))
            }
        };

        if written != meta.expected_size {
            return Err(CoreError::new(
                ErrorCode::IntegritySizeMismatch,
                format!(
                    "Quick Share file '{}' size mismatch: expected {}, got {written}",
                    meta.item_id, meta.expected_size
                ),
            ));
        }

        // Atomic same-volume commit enforcing path confinement, symlink rejection & ConflictPolicy.
        let (final_path, resolution) = match StagingPaths::commit_atomic_with_resolution(
            &part_path,
            &self.receive_directory,
            sanitized_rel,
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

        // Persist updated TransferItem metadata.
        let mut items = self
            .core
            .store
            .list_transfer_items(&self.transfer_id)
            .await?;
        for item in &mut items {
            if item.item_id == meta.item_id {
                item.sha256 = Some(actual_sha.clone());
                item.transferred_bytes = written;
                item.final_path = final_path.clone();
                item.conflict_resolution = Some(resolution);
                self.core.store.upsert_transfer_item(item).await?;
                break;
            }
        }

        let (transferred, completed, bps) = {
            let mut inner = self.inner.lock().await;
            inner.completed_items = inner.completed_items.saturating_add(1);
            let elapsed = inner.started.elapsed().as_secs_f64().max(0.001);
            let bps = (inner.cumulative_transferred as f64 / elapsed) as u64;
            (inner.cumulative_transferred, inner.completed_items, bps)
        };
        self.emit_progress(&meta.item_id, transferred, completed, bps)
            .await;

        Ok(())
    }

    async fn on_text_payload(&self, payload_id: i64, text: String) -> CoreResult<()> {
        if *self.cancel_rx.borrow() {
            return Err(CoreError::new(
                ErrorCode::TransferCancelledLocal,
                "Quick Share transfer cancelled locally",
            ));
        }

        let meta = {
            let mut inner = self.inner.lock().await;
            inner.expected_meta.remove(&payload_id).ok_or_else(|| {
                CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    format!("unexpected Quick Share text payload_id {payload_id}"),
                )
            })?
        };

        let text_len = text.len() as u64;
        if text_len != meta.expected_size {
            return Err(CoreError::new(
                ErrorCode::IntegritySizeMismatch,
                format!(
                    "Quick Share text payload '{}' size mismatch: expected {}, got {text_len}",
                    meta.item_id, meta.expected_size
                ),
            ));
        }
        let actual_sha = sha256_hex(text.as_bytes());

        let mut items = self
            .core
            .store
            .list_transfer_items(&self.transfer_id)
            .await?;
        for item in &mut items {
            if item.item_id == meta.item_id {
                item.inline_text = Some(text.clone());
                item.sha256 = Some(actual_sha.clone());
                item.transferred_bytes = text_len;
                self.core.store.upsert_transfer_item(item).await?;
                break;
            }
        }

        let (transferred, completed, bps) = {
            let mut inner = self.inner.lock().await;
            inner.cumulative_transferred = inner.cumulative_transferred.saturating_add(text_len);
            inner.completed_items = inner.completed_items.saturating_add(1);
            let elapsed = inner.started.elapsed().as_secs_f64().max(0.001);
            let bps = (inner.cumulative_transferred as f64 / elapsed) as u64;
            (inner.cumulative_transferred, inner.completed_items, bps)
        };
        self.emit_progress(&meta.item_id, transferred, completed, bps)
            .await;

        Ok(())
    }

    async fn on_cancel(&self) {
        // Close all open staged file handles before removing `.dazzdrop-staging/<transfer_id>`.
        {
            let mut inner = self.inner.lock().await;
            inner.open_files.clear();
        }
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

    fn cancel_receiver(&self) -> Option<watch::Receiver<bool>> {
        Some(self.cancel_rx.clone())
    }
}

fn build_transient_quick_share_device(offer: &QuickShareIncomingOffer, now: TimestampMs) -> Device {
    let ep = DeviceEndpoint {
        protocol: ProtocolKind::QuickShare,
        protocol_peer_id: offer.peer_endpoint_id.clone(),
        available_channels: vec![ChannelKind::LanDirect],
        address_hint: Some(offer.peer_addr.to_string()),
        verification_hint: None,
        last_seen_at: now,
    };
    Device {
        device_id: format!("quick_share:{}", offer.peer_endpoint_id),
        display_name: offer.peer_display_name.clone(),
        device_kind: offer.peer_device_kind,
        endpoints: vec![ep],
        preferred_protocol: ProtocolKind::QuickShare,
        supported_protocols: vec![ProtocolKind::QuickShare],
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
