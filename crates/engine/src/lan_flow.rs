//! Live DazzDrop Protocol v1 LAN discovery, pairing, trust key-pinning, and
//! end-to-end encrypted transfer orchestration for [`EngineCore`]
//! (`specs/transport.md` §3 & §6, `specs/protocol.md` §2–§6).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use dazzdrop_adapters::{deduplicate_devices, CorrelationSignal, DiscoveredEndpoint};
use dazzdrop_core::{
    can_auto_accept_incoming, sanitize_batch_thumbnails, sanitize_relative_path,
    validate_outgoing_route, ChannelKind, ConflictPolicy, ConflictResolution, CoreError,
    CoreResult, Device, DeviceEndpoint, ErrorCode, ItemKind, LocalIdentity, ProtocolKind,
    TimestampMs, Transfer, TransferDirection, TransferItem, TransferState, TrustLevel, TrustRecord,
};
use dazzdrop_protocol::{
    compute_key_fingerprint, decode_json_payload, decode_public_key_b64, decode_qr_payload,
    encode_qr_payload, generate_short_pairing_code, EventKind, HandshakePurpose,
    OfferAcceptPayload, OfferPayload, OfferRejectPayload, PairConfirmPayload, PairingInvitation,
    Sha256Hasher, TransferFinishAckPayload, TransferFinishPayload, WireErrorPayload, WireFrameKind,
    WireItemResumeState, WireOfferItem,
};
use dazzdrop_storage::{StagingPaths, StateStore, DEFAULT_RESUME_TTL_MS};
use dazzdrop_transport::{
    connect_lan_peer, expand_last_octet_host, probe_lan_peer, receive_incoming_bytes,
    receive_incoming_file_with_resume, stream_outgoing_bytes, stream_outgoing_file_from_offset,
    DiscoveredLanPeer, EncryptedPeerReader, EncryptedPeerStream, EncryptedPeerWriter,
    LanAdvertiseInfo, LocalLanPeerInfo, MdnsDiscoveryEvent, PeerIdentityInfo, TransferProgressTick,
    DEFAULT_DAZZDROP_LAN_PORT, DEFAULT_LAN_HANDSHAKE_TIMEOUT,
};
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::{json, Value};
use tokio::fs::File as TokioFile;
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex, Notify};
use uuid::Uuid;

use crate::current_timestamp_ms;
use crate::hosted::{
    cleanup_transfer_staging_dirs, transfer_state_changed_payload, EngineCore, EngineMutableState,
    TransferOwnership,
};

const DEFAULT_PAIRING_TTL_SECONDS: u32 = 300;
const MAX_MANIFEST_ITEMS: usize = 10_000;
const MAX_INLINE_TEXT_BYTES: usize = 4 * 1024 * 1024;
const PROGRESS_COALESCE_INTERVAL: Duration = Duration::from_millis(150);
const PAIRING_CONFIRM_GRACE_WAIT: Duration = Duration::from_millis(30);
/// Periodic unsolicited mDNS re-announcement interval (well under the 120s
/// RFC 6762 host-record TTL so live LAN peers never expire out of caches).
pub(crate) const MDNS_REANNOUNCE_INTERVAL: Duration = Duration::from_secs(45);
/// Brief settle window waited concurrently with unicast probes during
/// `discovery.refresh` so live LAN peers answering a fresh mDNS PTR query
/// populate `state.devices` before the RPC returns.
pub(crate) const MDNS_REFRESH_SETTLE_WINDOW: Duration = Duration::from_millis(400);

/// Pending local pairing invitation created via `pairing.create_invitation`.
#[derive(Debug, Clone)]
pub(crate) struct PendingPairingInvitation {
    pub(crate) invitation: PairingInvitation,
    #[allow(dead_code)]
    pub(crate) pairing_code: String,
    pub(crate) created_at: TimestampMs,
}

#[derive(Debug, Default)]
pub(crate) struct PairingSessionStatus {
    pub(crate) local_confirmed: bool,
    pub(crate) remote_confirmed: bool,
    pub(crate) completed: bool,
    pub(crate) failed: Option<ErrorCode>,
    pub(crate) trust_record: Option<TrustRecord>,
}

/// Active encrypted pairing session waiting for mutual `pairing.confirm` or `pairing.reject`.
pub(crate) struct LivePairingSession {
    pub(crate) pairing_id: String,
    pub(crate) peer: PeerIdentityInfo,
    pub(crate) sas_code: String,
    pub(crate) paired_via: String,
    pub(crate) expires_at: TimestampMs,
    pub(crate) writer: AsyncMutex<Option<EncryptedPeerWriter>>,
    pub(crate) status: AsyncMutex<PairingSessionStatus>,
    pub(crate) notify: Notify,
}

impl std::fmt::Debug for LivePairingSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LivePairingSession")
            .field("pairing_id", &self.pairing_id)
            .field("peer_device_id", &self.peer.device_id)
            .field("sas_code", &self.sas_code)
            .field("paired_via", &self.paired_via)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Decision delivered from `transfer.accept` / `transfer.reject` to the
/// waiting incoming LAN transfer handler.
#[derive(Debug, Clone)]
pub(crate) enum IncomingOfferDecision {
    Accept {
        receive_directory: String,
        conflict_policy: ConflictPolicy,
        accepted_item_ids: Option<Vec<String>>,
    },
    Reject {
        reason_code: ErrorCode,
    },
}

/// Volatile short-TTL resume metadata tracked by a sender for an `dazzdrop` transfer.
#[derive(Debug, Clone)]
pub(crate) struct SenderResumeEntry {
    pub(crate) resume_token: String,
    pub(crate) peer_device_id: String,
    pub(crate) channel: ChannelKind,
    pub(crate) expires_at: TimestampMs,
}

/// Volatile short-TTL partial staging metadata tracked by a receiver for an
/// interrupted `dazzdrop` transfer.
#[derive(Debug, Clone)]
pub(crate) struct ReceiverResumeEntry {
    pub(crate) staging_transfer_id: String,
    pub(crate) peer_device_id: String,
    pub(crate) channel: ChannelKind,
    pub(crate) receive_directory: String,
    pub(crate) expires_at: TimestampMs,
    pub(crate) item_ids: HashSet<String>,
}

/// Handle stored in [`EngineMutableState::pending_incoming_offers`] for an
/// incoming transfer currently in `waiting_acceptance`.
#[derive(Debug)]
pub(crate) struct PendingIncomingOffer {
    pub(crate) decision_tx: oneshot::Sender<IncomingOfferDecision>,
}

// -----------------------------------------------------------------------------
// Environment & LAN metadata helpers
// -----------------------------------------------------------------------------

pub(crate) fn resolve_lan_bind_addr() -> CoreResult<SocketAddr> {
    match std::env::var("DAZZDROP_LAN_BIND") {
        Ok(raw) if !raw.trim().is_empty() => raw.trim().parse::<SocketAddr>().map_err(|err| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid DAZZDROP_LAN_BIND '{}': {err}", raw.trim()),
            )
        }),
        _ => Ok(SocketAddr::from(([0, 0, 0, 0], 0))),
    }
}

pub(crate) fn is_mdns_disabled_by_env() -> bool {
    match std::env::var("DAZZDROP_DISABLE_MDNS") {
        Ok(raw) => {
            let trimmed = raw.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        }
        Err(_) => false,
    }
}

pub(crate) fn local_lan_peer_info(identity: &LocalIdentity) -> LocalLanPeerInfo {
    LocalLanPeerInfo {
        device_id: identity.device_id.clone(),
        display_name: identity.display_name.clone(),
        device_kind: identity.device_kind,
    }
}

pub(crate) fn lan_advertise_info(identity: &LocalIdentity, port: u16) -> LanAdvertiseInfo {
    LanAdvertiseInfo {
        device_id: identity.device_id.clone(),
        display_name: identity.display_name.clone(),
        device_kind: identity.device_kind,
        key_fingerprint: identity.key_fingerprint.clone(),
        port,
    }
}

pub(crate) fn sync_mdns_advertisement(
    core: &EngineCore,
    identity: &LocalIdentity,
    discoverable: bool,
    discovery_active: bool,
) {
    let Some(ref mdns) = core.mdns else {
        return;
    };
    if discoverable && discovery_active {
        let _ = mdns.advertise(lan_advertise_info(identity, core.lan_listen_addr.port()));
    } else {
        let _ = mdns.unadvertise();
    }
}

/// Actively flushes cached DazzDrop mDNS browse state and issues a fresh
/// unsuppressed `PTR` query. Returns `true` if an active mDNS daemon refreshed.
pub(crate) async fn refresh_mdns_discovery(core: &EngineCore) -> bool {
    let Some(mdns) = core.mdns.as_ref().map(Arc::clone) else {
        return false;
    };
    tokio::task::spawn_blocking(move || mdns.refresh_browse().is_ok())
        .await
        .unwrap_or(false)
}

/// Parses a `SocketAddr` from a stored `DeviceEndpoint.address_hint`,
/// accepting both `ip:port` / `[ipv6]:port` and `http(s)://ip:port` forms.
pub(crate) fn parse_address_hint_socket_addr(hint: &str) -> Option<SocketAddr> {
    let trimmed = hint.trim();
    if let Ok(sa) = trimmed.parse::<SocketAddr>() {
        return Some(sa);
    }
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let authority = without_scheme.split('/').next()?;
    authority.parse::<SocketAddr>().ok()
}

/// Selects the most stable LAN IP for an updated mDNS observation of the same
/// `(protocol, peer_id)` endpoint.
///
/// Prevents a transient IPv6-only or fake-IP/link-local mDNS update on the
/// same port from downgrading an already-known preferred LAN IPv4 address
/// (which would split cross-protocol `LocalUnicastIp` deduplication), while
/// still allowing clean roaming to a new preferred LAN IPv4 subnet or port.
pub(crate) fn select_stable_lan_ip(
    existing_hint: Option<&str>,
    candidate_ip: IpAddr,
    candidate_port: u16,
) -> IpAddr {
    let Some(existing_sa) = existing_hint.and_then(parse_address_hint_socket_addr) else {
        return candidate_ip;
    };
    if existing_sa.port() != candidate_port {
        return candidate_ip;
    }
    if matches!(existing_sa.ip(), IpAddr::V4(_))
        && dazzdrop_transport::is_preferred_lan_ipv4(candidate_ip)
    {
        return candidate_ip;
    }
    let mut pair = vec![existing_sa.ip(), candidate_ip];
    dazzdrop_transport::normalize_discovered_lan_addresses(&mut pair);
    pair.into_iter().next().unwrap_or(candidate_ip)
}

pub(crate) fn compute_lan_hint(listen_addr: SocketAddr) -> String {
    let ip = if !listen_addr.ip().is_unspecified() {
        listen_addr.ip()
    } else if listen_addr.is_ipv6() {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    } else {
        detect_local_lan_ipv4().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
    };
    SocketAddr::new(ip, listen_addr.port()).to_string()
}

fn detect_local_lan_ipv4() -> Option<IpAddr> {
    if let Some(ip) = dazzdrop_transport::detect_preferred_lan_ipv4() {
        return Some(IpAddr::V4(ip));
    }
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Non-routed TEST-NET-1 destination selects the OS default outbound interface
    // when interface enumeration yields no private LAN address.
    socket.connect("192.0.2.1:80").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    if let IpAddr::V4(v4) = ip {
        let o = v4.octets();
        if (o[0] == 198 && (18..=19).contains(&o[1])) || (o[0] == 100 && (64..=127).contains(&o[1]))
        {
            return None;
        }
    }
    if !ip.is_unspecified() && !ip.is_loopback() {
        Some(ip)
    } else {
        None
    }
}

// -----------------------------------------------------------------------------
// Background mDNS & Live Device Registry
// -----------------------------------------------------------------------------

pub(crate) async fn run_mdns_event_loop(
    core: Arc<EngineCore>,
    mut mdns_rx: mpsc::UnboundedReceiver<MdnsDiscoveryEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut keepalive = tokio::time::interval(MDNS_REANNOUNCE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;

    loop {
        tokio::select! {
            biased;
            _ = wait_for_flag(&mut shutdown_rx) => break,
            maybe_event = mdns_rx.recv() => {
                let Some(event) = maybe_event else {
                    break;
                };
                match event {
                    MdnsDiscoveryEvent::PeerDiscovered(peer) => {
                        handle_mdns_peer_discovered(&core, peer).await;
                    }
                    MdnsDiscoveryEvent::PeerLost { device_id } => {
                        handle_mdns_peer_lost(&core, &device_id).await;
                    }
                }
            }
            _ = keepalive.tick() => {
                let (identity, discoverable, discovery_active, shutting_down) = {
                    let state = core.state.lock().await;
                    (
                        state.identity.clone(),
                        state.settings.discoverable,
                        state.discovery_active,
                        state.shutting_down,
                    )
                };
                if shutting_down {
                    break;
                }
                if discoverable && discovery_active {
                    sync_mdns_advertisement(&core, &identity, true, true);
                }
            }
        }
    }
}

async fn handle_mdns_peer_discovered(core: &EngineCore, peer: DiscoveredLanPeer) {
    let trust = core
        .store
        .get_trust_record(&peer.device_id)
        .await
        .ok()
        .flatten();
    let now = current_timestamp_ms();

    let mut state = core.state.lock().await;
    if state.shutting_down || !state.discovery_active {
        return;
    }

    let existing_obs = state
        .discovered_observations
        .get(&(ProtocolKind::Dazzdrop, peer.device_id.clone()));
    let existing_pk = existing_obs.and_then(|obs| obs.public_key.clone());
    let existing_hint = existing_obs.and_then(|obs| obs.endpoint.address_hint.as_deref());

    let resolved_sa = peer.preferred_socket_addr().map(|sa| {
        let stable_ip = select_stable_lan_ip(existing_hint, sa.ip(), sa.port());
        SocketAddr::new(stable_ip, sa.port())
    });
    let addr_hint = resolved_sa.map(|sa| sa.to_string());
    let correlation = resolved_sa.map(|sa| CorrelationSignal::LocalUnicastIp(sa.ip().to_string()));

    let (trust_level, key_mismatch) = evaluate_trust_status(
        trust.as_ref(),
        existing_pk.as_deref(),
        if peer.key_fingerprint.is_empty() {
            None
        } else {
            Some(peer.key_fingerprint.as_str())
        },
    );

    let obs = DiscoveredEndpoint {
        display_name: peer.display_name,
        device_kind: peer.device_kind,
        endpoint: DeviceEndpoint {
            protocol: ProtocolKind::Dazzdrop,
            protocol_peer_id: peer.device_id.clone(),
            available_channels: vec![ChannelKind::LanDirect],
            address_hint: addr_hint,
            verification_hint: if peer.key_fingerprint.is_empty() {
                None
            } else {
                Some(peer.key_fingerprint.clone())
            },
            last_seen_at: now,
        },
        correlation,
        public_key: existing_pk,
        key_fingerprint: if peer.key_fingerprint.is_empty() {
            None
        } else {
            Some(peer.key_fingerprint)
        },
        trust_level,
        key_mismatch,
    };

    state
        .discovered_observations
        .insert((ProtocolKind::Dazzdrop, peer.device_id), obs);
    recompute_devices_and_emit(&mut state, now, "goodbye");
}

async fn handle_mdns_peer_lost(core: &EngineCore, device_id: &str) {
    let now = current_timestamp_ms();
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return;
    }
    if state
        .discovered_observations
        .remove(&(ProtocolKind::Dazzdrop, device_id.to_string()))
        .is_some()
    {
        recompute_devices_and_emit(&mut state, now, "goodbye");
    }
}

pub(crate) fn evaluate_trust_status(
    trust: Option<&TrustRecord>,
    observed_public_key: Option<&str>,
    observed_fingerprint: Option<&str>,
) -> (TrustLevel, bool) {
    let Some(record) = trust else {
        return (TrustLevel::Untrusted, false);
    };

    let mismatch = match (observed_public_key, record.pinned_public_key.as_deref()) {
        (Some(obs_pk), Some(pinned_pk)) if !obs_pk.is_empty() && !pinned_pk.is_empty() => {
            obs_pk != pinned_pk
        }
        _ => match (observed_fingerprint, record.key_fingerprint.as_deref()) {
            (Some(obs_fp), Some(pinned_fp)) if !obs_fp.is_empty() && !pinned_fp.is_empty() => {
                obs_fp != pinned_fp
            }
            _ => false,
        },
    };

    (record.trust_level, mismatch)
}

pub(crate) fn recompute_devices_and_emit(
    state: &mut EngineMutableState,
    now: TimestampMs,
    lost_reason: &str,
) {
    let adapter_states = state.adapters.list_states();
    let mut observations: Vec<DiscoveredEndpoint> =
        state.discovered_observations.values().cloned().collect();
    observations.sort_by(|a, b| {
        a.endpoint
            .protocol_peer_id
            .cmp(&b.endpoint.protocol_peer_id)
            .then_with(|| {
                a.endpoint
                    .protocol
                    .as_str()
                    .cmp(b.endpoint.protocol.as_str())
            })
    });

    let aggregated = deduplicate_devices(&observations, &adapter_states);
    let next_map: HashMap<String, Device> = aggregated
        .into_iter()
        .map(|d| (d.device_id.clone(), d))
        .collect();

    // Emit device.lost for devices removed from the map.
    let mut lost_ids: Vec<String> = state
        .devices
        .keys()
        .filter(|id| !next_map.contains_key(*id))
        .cloned()
        .collect();
    lost_ids.sort();
    for id in lost_ids {
        state.events.broadcast(
            now,
            EventKind::DeviceLost,
            json!({
                "device_id": id,
                "reason": lost_reason,
            }),
        );
    }

    // Emit device.discovered / device.updated in deterministic order.
    let mut next_ids: Vec<&String> = next_map.keys().collect();
    next_ids.sort();
    for id in next_ids {
        let dev = &next_map[id];
        match state.devices.get(id) {
            None => {
                if let Ok(dev_val) = serde_json::to_value(dev) {
                    state.events.broadcast(
                        now,
                        EventKind::DeviceDiscovered,
                        json!({ "device": dev_val }),
                    );
                }
            }
            Some(prev) if device_changed_ignoring_last_seen(prev, dev) => {
                if let Ok(dev_val) = serde_json::to_value(dev) {
                    state.events.broadcast(
                        now,
                        EventKind::DeviceUpdated,
                        json!({ "device": dev_val }),
                    );
                }
            }
            Some(_) => {}
        }
    }

    state.devices = next_map;
}

fn endpoint_equal_ignoring_last_seen(a: &DeviceEndpoint, b: &DeviceEndpoint) -> bool {
    let DeviceEndpoint {
        protocol: a_proto,
        protocol_peer_id: a_peer_id,
        available_channels: a_channels,
        address_hint: a_addr,
        verification_hint: a_ver,
        last_seen_at: _,
    } = a;
    let DeviceEndpoint {
        protocol: b_proto,
        protocol_peer_id: b_peer_id,
        available_channels: b_channels,
        address_hint: b_addr,
        verification_hint: b_ver,
        last_seen_at: _,
    } = b;
    a_proto == b_proto
        && a_peer_id == b_peer_id
        && a_channels == b_channels
        && a_addr == b_addr
        && a_ver == b_ver
}

fn device_changed_ignoring_last_seen(a: &Device, b: &Device) -> bool {
    let Device {
        device_id: a_id,
        display_name: a_name,
        device_kind: a_kind,
        endpoints: a_eps,
        preferred_protocol: a_pref,
        supported_protocols: a_sup,
        public_key: a_pk,
        key_fingerprint: a_fp,
        trust_level: a_trust,
        available_channels: a_ch,
        is_online: a_online,
        key_mismatch: a_mismatch,
        last_seen_at: _,
    } = a;
    let Device {
        device_id: b_id,
        display_name: b_name,
        device_kind: b_kind,
        endpoints: b_eps,
        preferred_protocol: b_pref,
        supported_protocols: b_sup,
        public_key: b_pk,
        key_fingerprint: b_fp,
        trust_level: b_trust,
        available_channels: b_ch,
        is_online: b_online,
        key_mismatch: b_mismatch,
        last_seen_at: _,
    } = b;
    !(a_id == b_id
        && a_name == b_name
        && a_kind == b_kind
        && a_eps.len() == b_eps.len()
        && a_eps
            .iter()
            .zip(b_eps.iter())
            .all(|(ea, eb)| endpoint_equal_ignoring_last_seen(ea, eb))
        && a_pref == b_pref
        && a_sup == b_sup
        && a_pk == b_pk
        && a_fp == b_fp
        && a_trust == b_trust
        && a_ch == b_ch
        && a_online == b_online
        && a_mismatch == b_mismatch)
}

pub(crate) async fn refresh_live_devices_trust(core: &EngineCore) -> CoreResult<()> {
    let records = core.store.list_trust_records(None).await?;
    let trust_by_id: HashMap<String, TrustRecord> = records
        .into_iter()
        .map(|r| (r.device_id.clone(), r))
        .collect();
    let now = current_timestamp_ms();

    let mut state = core.state.lock().await;
    for ((proto, peer_id), obs) in state.discovered_observations.iter_mut() {
        if *proto == ProtocolKind::Dazzdrop {
            let (trust_level, key_mismatch) = evaluate_trust_status(
                trust_by_id.get(peer_id),
                obs.public_key.as_deref(),
                obs.key_fingerprint.as_deref(),
            );
            obs.trust_level = trust_level;
            obs.key_mismatch = key_mismatch;
        }
    }
    recompute_devices_and_emit(&mut state, now, "goodbye");
    Ok(())
}

pub(crate) async fn list_devices_enriched(
    core: &EngineCore,
    include_offline_trusted: bool,
) -> CoreResult<Vec<Device>> {
    refresh_live_devices_trust(core).await?;
    let mut devices: Vec<Device> = {
        let state = core.state.lock().await;
        state.devices.values().cloned().collect()
    };

    if include_offline_trusted {
        let online_ids: HashSet<String> = devices.iter().map(|d| d.device_id.clone()).collect();
        let trusted_records = core
            .store
            .list_trust_records(Some(TrustLevel::Trusted))
            .await?;
        for rec in trusted_records {
            if !online_ids.contains(&rec.device_id) {
                devices.push(Device {
                    device_id: rec.device_id,
                    display_name: rec.display_name_snapshot,
                    device_kind: rec.device_kind,
                    endpoints: Vec::new(),
                    preferred_protocol: ProtocolKind::Dazzdrop,
                    supported_protocols: vec![ProtocolKind::Dazzdrop],
                    public_key: rec.pinned_public_key,
                    key_fingerprint: rec.key_fingerprint,
                    trust_level: rec.trust_level,
                    available_channels: Vec::new(),
                    is_online: false,
                    key_mismatch: false,
                    last_seen_at: rec.last_verified_at.unwrap_or(rec.updated_at),
                });
            }
        }
    }

    devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
    Ok(devices)
}

/// Checks `TrustRecord` for pinned-key mismatch. On mismatch:
/// - Updates live device observation (`key_mismatch = true`) and broadcasts `device.updated`,
/// - Broadcasts `EventKind::TrustKeyMismatch` carrying `observed_public_key`,
/// - Returns `Err(CoreError { code: TrustKeyMismatch, details: Some(...) })`.
pub(crate) async fn check_peer_key_pinning(
    core: &EngineCore,
    peer: &PeerIdentityInfo,
    trust: Option<&TrustRecord>,
    channel: ChannelKind,
) -> CoreResult<()> {
    let Some(record) = trust else {
        return Ok(());
    };
    let Some(pinned_pk) = record
        .pinned_public_key
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(());
    };
    if pinned_pk == peer.identity_public_key {
        return Ok(());
    }

    let pinned_fingerprint = record
        .key_fingerprint
        .clone()
        .or_else(|| {
            decode_public_key_b64(pinned_pk)
                .ok()
                .map(|bytes| compute_key_fingerprint(&bytes))
        })
        .unwrap_or_default();

    let details = json!({
        "device_id": peer.device_id,
        "display_name": peer.display_name,
        "pinned_fingerprint": pinned_fingerprint,
        "observed_fingerprint": peer.key_fingerprint,
        "observed_public_key": peer.identity_public_key,
        "channel": channel,
    });

    let now = current_timestamp_ms();
    {
        let mut state = core.state.lock().await;
        if let Some(obs) = state
            .discovered_observations
            .get_mut(&(ProtocolKind::Dazzdrop, peer.device_id.clone()))
        {
            obs.public_key = Some(peer.identity_public_key.clone());
            obs.key_fingerprint = Some(peer.key_fingerprint.clone());
            obs.trust_level = record.trust_level;
            obs.key_mismatch = true;
            recompute_devices_and_emit(&mut state, now, "goodbye");
        }
        state
            .events
            .broadcast(now, EventKind::TrustKeyMismatch, details.clone());
    }

    Err(CoreError::new(
        ErrorCode::TrustKeyMismatch,
        format!(
            "peer '{}' presented an identity public key that does not match the pinned trust record",
            peer.device_id
        ),
    )
    .with_details(details))
}

// -----------------------------------------------------------------------------
// discovery.probe_endpoint
// -----------------------------------------------------------------------------

pub(crate) async fn probe_endpoint(
    core: &EngineCore,
    endpoint: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    expected_device_id: Option<String>,
) -> CoreResult<Device> {
    let (addr, canonical_hint) = resolve_probe_socket_addr(endpoint, host, port).await?;

    let local_info = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        local_lan_peer_info(&state.identity)
    };

    let peer = probe_lan_peer(
        addr,
        local_info,
        &core.keypair,
        DEFAULT_LAN_HANDSHAKE_TIMEOUT,
    )
    .await?;

    if let Some(ref expected) = expected_device_id {
        if !expected.trim().is_empty() && peer.device_id != expected.trim() {
            return Err(CoreError::new(
                ErrorCode::PeerNotFound,
                format!(
                    "probed endpoint {} belongs to device '{}', expected '{}'",
                    canonical_hint,
                    peer.device_id,
                    expected.trim()
                ),
            ));
        }
    }

    let trust = core.store.get_trust_record(&peer.device_id).await?;
    let (trust_level, key_mismatch) = evaluate_trust_status(
        trust.as_ref(),
        Some(&peer.identity_public_key),
        Some(&peer.key_fingerprint),
    );

    let now = current_timestamp_ms();
    let device = {
        let mut state = core.state.lock().await;
        let obs = DiscoveredEndpoint {
            display_name: peer.display_name.clone(),
            device_kind: peer.device_kind,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Dazzdrop,
                protocol_peer_id: peer.device_id.clone(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some(canonical_hint),
                verification_hint: Some(peer.key_fingerprint.clone()),
                last_seen_at: now,
            },
            correlation: Some(CorrelationSignal::LocalUnicastIp(addr.ip().to_string())),
            public_key: Some(peer.identity_public_key.clone()),
            key_fingerprint: Some(peer.key_fingerprint.clone()),
            trust_level,
            key_mismatch,
        };
        state
            .discovered_observations
            .insert((ProtocolKind::Dazzdrop, peer.device_id.clone()), obs);
        recompute_devices_and_emit(&mut state, now, "goodbye");
        state.devices.get(&peer.device_id).cloned().ok_or_else(|| {
            CoreError::new(
                ErrorCode::InternalError,
                "probed device missing from aggregated device table",
            )
        })?
    };

    // Enforce key-pinning check: emits `trust.key_mismatch` with `observed_public_key`
    // and returns `TRUST_KEY_MISMATCH` (`specs/protocol.md` §2.3 & §5.4).
    check_peer_key_pinning(core, &peer, trust.as_ref(), ChannelKind::LanDirect).await?;

    // Persist recently reachable LAN endpoint on trusted `dazzdrop` peers (`specs/transport.md`, Issue #5).
    if let Some(mut rec) = trust {
        if rec.trust_level == TrustLevel::Trusted && !key_mismatch {
            rec.record_lan_endpoint(addr.to_string());
            rec.updated_at = now;
            let _ = core
                .store
                .upsert_trust_record(ProtocolKind::Dazzdrop, &rec)
                .await;
        }
    }

    Ok(device)
}

/// Concurrently probes recently reachable LAN endpoints (`last_lan_endpoints`)
/// of trusted `dazzdrop` peers missing from current online discovery results
/// (e.g. on networks that block mDNS multicast, Issue #5).
pub(crate) async fn probe_missing_trusted_peers(core: &EngineCore) {
    let trust_records = match core
        .store
        .list_trust_records(Some(TrustLevel::Trusted))
        .await
    {
        Ok(list) => list,
        Err(_) => return,
    };

    let (local_info, online_ids) = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return;
        }
        let ids: HashSet<String> = state.devices.keys().cloned().collect();
        (local_lan_peer_info(&state.identity), ids)
    };

    let candidates: Vec<(TrustRecord, Vec<String>)> = trust_records
        .into_iter()
        .filter(|rec| !online_ids.contains(&rec.device_id) && !rec.last_lan_endpoints.is_empty())
        .map(|rec| {
            let eps = rec.last_lan_endpoints.clone();
            (rec, eps)
        })
        .collect();

    if candidates.is_empty() {
        return;
    }

    let probe_timeout = Duration::from_millis(1500);
    let mut handles = Vec::new();
    for (rec, endpoints) in candidates {
        let local_info = local_info.clone();
        let keypair = Arc::clone(&core.keypair);
        handles.push(tokio::spawn(async move {
            for ep in endpoints {
                if let Ok(addr) = ep.parse::<SocketAddr>() {
                    if let Ok(peer) =
                        probe_lan_peer(addr, local_info.clone(), &keypair, probe_timeout).await
                    {
                        if peer.device_id == rec.device_id {
                            return Some((rec, addr, peer));
                        }
                    }
                }
            }
            None
        }));
    }

    for handle in handles {
        let Ok(Some((mut rec, addr, peer))) = handle.await else {
            continue;
        };
        let (trust_level, key_mismatch) = evaluate_trust_status(
            Some(&rec),
            Some(&peer.identity_public_key),
            Some(&peer.key_fingerprint),
        );
        let now = current_timestamp_ms();
        {
            let mut state = core.state.lock().await;
            let obs = DiscoveredEndpoint {
                display_name: peer.display_name.clone(),
                device_kind: peer.device_kind,
                endpoint: DeviceEndpoint {
                    protocol: ProtocolKind::Dazzdrop,
                    protocol_peer_id: peer.device_id.clone(),
                    available_channels: vec![ChannelKind::LanDirect],
                    address_hint: Some(addr.to_string()),
                    verification_hint: Some(peer.key_fingerprint.clone()),
                    last_seen_at: now,
                },
                correlation: Some(CorrelationSignal::LocalUnicastIp(addr.ip().to_string())),
                public_key: Some(peer.identity_public_key.clone()),
                key_fingerprint: Some(peer.key_fingerprint.clone()),
                trust_level,
                key_mismatch,
            };
            state
                .discovered_observations
                .insert((ProtocolKind::Dazzdrop, peer.device_id.clone()), obs);
            recompute_devices_and_emit(&mut state, now, "goodbye");
        }
        if check_peer_key_pinning(core, &peer, Some(&rec), ChannelKind::LanDirect)
            .await
            .is_ok()
        {
            rec.record_lan_endpoint(addr.to_string());
            rec.updated_at = now;
            let _ = core
                .store
                .upsert_trust_record(ProtocolKind::Dazzdrop, &rec)
                .await;
        }
    }
}

pub(crate) async fn resolve_probe_socket_addr(
    endpoint: Option<String>,
    host: Option<String>,
    port: Option<u16>,
) -> CoreResult<(SocketAddr, String)> {
    // Expand `#<last-octet>` (or `#<last-octet>:<port>`) IPv4 shorthand (`specs/transport.md`, Issue #5).
    if let Some(ep) = endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with('#'))
    {
        if let Some((expanded_host, expanded_port)) =
            expand_last_octet_host(ep, port.unwrap_or(DEFAULT_DAZZDROP_LAN_PORT))?
        {
            let sa: SocketAddr =
                format!("{expanded_host}:{expanded_port}")
                    .parse()
                    .map_err(|err| {
                        CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!(
                            "invalid expanded endpoint '{expanded_host}:{expanded_port}': {err}"
                        ),
                        )
                    })?;
            return Ok((sa, sa.to_string()));
        }
    }
    if let Some(h) = host
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with('#'))
    {
        if let Some((expanded_host, expanded_port)) =
            expand_last_octet_host(h, port.unwrap_or(DEFAULT_DAZZDROP_LAN_PORT))?
        {
            let sa: SocketAddr =
                format!("{expanded_host}:{expanded_port}")
                    .parse()
                    .map_err(|err| {
                        CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!(
                            "invalid expanded endpoint '{expanded_host}:{expanded_port}': {err}"
                        ),
                        )
                    })?;
            return Ok((sa, sa.to_string()));
        }
    }
    let raw_target = match (endpoint, host, port) {
        (Some(ep), _, _) if !ep.trim().is_empty() => ep.trim().to_string(),
        (_, Some(h), Some(p)) => {
            let h = h.trim();
            if h.is_empty() || p == 0 {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "host must be non-empty and port must be greater than zero",
                ));
            }
            if h.contains(':') && !h.starts_with('[') {
                format!("[{h}]:{p}")
            } else {
                format!("{h}:{p}")
            }
        }
        _ => {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "discovery.probe_endpoint requires 'endpoint' (host:port) or 'host' + 'port'",
            ));
        }
    };

    if let Ok(sa) = raw_target.parse::<SocketAddr>() {
        if sa.port() == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "endpoint port must be greater than zero",
            ));
        }
        return Ok((sa, sa.to_string()));
    }

    // Validate port != 0 before resolving hostname.
    let (_, port_str) = raw_target.rsplit_once(':').ok_or_else(|| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid endpoint '{raw_target}' (expected host:port)"),
        )
    })?;
    let parsed_port: u16 = port_str.parse().map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid port in endpoint '{raw_target}'"),
        )
    })?;
    if parsed_port == 0 {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "endpoint port must be greater than zero",
        ));
    }

    let mut resolved = tokio::net::lookup_host(&raw_target).await.map_err(|err| {
        CoreError::new(
            ErrorCode::PeerNotFound,
            format!("failed to resolve endpoint '{raw_target}': {err}"),
        )
    })?;
    let addr = resolved.next().ok_or_else(|| {
        CoreError::new(
            ErrorCode::PeerNotFound,
            format!("endpoint '{raw_target}' resolved to no addresses"),
        )
    })?;
    Ok((addr, addr.to_string()))
}

// -----------------------------------------------------------------------------
// Pairing: create_invitation, join, confirm, reject, incoming responder
// -----------------------------------------------------------------------------

pub(crate) async fn pairing_create_invitation(
    core: &EngineCore,
    ttl_seconds: Option<u32>,
) -> CoreResult<Value> {
    let ttl = ttl_seconds.unwrap_or(DEFAULT_PAIRING_TTL_SECONDS);
    if ttl == 0 {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "ttl_seconds must be greater than zero",
        ));
    }

    let mut state = core.state.lock().await;
    if state.shutting_down {
        return Err(CoreError::new(
            ErrorCode::RuntimeOwnerShuttingDown,
            "runtime owner is shutting down",
        ));
    }

    let now = current_timestamp_ms();
    // Prune expired invitations opportunistically.
    state
        .pending_invitations
        .retain(|_, inv| inv.invitation.expires_at > now);

    let pairing_id = Uuid::new_v4().to_string();
    let expires_at = now.saturating_add(u64::from(ttl).saturating_mul(1000));
    let pairing_code = generate_short_pairing_code();
    let lan_hint = compute_lan_hint(core.lan_listen_addr);

    let mut secret_bytes = [0u8; 16];
    OsRng.fill_bytes(&mut secret_bytes);
    let ephemeral_secret = hex::encode(secret_bytes);

    let invitation = PairingInvitation {
        pairing_id: pairing_id.clone(),
        device_id: state.identity.device_id.clone(),
        display_name: state.identity.display_name.clone(),
        public_key: state.identity.public_key.clone(),
        key_fingerprint: state.identity.key_fingerprint.clone(),
        lan_hint: Some(lan_hint.clone()),
        ephemeral_secret,
        expires_at,
    };
    let qr_payload = encode_qr_payload(&invitation);

    state.pending_invitations.insert(
        pairing_id.clone(),
        PendingPairingInvitation {
            invitation,
            pairing_code: pairing_code.clone(),
            created_at: now,
        },
    );

    Ok(json!({
        "pairing_id": pairing_id,
        "qr_payload": qr_payload,
        "pairing_code": pairing_code,
        "lan_hint": lan_hint,
        "expires_at": expires_at,
    }))
}

pub(crate) async fn pairing_join(
    core: &Arc<EngineCore>,
    qr_payload: Option<String>,
    pairing_code: Option<String>,
    peer_device_id: Option<String>,
) -> CoreResult<Value> {
    let qr_payload = qr_payload
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let pairing_code = pairing_code
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let peer_device_id = peer_device_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if qr_payload.is_none() && pairing_code.is_none() && peer_device_id.is_none() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "pairing.join requires qr_payload, pairing_code, or peer_device_id",
        ));
    }

    let now = current_timestamp_ms();
    let (
        addr,
        canonical_hint,
        expected_public_key,
        expected_device_id,
        pairing_id,
        paired_via,
        expires_at,
    ) = if let Some(ref qr) = qr_payload {
        let inv = decode_qr_payload(qr)?;
        if now > inv.expires_at {
            return Err(CoreError::new(
                ErrorCode::PairingCodeExpired,
                "pairing QR invitation has expired",
            ));
        }
        let hint = inv.lan_hint.ok_or_else(|| {
            CoreError::new(
                ErrorCode::ChannelUnavailable,
                "pairing QR invitation does not include a LAN address hint",
            )
        })?;
        let (addr, canonical) = resolve_probe_socket_addr(Some(hint), None, None).await?;
        (
            addr,
            canonical,
            Some(inv.public_key),
            Some(inv.device_id),
            inv.pairing_id,
            "qr".to_string(),
            inv.expires_at,
        )
    } else if let Some(ref peer_id) = peer_device_id {
        if peer_id.starts_with("localsend:")
            || peer_id.starts_with("quick_share:")
            || peer_id.starts_with("airdrop:")
        {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!("pairing is strictly scoped to dazzdrop (got '{peer_id}')"),
            ));
        }
        let device = {
            let state = core.state.lock().await;
            state.devices.get(peer_id).cloned()
        };
        let Some(device) = device else {
            return Err(CoreError::new(
                ErrorCode::PeerNotFound,
                format!("target dazzdrop peer '{peer_id}' is not discovered"),
            ));
        };
        let Some(od_ep) = device
            .endpoints
            .iter()
            .find(|ep| ep.protocol == ProtocolKind::Dazzdrop)
        else {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!("peer '{peer_id}' does not expose an dazzdrop endpoint"),
            ));
        };
        let hint = od_ep.address_hint.clone().ok_or_else(|| {
            CoreError::new(
                ErrorCode::ChannelUnavailable,
                format!("peer '{peer_id}' has no reachable LAN address hint"),
            )
        })?;
        let (addr, canonical) = resolve_probe_socket_addr(Some(hint), None, None).await?;
        let expires_at = now.saturating_add(u64::from(DEFAULT_PAIRING_TTL_SECONDS) * 1000);
        (
            addr,
            canonical,
            None,
            Some(peer_id.clone()),
            Uuid::new_v4().to_string(),
            "sas".to_string(),
            expires_at,
        )
    } else {
        // Standalone pairing_code without QR or peer_device_id cannot locate a peer without relay.
        return Err(CoreError::new(
            ErrorCode::PeerNotFound,
            "pairing_code lookup requires a discovered peer_device_id or QR payload on LAN",
        ));
    };

    if let Some(ref exp_id) = expected_device_id {
        if let Some(rec) = core.store.get_trust_record(exp_id).await? {
            if rec.trust_level == TrustLevel::Blocked {
                return Err(CoreError::new(
                    ErrorCode::TrustPeerBlocked,
                    format!("peer '{exp_id}' is blocked"),
                ));
            }
        }
    }

    let local_info = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        local_lan_peer_info(&state.identity)
    };

    let mut stream = connect_lan_peer(
        addr,
        local_info,
        &core.keypair,
        HandshakePurpose::Pair,
        DEFAULT_LAN_HANDSHAKE_TIMEOUT,
    )
    .await?;

    let peer = stream.peer().clone();
    let sas_code = stream.sas_code().to_string();

    if let Some(rec) = core.store.get_trust_record(&peer.device_id).await? {
        if rec.trust_level == TrustLevel::Blocked {
            let _ = stream.shutdown().await;
            return Err(CoreError::new(
                ErrorCode::TrustPeerBlocked,
                format!("peer '{}' is blocked", peer.device_id),
            ));
        }
    }

    // Verify peer public key and device_id when QR-pinned.
    if let Some(ref exp_pk) = expected_public_key {
        if peer.identity_public_key != *exp_pk {
            let _ = stream
                .send_error(
                    ErrorCode::PairingVerificationFailed,
                    "peer identity public key does not match QR payload",
                )
                .await;
            let _ = stream.shutdown().await;
            return Err(CoreError::new(
                ErrorCode::PairingVerificationFailed,
                "peer identity public key does not match QR invitation",
            ));
        }
    }
    if let Some(ref exp_id) = expected_device_id {
        if peer.device_id != *exp_id {
            let _ = stream
                .send_error(
                    ErrorCode::PairingVerificationFailed,
                    "peer device_id does not match pairing target",
                )
                .await;
            let _ = stream.shutdown().await;
            return Err(CoreError::new(
                ErrorCode::PairingVerificationFailed,
                format!(
                    "peer device_id '{}' does not match expected '{}'",
                    peer.device_id, exp_id
                ),
            ));
        }
    }

    // Remember this peer in the live device table so immediate post-pairing transfers
    // can resolve its LAN endpoint without requiring a separate probe.
    let trust = core.store.get_trust_record(&peer.device_id).await?;
    let (trust_level, key_mismatch) = evaluate_trust_status(
        trust.as_ref(),
        Some(&peer.identity_public_key),
        Some(&peer.key_fingerprint),
    );
    let peer_device = {
        let mut state = core.state.lock().await;
        let obs = DiscoveredEndpoint {
            display_name: peer.display_name.clone(),
            device_kind: peer.device_kind,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Dazzdrop,
                protocol_peer_id: peer.device_id.clone(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some(canonical_hint),
                verification_hint: Some(peer.key_fingerprint.clone()),
                last_seen_at: now,
            },
            correlation: Some(CorrelationSignal::LocalUnicastIp(addr.ip().to_string())),
            public_key: Some(peer.identity_public_key.clone()),
            key_fingerprint: Some(peer.key_fingerprint.clone()),
            trust_level,
            key_mismatch,
        };
        state
            .discovered_observations
            .insert((ProtocolKind::Dazzdrop, peer.device_id.clone()), obs);
        recompute_devices_and_emit(&mut state, now, "goodbye");
        state.devices.get(&peer.device_id).cloned()
    };

    let (reader, writer) = stream.into_split();
    let session = Arc::new(LivePairingSession {
        pairing_id: pairing_id.clone(),
        peer: peer.clone(),
        sas_code: sas_code.clone(),
        paired_via,
        expires_at,
        writer: AsyncMutex::new(Some(writer)),
        status: AsyncMutex::new(PairingSessionStatus::default()),
        notify: Notify::new(),
    });

    {
        let mut state = core.state.lock().await;
        state
            .pending_pairings
            .insert(pairing_id.clone(), Arc::clone(&session));
    }

    tokio::spawn(run_pairing_reader_loop(
        Arc::clone(core),
        Arc::clone(&session),
        reader,
    ));

    Ok(json!({
        "pairing_id": pairing_id,
        "peer_device_id": peer.device_id,
        "peer_display_name": peer.display_name,
        "peer_key_fingerprint": peer.key_fingerprint,
        "key_fingerprint": peer.key_fingerprint,
        "sas_code": sas_code,
        "expires_at": expires_at,
        "peer_device": peer_device,
    }))
}

pub(crate) async fn pairing_confirm(
    core: &Arc<EngineCore>,
    pairing_id: &str,
    expected_key_fingerprint: Option<&str>,
) -> CoreResult<Value> {
    let pairing_id = pairing_id.trim();
    if pairing_id.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "pairing_id must not be empty",
        ));
    }

    let session = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        state.pending_pairings.get(pairing_id).cloned()
    }
    .ok_or_else(|| {
        CoreError::new(
            ErrorCode::PeerNotFound,
            format!("active pairing session '{pairing_id}' not found"),
        )
    })?;

    if current_timestamp_ms() > session.expires_at {
        fail_pairing_session(core, &session, ErrorCode::PairingCodeExpired).await;
        return Err(CoreError::new(
            ErrorCode::PairingCodeExpired,
            format!("pairing session '{pairing_id}' has expired"),
        ));
    }

    if let Some(expected_fp) = expected_key_fingerprint {
        let trimmed = expected_fp.trim();
        if trimmed.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "expected_key_fingerprint must not be empty when provided",
            ));
        }
        if trimmed != session.peer.key_fingerprint {
            return Err(CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!(
                    "expected_key_fingerprint '{}' does not match active pairing peer fingerprint '{}'",
                    trimmed, session.peer.key_fingerprint
                ),
            ));
        }
    }

    // Send our PairConfirm(approved = true) frame over the encrypted channel.
    let should_send = {
        let mut st = session.status.lock().await;
        if let Some(err_code) = st.failed {
            return Err(CoreError::new(
                err_code,
                format!("pairing session '{pairing_id}' already failed ({err_code})"),
            ));
        }
        if let Some(ref rec) = st.trust_record {
            return serde_json::to_value(rec).map_err(|err| {
                CoreError::new(ErrorCode::InternalError, format!("serialize error: {err}"))
            });
        }
        let first_confirm = !st.local_confirmed;
        st.local_confirmed = true;
        first_confirm
    };

    if should_send {
        let mut writer_guard = session.writer.lock().await;
        if let Some(ref mut writer) = *writer_guard {
            let payload = PairConfirmPayload {
                pairing_id: session.pairing_id.clone(),
                approved: true,
            };
            writer
                .send_json(WireFrameKind::PairConfirm, &payload)
                .await?;
        }
    }

    // Check if remote already confirmed, or wait briefly for a concurrent remote confirmation.
    if let Some(record) = try_finalize_pairing(core, &session).await? {
        return serde_json::to_value(&record).map_err(|err| {
            CoreError::new(ErrorCode::InternalError, format!("serialize error: {err}"))
        });
    }

    // Wait briefly in case both peers confirm concurrently (`tokio::join!`), without
    // deadlocking sequential callers.
    let notified = session.notify.notified();
    let _ = tokio::time::timeout(PAIRING_CONFIRM_GRACE_WAIT, notified).await;

    {
        let st = session.status.lock().await;
        if let Some(err_code) = st.failed {
            return Err(CoreError::new(
                err_code,
                format!("pairing session '{pairing_id}' failed: {err_code}"),
            ));
        }
        if let Some(ref rec) = st.trust_record {
            return serde_json::to_value(rec).map_err(|err| {
                CoreError::new(ErrorCode::InternalError, format!("serialize error: {err}"))
            });
        }
    }

    if let Some(record) = try_finalize_pairing(core, &session).await? {
        return serde_json::to_value(&record).map_err(|err| {
            CoreError::new(ErrorCode::InternalError, format!("serialize error: {err}"))
        });
    }

    Ok(json!({
        "pairing_id": session.pairing_id,
        "status": "confirmed_waiting_peer",
        "device_id": session.peer.device_id,
        "key_fingerprint": session.peer.key_fingerprint,
        "sas_code": session.sas_code,
    }))
}

pub(crate) async fn pairing_reject(core: &Arc<EngineCore>, pairing_id: &str) -> CoreResult<Value> {
    let pairing_id = pairing_id.trim();
    if pairing_id.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "pairing_id must not be empty",
        ));
    }

    let session = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        state.pending_pairings.get(pairing_id).cloned()
    }
    .ok_or_else(|| {
        CoreError::new(
            ErrorCode::PeerNotFound,
            format!("active pairing session '{pairing_id}' not found"),
        )
    })?;

    {
        let mut writer_guard = session.writer.lock().await;
        if let Some(mut writer) = writer_guard.take() {
            let payload = PairConfirmPayload {
                pairing_id: session.pairing_id.clone(),
                approved: false,
            };
            let _ = writer.send_json(WireFrameKind::PairConfirm, &payload).await;
            let _ = writer.shutdown().await;
        }
    }

    fail_pairing_session(core, &session, ErrorCode::PairingRejectedByUser).await;

    Ok(json!({
        "pairing_id": pairing_id,
        "status": "rejected",
    }))
}

async fn handle_incoming_pairing_stream(core: Arc<EngineCore>, mut stream: EncryptedPeerStream) {
    let peer = stream.peer().clone();
    let sas_code = stream.sas_code().to_string();

    if let Ok(Some(rec)) = core.store.get_trust_record(&peer.device_id).await {
        if rec.trust_level == TrustLevel::Blocked {
            let _ = stream
                .send_error(ErrorCode::TrustPeerBlocked, "peer is blocked")
                .await;
            let _ = stream.shutdown().await;
            return;
        }
    }

    let now = current_timestamp_ms();
    let (pairing_id, paired_via, expires_at) = {
        let mut state = core.state.lock().await;
        if state.shutting_down {
            let _ = stream.shutdown().await;
            return;
        }
        state
            .pending_invitations
            .retain(|_, inv| inv.invitation.expires_at > now);

        // Reuse the active pending invitation's pairing_id if one exists so QR flows
        // share the same pairing_id on both peers.
        let matching_inv = state
            .pending_invitations
            .values()
            .max_by_key(|inv| inv.created_at)
            .map(|inv| (inv.invitation.pairing_id.clone(), inv.invitation.expires_at));

        if let Some((pid, exp)) = matching_inv {
            state.pending_invitations.remove(&pid);
            (pid, "qr".to_string(), exp)
        } else {
            (
                Uuid::new_v4().to_string(),
                "sas".to_string(),
                now.saturating_add(u64::from(DEFAULT_PAIRING_TTL_SECONDS) * 1000),
            )
        }
    };

    let (reader, writer) = stream.into_split();
    let session = Arc::new(LivePairingSession {
        pairing_id: pairing_id.clone(),
        peer: peer.clone(),
        sas_code: sas_code.clone(),
        paired_via,
        expires_at,
        writer: AsyncMutex::new(Some(writer)),
        status: AsyncMutex::new(PairingSessionStatus::default()),
        notify: Notify::new(),
    });

    let peer_device = build_transient_peer_device(&peer, TrustLevel::Untrusted, false, now);
    {
        let mut state = core.state.lock().await;
        state
            .pending_pairings
            .insert(pairing_id.clone(), Arc::clone(&session));
        state.events.broadcast(
            now,
            EventKind::PairingRequested,
            json!({
                "pairing_id": pairing_id,
                "peer_device": peer_device,
                "peer_device_id": peer.device_id,
                "peer_display_name": peer.display_name,
                "key_fingerprint": peer.key_fingerprint,
                "peer_key_fingerprint": peer.key_fingerprint,
                "sas_code": sas_code,
                "channel": ChannelKind::LanDirect,
                "expires_at": expires_at,
            }),
        );
    }

    run_pairing_reader_loop(core, session, reader).await;
}

async fn run_pairing_reader_loop(
    core: Arc<EngineCore>,
    session: Arc<LivePairingSession>,
    mut reader: EncryptedPeerReader,
) {
    let now = current_timestamp_ms();
    let remaining_ms = session.expires_at.saturating_sub(now);
    let wait_dur = Duration::from_millis(remaining_ms.max(100));

    match reader.recv_frame_with_timeout(wait_dur).await {
        Ok((WireFrameKind::PairConfirm, payload)) => {
            match decode_json_payload::<PairConfirmPayload>(&payload) {
                Ok(confirm) if confirm.approved => {
                    {
                        let mut st = session.status.lock().await;
                        st.remote_confirmed = true;
                    }
                    let _ = try_finalize_pairing(&core, &session).await;
                    session.notify.notify_waiters();
                }
                Ok(_) => {
                    fail_pairing_session(&core, &session, ErrorCode::PairingRejectedByUser).await;
                }
                Err(_) => {
                    fail_pairing_session(&core, &session, ErrorCode::ProtocolMalformedFrame).await;
                }
            }
        }
        Ok((WireFrameKind::Error, payload)) => {
            let code = decode_json_payload::<WireErrorPayload>(&payload)
                .map(|e| e.code)
                .unwrap_or(ErrorCode::PairingVerificationFailed);
            fail_pairing_session(&core, &session, code).await;
        }
        Ok(_) => {
            fail_pairing_session(&core, &session, ErrorCode::ProtocolMalformedFrame).await;
        }
        Err(err) => {
            let code = if err.code == ErrorCode::TimeoutTransferIdle {
                ErrorCode::PairingCodeExpired
            } else {
                err.code
            };
            fail_pairing_session(&core, &session, code).await;
        }
    }
}

async fn try_finalize_pairing(
    core: &EngineCore,
    session: &Arc<LivePairingSession>,
) -> CoreResult<Option<TrustRecord>> {
    {
        let mut st = session.status.lock().await;
        if st.completed {
            return Ok(st.trust_record.clone());
        }
        if st.failed.is_some() || !(st.local_confirmed && st.remote_confirmed) {
            return Ok(None);
        }
        st.completed = true;
    }

    let now = current_timestamp_ms();
    let existing = core.store.get_trust_record(&session.peer.device_id).await?;
    let created_at = existing.as_ref().map_or(now, |r| r.created_at);

    let record = TrustRecord {
        device_id: session.peer.device_id.clone(),
        display_name_snapshot: session.peer.display_name.clone(),
        device_kind: session.peer.device_kind,
        pinned_public_key: Some(session.peer.identity_public_key.clone()),
        key_fingerprint: Some(session.peer.key_fingerprint.clone()),
        trust_level: TrustLevel::Trusted,
        paired_via: Some(session.paired_via.clone()),
        paired_at: Some(now),
        created_at,
        updated_at: now,
        last_verified_at: Some(now),
        last_lan_endpoints: existing.map(|r| r.last_lan_endpoints).unwrap_or_default(),
    };

    core.store
        .upsert_trust_record(ProtocolKind::Dazzdrop, &record)
        .await?;

    {
        let mut st = session.status.lock().await;
        st.trust_record = Some(record.clone());
    }
    session.notify.notify_waiters();

    // Cleanly close stream writer and remove from pending_pairings.
    if let Some(mut writer) = session.writer.lock().await.take() {
        let _ = writer.shutdown().await;
    }

    let record_json = serde_json::to_value(&record).unwrap_or(Value::Null);
    {
        let mut state = core.state.lock().await;
        state.pending_pairings.remove(&session.pairing_id);
        if let Some(obs) = state
            .discovered_observations
            .get_mut(&(ProtocolKind::Dazzdrop, session.peer.device_id.clone()))
        {
            obs.public_key = Some(session.peer.identity_public_key.clone());
            obs.key_fingerprint = Some(session.peer.key_fingerprint.clone());
            obs.trust_level = TrustLevel::Trusted;
            obs.key_mismatch = false;
            recompute_devices_and_emit(&mut state, now, "goodbye");
        }
        state.events.broadcast(
            now,
            EventKind::PairingCompleted,
            json!({
                "pairing_id": session.pairing_id,
                "device_id": session.peer.device_id,
                "trust_record": record_json,
            }),
        );
    }

    Ok(Some(record))
}

async fn fail_pairing_session(
    core: &EngineCore,
    session: &Arc<LivePairingSession>,
    error_code: ErrorCode,
) {
    let should_emit = {
        let mut st = session.status.lock().await;
        if st.completed || st.failed.is_some() {
            false
        } else {
            st.failed = Some(error_code);
            true
        }
    };
    session.notify.notify_waiters();

    if let Some(mut writer) = session.writer.lock().await.take() {
        let _ = writer.shutdown().await;
    }

    if should_emit {
        let now = current_timestamp_ms();
        let mut state = core.state.lock().await;
        state.pending_pairings.remove(&session.pairing_id);
        state.events.broadcast(
            now,
            EventKind::PairingFailed,
            json!({
                "pairing_id": session.pairing_id,
                "device_id": session.peer.device_id,
                "error_code": error_code,
            }),
        );
    }
}

// -----------------------------------------------------------------------------
// Outgoing Transfers (submit_draft & create_and_send)
// -----------------------------------------------------------------------------

/// Expands any `ItemKind::Directory` items recursively into sanitized relative
/// paths, rejects symlinks (`PATH_SYMLINK_REJECTED`) and missing files
/// (`STORAGE_ITEM_NOT_FOUND`), and computes exact byte sizes.
pub(crate) fn expand_and_validate_outgoing_items(
    transfer_id: &str,
    items: &[TransferItem],
) -> CoreResult<Vec<TransferItem>> {
    if items.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "transfer must contain at least one item",
        ));
    }

    let mut expanded = Vec::with_capacity(items.len());
    for item in items {
        match item.kind {
            ItemKind::File => {
                let src = item.source_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::InvalidArgument,
                        "file transfer item is missing source_path",
                    )
                })?;
                let path = Path::new(src);
                let meta = inspect_source_no_symlink(path)?;
                if !meta.is_file() {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!("source_path '{}' is not a regular file", path.display()),
                    ));
                }
                let rel = match item.relative_path.as_deref() {
                    Some(r) => sanitize_relative_path(r)?,
                    None => sanitize_relative_path(&item.name)?,
                };
                let mut cloned = item.clone();
                cloned.transfer_id = transfer_id.to_string();
                cloned.relative_path = Some(rel);
                cloned.size_bytes = meta.len();
                cloned.transferred_bytes = 0;
                expanded.push(cloned);
            }
            ItemKind::Directory => {
                let src = item.source_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::InvalidArgument,
                        "directory transfer item is missing source_path",
                    )
                })?;
                let root_path = Path::new(src);
                let meta = inspect_source_no_symlink(root_path)?;
                if !meta.is_dir() {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!("source_path '{}' is not a directory", root_path.display()),
                    ));
                }
                let base_rel = match item.relative_path.as_deref() {
                    Some(r) => sanitize_relative_path(r)?,
                    None => sanitize_relative_path(&item.name)?,
                };
                expanded.push(TransferItem {
                    item_id: item.item_id.clone(),
                    transfer_id: transfer_id.to_string(),
                    kind: ItemKind::Directory,
                    name: item.name.clone(),
                    relative_path: Some(base_rel.clone()),
                    mime_type: None,
                    size_bytes: 0,
                    transferred_bytes: 0,
                    sha256: None,
                    inline_text: None,
                    source_path: Some(src.to_string()),
                    final_path: None,
                    conflict_resolution: None,
                    is_clipboard_snapshot: false,
                    thumbnail: None,
                });
                walk_directory_recursive(transfer_id, root_path, &base_rel, &mut expanded)?;
            }
            ItemKind::Text | ItemKind::Link => {
                let text = item
                    .inline_text
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!("inline_text is required for '{}' item", item.kind),
                        )
                    })?;
                if text.len() > MAX_INLINE_TEXT_BYTES {
                    return Err(CoreError::new(
                        ErrorCode::ManifestLimitExceeded,
                        format!(
                            "inline {} payload ({} bytes) exceeds limit {}",
                            item.kind,
                            text.len(),
                            MAX_INLINE_TEXT_BYTES
                        ),
                    ));
                }
                let mut cloned = item.clone();
                cloned.transfer_id = transfer_id.to_string();
                cloned.relative_path = None;
                cloned.size_bytes = text.len() as u64;
                cloned.transferred_bytes = 0;
                expanded.push(cloned);
            }
        }
    }

    if expanded.len() > MAX_MANIFEST_ITEMS {
        return Err(CoreError::new(
            ErrorCode::ManifestLimitExceeded,
            format!(
                "transfer item count {} exceeds maximum {}",
                expanded.len(),
                MAX_MANIFEST_ITEMS
            ),
        ));
    }

    Ok(expanded)
}

fn inspect_source_no_symlink(path: &Path) -> CoreResult<fs::Metadata> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CoreError::new(
                    ErrorCode::PathSymlinkRejected,
                    format!(
                        "source path '{}' is a symlink and is rejected",
                        path.display()
                    ),
                ));
            }
            Ok(meta)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Err(CoreError::new(
            ErrorCode::StorageItemNotFound,
            format!("source path '{}' not found", path.display()),
        )),
        Err(err) => Err(CoreError::new(
            ErrorCode::StorageIoError,
            format!("failed to inspect source path '{}': {err}", path.display()),
        )),
    }
}

fn walk_directory_recursive(
    transfer_id: &str,
    dir_path: &Path,
    rel_prefix: &str,
    out: &mut Vec<TransferItem>,
) -> CoreResult<()> {
    let entries = fs::read_dir(dir_path).map_err(|err| {
        let code = if err.kind() == ErrorKind::NotFound {
            ErrorCode::StorageItemNotFound
        } else {
            ErrorCode::StorageIoError
        };
        CoreError::new(
            code,
            format!("failed to read directory '{}': {err}", dir_path.display()),
        )
    })?;

    let mut children: Vec<(String, PathBuf)> = Vec::new();
    for entry_res in entries {
        let entry = entry_res.map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed reading directory entry: {err}"),
            )
        })?;
        let name = entry
            .file_name()
            .to_str()
            .map(str::to_string)
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::PathInvalidName,
                    format!("non-UTF-8 entry in '{}'", dir_path.display()),
                )
            })?;
        children.push((name, entry.path()));
    }
    children.sort_by(|a, b| a.0.cmp(&b.0));

    for (entry_name, entry_path) in children {
        let meta = inspect_source_no_symlink(&entry_path)?;
        let child_rel = sanitize_relative_path(&format!("{rel_prefix}/{entry_name}"))?;

        if meta.is_dir() {
            out.push(TransferItem {
                item_id: Uuid::new_v4().to_string(),
                transfer_id: transfer_id.to_string(),
                kind: ItemKind::Directory,
                name: entry_name,
                relative_path: Some(child_rel.clone()),
                mime_type: None,
                size_bytes: 0,
                transferred_bytes: 0,
                sha256: None,
                inline_text: None,
                source_path: Some(entry_path.display().to_string()),
                final_path: None,
                conflict_resolution: None,
                is_clipboard_snapshot: false,
                thumbnail: None,
            });
            walk_directory_recursive(transfer_id, &entry_path, &child_rel, out)?;
        } else if meta.is_file() {
            out.push(TransferItem {
                item_id: Uuid::new_v4().to_string(),
                transfer_id: transfer_id.to_string(),
                kind: ItemKind::File,
                name: entry_name,
                relative_path: Some(child_rel),
                mime_type: None,
                size_bytes: meta.len(),
                transferred_bytes: 0,
                sha256: None,
                inline_text: None,
                source_path: Some(entry_path.display().to_string()),
                final_path: None,
                conflict_resolution: None,
                is_clipboard_snapshot: false,
                thumbnail: None,
            });
        } else {
            return Err(CoreError::new(
                ErrorCode::PathSymlinkRejected,
                format!(
                    "unsupported special file '{}' inside directory transfer",
                    entry_path.display()
                ),
            ));
        }

        if out.len() > MAX_MANIFEST_ITEMS {
            return Err(CoreError::new(
                ErrorCode::ManifestLimitExceeded,
                format!("directory transfer exceeds maximum {MAX_MANIFEST_ITEMS} items"),
            ));
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_outgoing_lan_transfer(
    core: &Arc<EngineCore>,
    client_session_id: &str,
    transfer: Transfer,
    raw_items: Vec<TransferItem>,
    peer_device_id: &str,
    explicit_protocol: Option<ProtocolKind>,
    preferred_channel: Option<ChannelKind>,
    verification_pin: Option<String>,
    detach_on_disconnect: bool,
) -> CoreResult<(Transfer, Vec<TransferItem>)> {
    start_outgoing_lan_transfer_with_resume(
        core,
        client_session_id,
        transfer,
        raw_items,
        peer_device_id,
        explicit_protocol,
        preferred_channel,
        verification_pin,
        detach_on_disconnect,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_outgoing_lan_transfer_with_resume(
    core: &Arc<EngineCore>,
    client_session_id: &str,
    mut transfer: Transfer,
    raw_items: Vec<TransferItem>,
    peer_device_id: &str,
    explicit_protocol: Option<ProtocolKind>,
    preferred_channel: Option<ChannelKind>,
    verification_pin: Option<String>,
    detach_on_disconnect: bool,
    resume_token: Option<String>,
) -> CoreResult<(Transfer, Vec<TransferItem>)> {
    // 1. Resolve target device, protocol, adapter route, and LAN address hint.
    let (device, protocol, adapter_state, allow_relay, offer_timeout_secs, local_info) = {
        let state = core.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down",
            ));
        }
        let device = state.devices.get(peer_device_id).cloned().ok_or_else(|| {
            CoreError::new(
                ErrorCode::PeerNotFound,
                format!("peer device '{peer_device_id}' is not online or discovered"),
            )
        })?;
        let protocol = explicit_protocol
            .or(transfer.target_protocol)
            .unwrap_or(device.preferred_protocol);
        let adapter_state = state.adapters.get(protocol).state();
        (
            device,
            protocol,
            adapter_state,
            state.settings.allow_encrypted_relay,
            state.settings.offer_timeout_seconds,
            local_lan_peer_info(&state.identity),
        )
    };

    // Route LocalSend v2 transfers to `localsend_flow` before DazzDrop-specific checks.
    if protocol == ProtocolKind::Localsend {
        return crate::localsend_flow::start_outgoing_localsend_transfer(
            core,
            client_session_id,
            transfer,
            raw_items,
            device,
            preferred_channel,
            verification_pin,
            detach_on_disconnect,
        )
        .await;
    }

    // Route Quick Share transfers to `quick_share_flow` before DazzDrop-specific checks.
    if protocol == ProtocolKind::QuickShare {
        return crate::quick_share_flow::start_outgoing_quick_share_transfer(
            core,
            client_session_id,
            transfer,
            raw_items,
            device,
            preferred_channel,
            detach_on_disconnect,
        )
        .await;
    }

    // Route AirDrop transfers to `airdrop_flow` before DazzDrop-specific checks.
    if protocol == ProtocolKind::Airdrop {
        return crate::airdrop_flow::start_outgoing_airdrop_transfer(
            core,
            client_session_id,
            transfer,
            raw_items,
            device,
            preferred_channel,
            detach_on_disconnect,
        )
        .await;
    }

    // 2. Check TrustRecord for Blocked before touching disk or dialing.
    let trust = core.store.get_trust_record(peer_device_id).await?;
    if trust
        .as_ref()
        .is_some_and(|r| r.trust_level == TrustLevel::Blocked)
    {
        return Err(CoreError::new(
            ErrorCode::TrustPeerBlocked,
            format!("peer device '{peer_device_id}' is blocked"),
        ));
    }

    // 3. Validate adapter route & expand/validate items (leaving draft untouched on error).
    validate_outgoing_route(
        &device.endpoints,
        &adapter_state,
        preferred_channel,
        &raw_items,
    )?;

    if protocol != ProtocolKind::Dazzdrop {
        return Err(CoreError::new(
            ErrorCode::ChannelUnavailable,
            format!("outgoing LAN transfer for protocol '{protocol}' is not yet implemented"),
        ));
    }

    if preferred_channel == Some(ChannelKind::EncryptedRelay) {
        if !allow_relay {
            return Err(CoreError::new(
                ErrorCode::RelayDisabledByPolicy,
                "encrypted_relay is disabled by policy",
            ));
        }
        return Err(CoreError::new(
            ErrorCode::ChannelUnavailable,
            "encrypted_relay channel is not available in LAN-only mode",
        ));
    }

    let od_endpoint = device
        .endpoints
        .iter()
        .find(|ep| ep.protocol == ProtocolKind::Dazzdrop)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::AdapterProtocolIncompatible,
                format!("peer '{peer_device_id}' does not expose an dazzdrop endpoint"),
            )
        })?;
    let hint = od_endpoint.address_hint.clone().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ChannelUnavailable,
            format!("peer '{peer_device_id}' has no reachable LAN address hint"),
        )
    })?;
    let (addr, _) = resolve_probe_socket_addr(Some(hint), None, None).await?;

    let expanded_items = expand_and_validate_outgoing_items(&transfer.transfer_id, &raw_items)?;
    let total_bytes: u64 = expanded_items
        .iter()
        .try_fold(0u64, |acc, item| acc.checked_add(item.size_bytes))
        .ok_or_else(|| CoreError::new(ErrorCode::InternalError, "transfer total_bytes overflow"))?;

    // 4. Dial peer and verify mutual Ed25519 identity + key-pinning BEFORE offering.
    let mut stream = connect_lan_peer(
        addr,
        local_info,
        &core.keypair,
        HandshakePurpose::Transfer,
        DEFAULT_LAN_HANDSHAKE_TIMEOUT,
    )
    .await?;

    let peer = stream.peer().clone();
    if peer.device_id != peer_device_id {
        let _ = stream
            .send_error(
                ErrorCode::AuthHandshakeFailed,
                "connected peer device_id mismatch",
            )
            .await;
        let _ = stream.shutdown().await;
        return Err(CoreError::new(
            ErrorCode::AuthHandshakeFailed,
            format!(
                "connected peer device_id '{}' does not match target '{}'",
                peer.device_id, peer_device_id
            ),
        ));
    }

    // Re-check trust & pinned key against the cryptographically verified handshake identity.
    let trust = core.store.get_trust_record(&peer.device_id).await?;
    if trust
        .as_ref()
        .is_some_and(|r| r.trust_level == TrustLevel::Blocked)
    {
        let _ = stream.shutdown().await;
        return Err(CoreError::new(
            ErrorCode::TrustPeerBlocked,
            format!("peer '{}' is blocked", peer.device_id),
        ));
    }
    if let Err(err) =
        check_peer_key_pinning(core, &peer, trust.as_ref(), ChannelKind::LanDirect).await
    {
        let _ = stream.send_error(err.code, &err.message).await;
        let _ = stream.shutdown().await;
        return Err(err);
    }

    // 5. Transition Draft -> Offering, persist, register cancel/ownership, spawn driver!
    let now = current_timestamp_ms();
    let offer_timeout = Duration::from_secs(u64::from(offer_timeout_secs.max(1)));
    let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);

    let prev_state = transfer.state;
    transfer.protocol = Some(ProtocolKind::Dazzdrop);
    transfer.channel = Some(ChannelKind::LanDirect);
    transfer.peer_device_id = Some(peer.device_id.clone());
    transfer.peer_display_name = Some(peer.display_name.clone());
    transfer.item_count = expanded_items.len() as u32;
    transfer.total_bytes = total_bytes;
    transfer.transferred_bytes = 0;
    transfer.expires_at = Some(expires_at);

    TransferState::transition_at(&mut transfer, TransferState::Offering, None, now)?;

    let (cancel_tx, cancel_rx) = watch::channel(false);
    {
        let mut state = core.state.lock().await;
        if state.shutting_down {
            let _ = stream.shutdown().await;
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

    let returned_transfer = transfer.clone();
    let returned_items = expanded_items.clone();

    tokio::spawn(run_outgoing_lan_transfer(
        Arc::clone(core),
        transfer,
        expanded_items,
        stream,
        cancel_rx,
        offer_timeout,
        resume_token,
    ));

    Ok((returned_transfer, returned_items))
}

async fn run_outgoing_lan_transfer(
    core: Arc<EngineCore>,
    mut transfer: Transfer,
    mut items: Vec<TransferItem>,
    mut stream: EncryptedPeerStream,
    mut cancel_rx: watch::Receiver<bool>,
    offer_timeout: Duration,
    outbound_resume_token: Option<String>,
) {
    let transfer_id = transfer.transfer_id.clone();

    let mut sanitized_thumbs: Vec<Option<dazzdrop_core::ItemThumbnail>> =
        items.iter().map(|it| it.thumbnail.clone()).collect();
    sanitize_batch_thumbnails(sanitized_thumbs.iter_mut());

    let wire_items: Vec<WireOfferItem> = items
        .iter()
        .zip(sanitized_thumbs.into_iter())
        .map(|(it, thumb)| WireOfferItem {
            item_id: it.item_id.clone(),
            kind: it.kind,
            name: it.name.clone(),
            relative_path: it.relative_path.clone(),
            size_bytes: it.size_bytes,
            mime_type: it.mime_type.clone(),
            // Stream text/link payloads after acceptance; never expose source_path.
            inline_text: None,
            sha256: it.sha256.clone(),
            thumbnail: thumb,
        })
        .collect();

    let offer = OfferPayload {
        transfer_id: transfer_id.clone(),
        items: wire_items,
        total_bytes: transfer.total_bytes,
        is_clipboard_snapshot: items.iter().any(|it| it.is_clipboard_snapshot),
        resume_token: outbound_resume_token,
    };

    if let Err(err) = stream.send_json(WireFrameKind::Offer, &offer).await {
        finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
        let _ = stream.shutdown().await;
        return;
    }

    // Await OfferAccept / OfferReject / Cancel / Error / timeout.
    let decision = tokio::select! {
        biased;
        _ = wait_for_flag(&mut cancel_rx) => {
            let _ = stream.send_cancel(&transfer_id, ErrorCode::TransferCancelledLocal).await;
            let _ = stream.shutdown().await;
            finalize_transfer_cancelled(&core, &mut transfer, ErrorCode::TransferCancelledLocal, "transfer cancelled locally").await;
            return;
        }
        res = tokio::time::timeout(offer_timeout, stream.recv_frame()) => res,
    };

    let (accepted_item_set, resume_map) = match decision {
        Err(_) => {
            let _ = stream
                .send_cancel(&transfer_id, ErrorCode::TimeoutOfferExpired)
                .await;
            let _ = stream.shutdown().await;
            finalize_transfer_expired(&core, &mut transfer).await;
            return;
        }
        Ok(Err(err)) => {
            finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
            let _ = stream.shutdown().await;
            return;
        }
        Ok(Ok((WireFrameKind::OfferAccept, payload))) => {
            match decode_json_payload::<OfferAcceptPayload>(&payload) {
                Ok(acc) if acc.transfer_id == transfer_id => {
                    if let Some(tok) = acc.resume_token {
                        if let Some(peer_id) = transfer.peer_device_id.clone() {
                            let now = current_timestamp_ms();
                            let mut state = core.state.lock().await;
                            state
                                .sender_resume_entries
                                .retain(|_, e| e.expires_at > now);
                            state.sender_resume_entries.insert(
                                transfer_id.clone(),
                                SenderResumeEntry {
                                    resume_token: tok,
                                    peer_device_id: peer_id,
                                    channel: transfer.channel.unwrap_or(ChannelKind::LanDirect),
                                    expires_at: now.saturating_add(DEFAULT_RESUME_TTL_MS),
                                },
                            );
                        }
                    }
                    let accepted_set: Option<HashSet<String>> =
                        acc.accepted_item_ids.map(|ids| ids.into_iter().collect());
                    let resume_by_id: HashMap<String, WireItemResumeState> = acc
                        .resume_items
                        .into_iter()
                        .map(|r| (r.item_id.clone(), r))
                        .collect();
                    (accepted_set, resume_by_id)
                }
                _ => {
                    finalize_transfer_failure(
                        &core,
                        &mut transfer,
                        ErrorCode::ProtocolMalformedFrame,
                        Some("invalid OFFER_ACCEPT payload".to_string()),
                    )
                    .await;
                    let _ = stream.shutdown().await;
                    return;
                }
            }
        }
        Ok(Ok((WireFrameKind::OfferReject, payload))) => {
            let reason = decode_json_payload::<OfferRejectPayload>(&payload)
                .map(|r| r.reason_code)
                .unwrap_or(ErrorCode::TransferRejectedByUser);
            let _ = stream.shutdown().await;
            if reason == ErrorCode::TimeoutOfferExpired {
                finalize_transfer_expired(&core, &mut transfer).await;
            } else if matches!(
                reason,
                ErrorCode::TransferRejectedByUser
                    | ErrorCode::TransferRejectedByPolicy
                    | ErrorCode::TrustPeerBlocked
            ) {
                finalize_transfer_rejected(&core, &mut transfer, reason).await;
            } else {
                finalize_transfer_failure(
                    &core,
                    &mut transfer,
                    reason,
                    Some(format!("remote peer rejected offer: {reason}")),
                )
                .await;
            }
            return;
        }
        Ok(Ok((WireFrameKind::Cancel, _))) => {
            let _ = stream.shutdown().await;
            finalize_transfer_cancelled(
                &core,
                &mut transfer,
                ErrorCode::TransferCancelledRemote,
                "remote peer cancelled transfer",
            )
            .await;
            return;
        }
        Ok(Ok((WireFrameKind::Error, payload))) => {
            let (code, msg) = decode_json_payload::<WireErrorPayload>(&payload)
                .map(|e| (e.code, e.message))
                .unwrap_or((
                    ErrorCode::ProtocolMalformedFrame,
                    "remote error".to_string(),
                ));
            let _ = stream.shutdown().await;
            finalize_transfer_failure(&core, &mut transfer, code, Some(msg)).await;
            return;
        }
        Ok(Ok((other, _))) => {
            let _ = stream.shutdown().await;
            finalize_transfer_failure(
                &core,
                &mut transfer,
                ErrorCode::ProtocolMalformedFrame,
                Some(format!(
                    "unexpected frame {other} waiting for offer decision"
                )),
            )
            .await;
            return;
        }
    };

    // Transition Offering -> Transferring.
    if !transition_and_persist(
        &core,
        &mut transfer,
        TransferState::Transferring,
        None,
        None,
    )
    .await
    {
        let _ = stream.shutdown().await;
        return;
    }

    // Stream all items with coalesced transfer.progress updates.
    let total_items = items.len() as u32;
    let (progress_tx, progress_handle) =
        spawn_progress_emitter(Arc::clone(&core), transfer_id.clone(), total_items);
    let mut base_transferred: u64 = 0;
    let mut completed_items: u32 = 0;

    for item in &mut items {
        if let Some(ref allowed) = accepted_item_set {
            if !allowed.contains(&item.item_id) {
                item.conflict_resolution = Some(ConflictResolution::Skipped);
                item.transferred_bytes = 0;
                completed_items = completed_items.saturating_add(1);
                let _ = core.store.upsert_transfer_item(item).await;
                continue;
            }
        }

        let mut on_progress = |tick: TransferProgressTick| {
            let _ = progress_tx.send(ProgressSignal {
                tick,
                completed_items,
                force_flush: false,
            });
        };

        let item_res = match item.kind {
            ItemKind::File => match src_path_result(item.source_path.as_deref()) {
                Ok(path) => {
                    let (resume_offset, expected_prefix) = resume_map
                        .get(&item.item_id)
                        .map(|r| (r.verified_offset, Some(r.prefix_sha256.as_str())))
                        .unwrap_or((0, None));
                    stream_outgoing_file_from_offset(
                        &mut stream,
                        &transfer_id,
                        &item.item_id,
                        path,
                        resume_offset,
                        expected_prefix,
                        transfer.total_bytes,
                        base_transferred,
                        &mut cancel_rx,
                        &mut on_progress,
                    )
                    .await
                }
                Err(e) => Err(e),
            },
            ItemKind::Directory => Ok((String::new(), 0)),
            ItemKind::Text | ItemKind::Link => {
                let text_bytes = item.inline_text.as_deref().unwrap_or_default().as_bytes();
                stream_outgoing_bytes(
                    &mut stream,
                    &transfer_id,
                    &item.item_id,
                    text_bytes,
                    transfer.total_bytes,
                    base_transferred,
                    &mut cancel_rx,
                    &mut on_progress,
                )
                .await
            }
        };

        match item_res {
            Ok((sha, sent)) => {
                if !sha.is_empty() {
                    item.sha256 = Some(sha);
                }
                item.transferred_bytes = sent;
                base_transferred = base_transferred.saturating_add(sent);
                completed_items = completed_items.saturating_add(1);
                let _ = core.store.upsert_transfer_item(item).await;
                let _ = progress_tx.send(ProgressSignal {
                    tick: TransferProgressTick {
                        transfer_id: transfer_id.clone(),
                        item_id: item.item_id.clone(),
                        bytes_transferred: base_transferred,
                        total_bytes: transfer.total_bytes,
                    },
                    completed_items,
                    force_flush: true,
                });
            }
            Err(err) => {
                drop(progress_tx);
                let _ = progress_handle.await;
                let _ = stream.shutdown().await;
                if err.code == ErrorCode::TransferCancelledLocal {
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
                    finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message))
                        .await;
                }
                return;
            }
        }
    }

    // Drain progress emitter BEFORE emitting Verifying / Completed events (`specs/protocol.md` §3.3).
    drop(progress_tx);
    let _ = progress_handle.await;

    transfer.transferred_bytes = base_transferred;
    if !transition_and_persist(&core, &mut transfer, TransferState::Verifying, None, None).await {
        let _ = stream.shutdown().await;
        return;
    }

    // Send TransferFinish and await TransferFinishAck.
    let finish_payload = TransferFinishPayload {
        transfer_id: transfer_id.clone(),
    };
    if let Err(err) = stream
        .send_json(WireFrameKind::TransferFinish, &finish_payload)
        .await
    {
        finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
        let _ = stream.shutdown().await;
        return;
    }

    let ack_res = tokio::select! {
        biased;
        _ = wait_for_flag(&mut cancel_rx) => {
            let _ = stream.send_cancel(&transfer_id, ErrorCode::TransferCancelledLocal).await;
            let _ = stream.shutdown().await;
            finalize_transfer_cancelled(&core, &mut transfer, ErrorCode::TransferCancelledLocal, "transfer cancelled locally").await;
            return;
        }
        res = stream.recv_frame_with_timeout(Duration::from_secs(30)) => res,
    };

    match ack_res {
        Ok((WireFrameKind::TransferFinishAck, payload)) => {
            match decode_json_payload::<TransferFinishAckPayload>(&payload) {
                Ok(ack) if ack.transfer_id == transfer_id => {
                    let _ = stream.shutdown().await;
                    finalize_transfer_completed(&core, &mut transfer, &items).await;
                }
                _ => {
                    let _ = stream.shutdown().await;
                    finalize_transfer_failure(
                        &core,
                        &mut transfer,
                        ErrorCode::ProtocolMalformedFrame,
                        Some("invalid TRANSFER_FINISH_ACK payload".to_string()),
                    )
                    .await;
                }
            }
        }
        Ok((WireFrameKind::Cancel, _)) => {
            let _ = stream.shutdown().await;
            finalize_transfer_cancelled(
                &core,
                &mut transfer,
                ErrorCode::TransferCancelledRemote,
                "remote peer cancelled transfer",
            )
            .await;
        }
        Ok((WireFrameKind::Error, payload)) => {
            let (code, msg) = decode_json_payload::<WireErrorPayload>(&payload)
                .map(|e| (e.code, e.message))
                .unwrap_or((
                    ErrorCode::ProtocolMalformedFrame,
                    "remote error during verification".to_string(),
                ));
            let _ = stream.shutdown().await;
            finalize_transfer_failure(&core, &mut transfer, code, Some(msg)).await;
        }
        Ok((other, _)) => {
            let _ = stream.shutdown().await;
            finalize_transfer_failure(
                &core,
                &mut transfer,
                ErrorCode::ProtocolMalformedFrame,
                Some(format!("expected TRANSFER_FINISH_ACK frame, got {other}")),
            )
            .await;
        }
        Err(err) => {
            let _ = stream.shutdown().await;
            finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
        }
    }
}

fn src_path_result(path: Option<&str>) -> CoreResult<&Path> {
    path.map(Path::new).ok_or_else(|| {
        CoreError::new(
            ErrorCode::StorageItemNotFound,
            "missing source_path for file item",
        )
    })
}

// -----------------------------------------------------------------------------
// Incoming LAN Server Loop & Incoming Transfer Handler
// -----------------------------------------------------------------------------

pub(crate) async fn run_incoming_lan_loop(
    core: Arc<EngineCore>,
    mut incoming_rx: mpsc::UnboundedReceiver<EncryptedPeerStream>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            biased;
            _ = wait_for_flag(&mut shutdown_rx) => break,
            maybe_stream = incoming_rx.recv() => {
                let Some(stream) = maybe_stream else {
                    break;
                };
                if core.is_shutting_down() {
                    drop(stream);
                    continue;
                }
                let core_clone = Arc::clone(&core);
                tokio::spawn(async move {
                    match stream.peer().purpose {
                        HandshakePurpose::Pair => {
                            handle_incoming_pairing_stream(core_clone, stream).await;
                        }
                        HandshakePurpose::Transfer => {
                            handle_incoming_transfer_stream(core_clone, stream).await;
                        }
                    }
                });
            }
        }
    }
}

async fn handle_incoming_transfer_stream(core: Arc<EngineCore>, mut stream: EncryptedPeerStream) {
    let peer = stream.peer().clone();
    let trust = core
        .store
        .get_trust_record(&peer.device_id)
        .await
        .ok()
        .flatten();

    // 1. Immediately detect pinned key mismatch and abort with TRUST_KEY_MISMATCH.
    if let Err(err) =
        check_peer_key_pinning(&core, &peer, trust.as_ref(), ChannelKind::LanDirect).await
    {
        let _ = stream.send_error(err.code, &err.message).await;
        let _ = stream.shutdown().await;
        return;
    }

    // 2. Read the initial Offer frame. Clean EOF before Offer means this was a
    //    `probe_lan_peer` connection — exit silently without creating a Transfer!
    let (kind, payload) = match stream
        .recv_frame_with_timeout(DEFAULT_LAN_HANDSHAKE_TIMEOUT)
        .await
    {
        Ok(frame) => frame,
        Err(err) if err.code == ErrorCode::ConnectionReset => {
            let _ = stream.shutdown().await;
            return;
        }
        Err(_) => {
            let _ = stream.shutdown().await;
            return;
        }
    };

    if kind != WireFrameKind::Offer {
        let _ = stream
            .send_error(
                ErrorCode::ProtocolMalformedFrame,
                format!("expected OFFER frame, got {kind}"),
            )
            .await;
        let _ = stream.shutdown().await;
        return;
    }

    let offer: OfferPayload = match decode_json_payload(&payload) {
        Ok(o) => o,
        Err(err) => {
            let _ = stream.send_error(err.code, err.message).await;
            let _ = stream.shutdown().await;
            return;
        }
    };

    // 3. Reject blocked peers immediately with OfferReject(TRUST_PEER_BLOCKED)
    //    without creating any incoming Transfer record (`specs/protocol.md` §6.5).
    let (trust_level, key_mismatch) = evaluate_trust_status(
        trust.as_ref(),
        Some(&peer.identity_public_key),
        Some(&peer.key_fingerprint),
    );
    if trust_level == TrustLevel::Blocked {
        let _ = stream
            .send_json(
                WireFrameKind::OfferReject,
                &OfferRejectPayload {
                    transfer_id: offer.transfer_id,
                    reason_code: ErrorCode::TrustPeerBlocked,
                },
            )
            .await;
        let _ = stream.shutdown().await;
        return;
    }

    // 4. Validate Offer manifest and EVERY item's relative_path (`specs/protocol.md` §6.2).
    if let Err(err) = validate_incoming_offer(&offer) {
        let _ = stream
            .send_json(
                WireFrameKind::OfferReject,
                &OfferRejectPayload {
                    transfer_id: offer.transfer_id,
                    reason_code: err.code,
                },
            )
            .await;
        let _ = stream.shutdown().await;
        return;
    }

    // 5. Evaluate AutoAcceptPolicy via dazzdrop-core's canonical policy gate.
    let settings = {
        let state = core.state.lock().await;
        if state.shutting_down {
            let _ = stream.shutdown().await;
            return;
        }
        state.settings.clone()
    };

    let auto_accept = match can_auto_accept_incoming(
        ProtocolKind::Dazzdrop,
        settings.auto_accept_policy,
        peer.device_kind,
        trust_level,
        key_mismatch,
        offer.total_bytes,
        settings.max_auto_accept_bytes,
        false,
    ) {
        Ok(auto) => auto,
        Err(err) => {
            let _ = stream
                .send_json(
                    WireFrameKind::OfferReject,
                    &OfferRejectPayload {
                        transfer_id: offer.transfer_id,
                        reason_code: err.code,
                    },
                )
                .await;
            let _ = stream.shutdown().await;
            return;
        }
    };

    let now = current_timestamp_ms();
    let offer_timeout = Duration::from_secs(u64::from(settings.offer_timeout_seconds.max(1)));
    let expires_at = now.saturating_add(offer_timeout.as_millis() as u64);

    let mut items: Vec<TransferItem> = offer
        .items
        .iter()
        .map(|wi| TransferItem {
            item_id: wi.item_id.clone(),
            transfer_id: offer.transfer_id.clone(),
            kind: wi.kind,
            name: wi.name.clone(),
            relative_path: wi.relative_path.clone(),
            mime_type: wi.mime_type.clone(),
            size_bytes: wi.size_bytes,
            transferred_bytes: 0,
            sha256: wi.sha256.clone(),
            inline_text: None,
            source_path: None,
            final_path: None,
            conflict_resolution: None,
            is_clipboard_snapshot: offer.is_clipboard_snapshot,
            thumbnail: wi.thumbnail.clone(),
        })
        .collect();
    sanitize_batch_thumbnails(items.iter_mut().map(|it| &mut it.thumbnail));

    let peer_device = build_transient_peer_device(&peer, trust_level, key_mismatch, now);
    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let (mut transfer, receive_dir, conflict_policy, accepted_item_ids) = if auto_accept {
        // Verify default receive_directory is writable before accepting.
        if let Err(err) = ensure_dir_writable(Path::new(&settings.receive_directory)) {
            let _ = stream
                .send_json(
                    WireFrameKind::OfferReject,
                    &OfferRejectPayload {
                        transfer_id: offer.transfer_id,
                        reason_code: err.code,
                    },
                )
                .await;
            let _ = stream.shutdown().await;
            return;
        }

        let mut transfer = Transfer {
            transfer_id: offer.transfer_id.clone(),
            direction: TransferDirection::Incoming,
            state: TransferState::Offering,
            protocol: Some(ProtocolKind::Dazzdrop),
            target_protocol: None,
            peer_device_id: Some(peer.device_id.clone()),
            peer_display_name: Some(peer.display_name.clone()),
            channel: Some(ChannelKind::LanDirect),
            verification_code: None,
            web_session_id: None,
            conflict_policy_applied: Some(settings.conflict_policy),
            receive_directory_applied: Some(settings.receive_directory.clone()),
            item_count: items.len() as u32,
            total_bytes: offer.total_bytes,
            transferred_bytes: 0,
            error_code: None,
            error_message: None,
            expires_at: Some(expires_at),
            created_at: now,
            started_at: None,
            finished_at: None,
        };
        if TransferState::transition_at(&mut transfer, TransferState::Transferring, None, now)
            .is_err()
        {
            let _ = stream.shutdown().await;
            return;
        }

        {
            let mut state = core.state.lock().await;
            if state.shutting_down {
                let _ = stream.shutdown().await;
                return;
            }
            if core
                .store
                .save_transfer_with_items(&transfer, &items)
                .is_err()
            {
                let _ = stream.shutdown().await;
                return;
            }
            state
                .active_transfer_cancels
                .insert(transfer.transfer_id.clone(), cancel_tx);

            let transfer_val = transfer_with_items_value(&transfer, &items);
            // Emit transfer.offer_received strictly BEFORE transfer.state_changed (`specs/protocol.md` §3.3).
            state.events.broadcast(
                now,
                EventKind::TransferOfferReceived,
                json!({
                    "transfer": transfer_val,
                    "protocol": ProtocolKind::Dazzdrop,
                    "peer_device": peer_device,
                    "channel": ChannelKind::LanDirect,
                    "auto_accepted": true,
                    "expires_at": expires_at,
                }),
            );
            state.events.broadcast(
                now,
                EventKind::TransferStateChanged,
                transfer_state_changed_payload(&transfer, Some(TransferState::Offering)),
            );
        }

        (
            transfer,
            settings.receive_directory.clone(),
            settings.conflict_policy,
            None,
        )
    } else {
        // Manual acceptance flow: persist in `waiting_acceptance` and await decision.
        let mut transfer = Transfer {
            transfer_id: offer.transfer_id.clone(),
            direction: TransferDirection::Incoming,
            state: TransferState::WaitingAcceptance,
            protocol: Some(ProtocolKind::Dazzdrop),
            target_protocol: None,
            peer_device_id: Some(peer.device_id.clone()),
            peer_display_name: Some(peer.display_name.clone()),
            channel: Some(ChannelKind::LanDirect),
            verification_code: None,
            web_session_id: None,
            conflict_policy_applied: None,
            receive_directory_applied: None,
            item_count: items.len() as u32,
            total_bytes: offer.total_bytes,
            transferred_bytes: 0,
            error_code: None,
            error_message: None,
            expires_at: Some(expires_at),
            created_at: now,
            started_at: None,
            finished_at: None,
        };

        let (decision_tx, decision_rx) = oneshot::channel();
        {
            let mut state = core.state.lock().await;
            if state.shutting_down {
                let _ = stream.shutdown().await;
                return;
            }
            if core
                .store
                .save_transfer_with_items(&transfer, &items)
                .is_err()
            {
                let _ = stream.shutdown().await;
                return;
            }
            state.pending_incoming_offers.insert(
                transfer.transfer_id.clone(),
                PendingIncomingOffer { decision_tx },
            );
            state
                .active_transfer_cancels
                .insert(transfer.transfer_id.clone(), cancel_tx);

            let transfer_val = transfer_with_items_value(&transfer, &items);
            state.events.broadcast(
                now,
                EventKind::TransferOfferReceived,
                json!({
                    "transfer": transfer_val,
                    "protocol": ProtocolKind::Dazzdrop,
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

        let decision = tokio::select! {
            biased;
            _ = wait_for_flag(&mut cancel_rx) => {
                let _ = stream.send_cancel(&transfer.transfer_id, ErrorCode::TransferCancelledLocal).await;
                let _ = stream.shutdown().await;
                finalize_transfer_cancelled(&core, &mut transfer, ErrorCode::TransferCancelledLocal, "transfer cancelled locally").await;
                return;
            }
            res = decision_rx => res,
            peer_frame = stream.recv_frame() => {
                {
                    let mut state = core.state.lock().await;
                    state.pending_incoming_offers.remove(&transfer.transfer_id);
                }
                match peer_frame {
                    Ok((WireFrameKind::Cancel, _)) => {
                        finalize_transfer_cancelled(&core, &mut transfer, ErrorCode::TransferCancelledRemote, "remote peer cancelled offer").await;
                    }
                    Ok((WireFrameKind::Error, err_bytes)) => {
                        let (code, msg) = decode_json_payload::<WireErrorPayload>(&err_bytes)
                            .map(|e| (e.code, e.message))
                            .unwrap_or((ErrorCode::ProtocolMalformedFrame, "remote error".to_string()));
                        finalize_transfer_failure(&core, &mut transfer, code, Some(msg)).await;
                    }
                    Ok((other, _)) => {
                        finalize_transfer_failure(&core, &mut transfer, ErrorCode::ProtocolMalformedFrame, Some(format!("unexpected frame {other} while waiting acceptance"))).await;
                    }
                    Err(err) => {
                        finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
                    }
                }
                let _ = stream.shutdown().await;
                return;
            }
            _ = tokio::time::sleep(offer_timeout) => {
                let claimed_timeout = {
                    let mut state = core.state.lock().await;
                    state.pending_incoming_offers.remove(&transfer.transfer_id).is_some()
                };
                if claimed_timeout {
                    let _ = stream
                        .send_json(
                            WireFrameKind::OfferReject,
                            &OfferRejectPayload {
                                transfer_id: transfer.transfer_id.clone(),
                                reason_code: ErrorCode::TimeoutOfferExpired,
                            },
                        )
                        .await;
                    let _ = stream.shutdown().await;
                    finalize_transfer_expired(&core, &mut transfer).await;
                }
                return;
            }
        };

        match decision {
            Ok(IncomingOfferDecision::Accept {
                receive_directory,
                conflict_policy,
                accepted_item_ids,
            }) => {
                // Reload transfer updated by `accept_incoming_transfer`.
                if let Ok(Some(updated)) = core.store.get_transfer(&transfer.transfer_id).await {
                    transfer = updated;
                }
                (
                    transfer,
                    receive_directory,
                    conflict_policy,
                    accepted_item_ids,
                )
            }
            Ok(IncomingOfferDecision::Reject { reason_code }) => {
                let _ = stream
                    .send_json(
                        WireFrameKind::OfferReject,
                        &OfferRejectPayload {
                            transfer_id: transfer.transfer_id.clone(),
                            reason_code,
                        },
                    )
                    .await;
                let _ = stream.shutdown().await;
                remove_active_cancel(&core, &transfer.transfer_id).await;
                return;
            }
            Err(_) => {
                // Sender dropped without explicit decision (cancelled / blocked / shutdown).
                let _ = stream
                    .send_cancel(&transfer.transfer_id, ErrorCode::TransferCancelledLocal)
                    .await;
                let _ = stream.shutdown().await;
                remove_active_cancel(&core, &transfer.transfer_id).await;
                return;
            }
        }
    };

    // 6. Send OfferAccept (with optional accepted_item_ids & short-TTL resume state)
    //    and run the staging + atomic commit receive pipeline!
    let transfer_id = transfer.transfer_id.clone();

    let staging = match StagingPaths::new(&receive_dir) {
        Ok(s) => s,
        Err(err) => {
            let _ = stream.send_error(err.code, &err.message).await;
            let _ = stream.shutdown().await;
            finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
            return;
        }
    };

    // Opportunistically prune expired receiver resume entries and clean up their staging dirs.
    let prior_resume = {
        let now_ms = current_timestamp_ms();
        let mut state = core.state.lock().await;
        let expired: Vec<ReceiverResumeEntry> = state
            .receiver_resume_entries
            .values()
            .filter(|e| e.expires_at <= now_ms)
            .cloned()
            .collect();
        state
            .receiver_resume_entries
            .retain(|_, e| e.expires_at > now_ms);
        for exp in expired {
            if let Ok(sp) = StagingPaths::new(&exp.receive_directory) {
                let _ = sp.cleanup_transfer_staging(&exp.staging_transfer_id);
            }
        }
        offer.resume_token.as_deref().and_then(|tok| {
            let matches = state.receiver_resume_entries.get(tok).is_some_and(|e| {
                e.peer_device_id == peer.device_id
                    && e.channel == ChannelKind::LanDirect
                    && e.receive_directory == receive_dir
                    && e.expires_at > now_ms
            });
            if matches {
                state.receiver_resume_entries.remove(tok)
            } else {
                None
            }
        })
    };

    // Build verified resume offsets for any retained partial `.part` files matching this offer.
    let mut resume_items_wire: Vec<WireItemResumeState> = Vec::new();
    let mut resume_staging_tid: Option<String> = None;
    let mut resume_item_state: HashMap<String, (u64, Sha256Hasher)> = HashMap::new();
    if let Some(ref entry) = prior_resume {
        resume_staging_tid = Some(entry.staging_transfer_id.clone());
        for item in &items {
            if item.kind != ItemKind::File || !entry.item_ids.contains(&item.item_id) {
                continue;
            }
            if let Ok((part_path, _file, len)) =
                staging.open_part_file_for_resume(&entry.staging_transfer_id, &item.item_id)
            {
                if len > 0 && len < item.size_bytes {
                    if let Ok((prefix_hex, hasher)) = compute_file_prefix_sha256(&part_path, len) {
                        resume_items_wire.push(WireItemResumeState {
                            item_id: item.item_id.clone(),
                            verified_offset: len,
                            prefix_sha256: prefix_hex,
                        });
                        resume_item_state.insert(item.item_id.clone(), (len, hasher));
                    }
                }
            }
        }
    }

    let active_staging_tid = resume_staging_tid
        .clone()
        .unwrap_or_else(|| transfer_id.clone());
    let mut token_bytes = [0u8; 16];
    OsRng.fill_bytes(&mut token_bytes);
    let issued_resume_token = hex::encode(token_bytes);

    if let Err(err) = stream
        .send_json(
            WireFrameKind::OfferAccept,
            &OfferAcceptPayload {
                transfer_id: transfer_id.clone(),
                accepted_item_ids: accepted_item_ids.clone(),
                resume_token: Some(issued_resume_token.clone()),
                resume_items: resume_items_wire,
            },
        )
        .await
    {
        let _ = staging.cleanup_transfer_staging(&active_staging_tid);
        finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
        let _ = stream.shutdown().await;
        return;
    }

    let accepted_set: Option<HashSet<String>> =
        accepted_item_ids.map(|ids| ids.into_iter().collect());

    let total_items = items.len() as u32;
    let (progress_tx, progress_handle) =
        spawn_progress_emitter(Arc::clone(&core), transfer_id.clone(), total_items);
    let mut base_transferred: u64 = 0;
    let mut completed_items: u32 = 0;
    let mut staged_item_ids: HashSet<String> = HashSet::new();

    for item in &mut items {
        if let Some(ref allowed) = accepted_set {
            if !allowed.contains(&item.item_id) {
                item.conflict_resolution = Some(ConflictResolution::Skipped);
                item.transferred_bytes = 0;
                completed_items = completed_items.saturating_add(1);
                let _ = core.store.upsert_transfer_item(item).await;
                continue;
            }
        }

        let mut on_progress = |tick: TransferProgressTick| {
            let _ = progress_tx.send(ProgressSignal {
                tick,
                completed_items,
                force_flush: false,
            });
        };

        let step_res: CoreResult<()> = match item.kind {
            ItemKind::Directory => {
                let rel = item.relative_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::PathInvalidName,
                        "directory item missing relative_path",
                    )
                });
                match rel.and_then(|r| create_confined_directory(Path::new(&receive_dir), r)) {
                    Ok(dir_path) => {
                        item.final_path = Some(dir_path.display().to_string());
                        item.conflict_resolution = Some(ConflictResolution::None);
                        Ok(())
                    }
                    Err(err) => Err(err),
                }
            }
            ItemKind::File => {
                let rel_res = item
                    .relative_path
                    .as_deref()
                    .ok_or_else(|| {
                        CoreError::new(
                            ErrorCode::PathInvalidName,
                            "file item missing relative_path",
                        )
                    })
                    .and_then(sanitize_relative_path);

                match rel_res {
                    Err(err) => Err(err),
                    Ok(sanitized_rel) => {
                        let open_res = if let Some((initial_offset, initial_hasher)) =
                            resume_item_state.remove(&item.item_id)
                        {
                            staging
                                .open_part_file_for_resume(&active_staging_tid, &item.item_id)
                                .map(|(p, f, _)| (p, f, initial_offset, Some(initial_hasher)))
                                .or_else(|_| {
                                    staging
                                        .prepare_part_file_handle(
                                            &active_staging_tid,
                                            &item.item_id,
                                        )
                                        .map(|(p, f)| (p, f, 0, None))
                                })
                        } else {
                            staging
                                .prepare_part_file_handle(&active_staging_tid, &item.item_id)
                                .map(|(p, f)| (p, f, 0, None))
                        };

                        match open_res {
                            Err(err) => Err(err),
                            Ok((part_path, std_file, initial_offset, initial_hasher)) => {
                                staged_item_ids.insert(item.item_id.clone());
                                let mut tokio_file = TokioFile::from_std(std_file);
                                let recv_res = receive_incoming_file_with_resume(
                                    &mut stream,
                                    &transfer_id,
                                    &item.item_id,
                                    item.size_bytes,
                                    &mut tokio_file,
                                    initial_offset,
                                    initial_hasher,
                                    transfer.total_bytes,
                                    base_transferred,
                                    &mut cancel_rx,
                                    &mut on_progress,
                                )
                                .await;
                                // Close file handle before atomic rename.
                                drop(tokio_file);

                                match recv_res {
                                    Ok((verified_sha, received_bytes)) => {
                                        match StagingPaths::commit_atomic_with_resolution(
                                            &part_path,
                                            &receive_dir,
                                            &sanitized_rel,
                                            conflict_policy,
                                        ) {
                                            Ok(committed) => {
                                                item.sha256 = Some(verified_sha);
                                                item.transferred_bytes = received_bytes;
                                                item.final_path = Some(
                                                    committed.final_path.display().to_string(),
                                                );
                                                item.conflict_resolution =
                                                    Some(committed.resolution);
                                                base_transferred =
                                                    base_transferred.saturating_add(received_bytes);
                                                Ok(())
                                            }
                                            Err(err)
                                                if err.code
                                                    == ErrorCode::StorageConflictSkipped =>
                                            {
                                                item.sha256 = Some(verified_sha);
                                                item.transferred_bytes = received_bytes;
                                                item.final_path = None;
                                                item.conflict_resolution =
                                                    Some(ConflictResolution::Skipped);
                                                base_transferred =
                                                    base_transferred.saturating_add(received_bytes);
                                                Ok(())
                                            }
                                            Err(err) => Err(err),
                                        }
                                    }
                                    Err(err) => Err(err),
                                }
                            }
                        }
                    }
                }
            }
            ItemKind::Text | ItemKind::Link => {
                match receive_incoming_bytes(
                    &mut stream,
                    &transfer_id,
                    &item.item_id,
                    item.size_bytes,
                    MAX_INLINE_TEXT_BYTES,
                    transfer.total_bytes,
                    base_transferred,
                    &mut cancel_rx,
                    &mut on_progress,
                )
                .await
                {
                    Ok((bytes, verified_sha)) => match String::from_utf8(bytes) {
                        Ok(text) => {
                            let len = text.len() as u64;
                            item.inline_text = Some(text);
                            item.sha256 = Some(verified_sha);
                            item.transferred_bytes = len;
                            base_transferred = base_transferred.saturating_add(len);
                            Ok(())
                        }
                        Err(_) => Err(CoreError::new(
                            ErrorCode::ProtocolMalformedFrame,
                            "received text/link item payload is not valid UTF-8",
                        )),
                    },
                    Err(err) => Err(err),
                }
            }
        };

        if let Err(err) = step_res {
            drop(progress_tx);
            let _ = progress_handle.await;
            let retain_for_resume = matches!(
                err.code,
                ErrorCode::ConnectionReset
                    | ErrorCode::NetworkUnreachable
                    | ErrorCode::TimeoutTransferIdle
            ) && !staged_item_ids.is_empty();
            if retain_for_resume {
                let now_ms = current_timestamp_ms();
                let mut state = core.state.lock().await;
                state.receiver_resume_entries.insert(
                    issued_resume_token.clone(),
                    ReceiverResumeEntry {
                        staging_transfer_id: active_staging_tid.clone(),
                        peer_device_id: peer.device_id.clone(),
                        channel: ChannelKind::LanDirect,
                        receive_directory: receive_dir.clone(),
                        expires_at: now_ms.saturating_add(DEFAULT_RESUME_TTL_MS),
                        item_ids: staged_item_ids.clone(),
                    },
                );
            } else {
                let _ = staging.cleanup_transfer_staging(&active_staging_tid);
            }
            if err.code == ErrorCode::TransferCancelledLocal {
                let _ = stream.shutdown().await;
                finalize_transfer_cancelled(
                    &core,
                    &mut transfer,
                    ErrorCode::TransferCancelledLocal,
                    "transfer cancelled locally",
                )
                .await;
            } else if err.code == ErrorCode::TransferCancelledRemote {
                let _ = stream.shutdown().await;
                finalize_transfer_cancelled(
                    &core,
                    &mut transfer,
                    ErrorCode::TransferCancelledRemote,
                    "remote peer cancelled transfer",
                )
                .await;
            } else {
                let _ = stream.send_error(err.code, &err.message).await;
                let _ = stream.shutdown().await;
                finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
            }
            return;
        }

        completed_items = completed_items.saturating_add(1);
        let _ = core.store.upsert_transfer_item(item).await;
        let _ = progress_tx.send(ProgressSignal {
            tick: TransferProgressTick {
                transfer_id: transfer_id.clone(),
                item_id: item.item_id.clone(),
                bytes_transferred: base_transferred,
                total_bytes: transfer.total_bytes,
            },
            completed_items,
            force_flush: true,
        });
    }

    // Drain progress emitter before Verifying / Completed.
    drop(progress_tx);
    let _ = progress_handle.await;

    // Await TransferFinish from sender.
    let finish_res = tokio::select! {
        biased;
        _ = wait_for_flag(&mut cancel_rx) => {
            let _ = stream.send_cancel(&transfer_id, ErrorCode::TransferCancelledLocal).await;
            let _ = stream.shutdown().await;
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            finalize_transfer_cancelled(&core, &mut transfer, ErrorCode::TransferCancelledLocal, "transfer cancelled locally").await;
            return;
        }
        res = stream.recv_frame_with_timeout(Duration::from_secs(30)) => res,
    };

    match finish_res {
        Ok((WireFrameKind::TransferFinish, payload)) => {
            match decode_json_payload::<TransferFinishPayload>(&payload) {
                Ok(fin) if fin.transfer_id == transfer_id => {}
                _ => {
                    let _ = staging.cleanup_transfer_staging(&transfer_id);
                    let _ = stream
                        .send_error(
                            ErrorCode::ProtocolMalformedFrame,
                            "invalid TRANSFER_FINISH payload",
                        )
                        .await;
                    let _ = stream.shutdown().await;
                    finalize_transfer_failure(
                        &core,
                        &mut transfer,
                        ErrorCode::ProtocolMalformedFrame,
                        Some("invalid TRANSFER_FINISH payload".to_string()),
                    )
                    .await;
                    return;
                }
            }
        }
        Ok((WireFrameKind::Cancel, _)) => {
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            let _ = stream.shutdown().await;
            finalize_transfer_cancelled(
                &core,
                &mut transfer,
                ErrorCode::TransferCancelledRemote,
                "remote peer cancelled transfer",
            )
            .await;
            return;
        }
        Ok((WireFrameKind::Error, payload)) => {
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            let (code, msg) = decode_json_payload::<WireErrorPayload>(&payload)
                .map(|e| (e.code, e.message))
                .unwrap_or((
                    ErrorCode::ProtocolMalformedFrame,
                    "remote error before finish".to_string(),
                ));
            let _ = stream.shutdown().await;
            finalize_transfer_failure(&core, &mut transfer, code, Some(msg)).await;
            return;
        }
        Ok((other, _)) => {
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            let _ = stream.shutdown().await;
            finalize_transfer_failure(
                &core,
                &mut transfer,
                ErrorCode::ProtocolMalformedFrame,
                Some(format!("expected TRANSFER_FINISH, got {other}")),
            )
            .await;
            return;
        }
        Err(err) => {
            let _ = staging.cleanup_transfer_staging(&transfer_id);
            let _ = stream.shutdown().await;
            finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
            return;
        }
    }

    transfer.transferred_bytes = base_transferred;
    if !transition_and_persist(&core, &mut transfer, TransferState::Verifying, None, None).await {
        let _ = staging.cleanup_transfer_staging(&transfer_id);
        let _ = stream.shutdown().await;
        return;
    }

    // Clean up transfer staging directory so `.dazzdrop-staging` remains clean.
    let _ = staging.cleanup_transfer_staging(&transfer_id);

    // Send TransferFinishAck and complete.
    if let Err(err) = stream
        .send_json(
            WireFrameKind::TransferFinishAck,
            &TransferFinishAckPayload {
                transfer_id: transfer_id.clone(),
            },
        )
        .await
    {
        finalize_transfer_failure(&core, &mut transfer, err.code, Some(err.message)).await;
        let _ = stream.shutdown().await;
        return;
    }
    let _ = stream.shutdown().await;

    finalize_transfer_completed(&core, &mut transfer, &items).await;
}

fn validate_incoming_offer(offer: &OfferPayload) -> CoreResult<()> {
    if offer.transfer_id.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "offer transfer_id must not be empty",
        ));
    }
    let safe_tid = sanitize_relative_path(&offer.transfer_id)?;
    if safe_tid.contains('/') {
        return Err(CoreError::new(
            ErrorCode::PathTraversalRejected,
            "offer transfer_id must be a single safe segment",
        ));
    }
    if offer.items.is_empty() {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "offer must contain at least one item",
        ));
    }
    if offer.items.len() > MAX_MANIFEST_ITEMS {
        return Err(CoreError::new(
            ErrorCode::ManifestLimitExceeded,
            format!(
                "offer item count {} exceeds maximum {}",
                offer.items.len(),
                MAX_MANIFEST_ITEMS
            ),
        ));
    }

    let mut seen_ids = HashSet::with_capacity(offer.items.len());
    let mut sum_bytes: u64 = 0;

    for item in &offer.items {
        if item.item_id.trim().is_empty() {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                "offer item_id must not be empty",
            ));
        }
        let safe_iid = sanitize_relative_path(&item.item_id)?;
        if safe_iid.contains('/') {
            return Err(CoreError::new(
                ErrorCode::PathTraversalRejected,
                "offer item_id must be a single safe segment",
            ));
        }
        if !seen_ids.insert(item.item_id.as_str()) {
            return Err(CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("duplicate item_id '{}' in offer", item.item_id),
            ));
        }

        match item.kind {
            ItemKind::File | ItemKind::Directory => {
                let rel = item.relative_path.as_deref().ok_or_else(|| {
                    CoreError::new(
                        ErrorCode::PathTraversalRejected,
                        format!("offer item '{}' missing relative_path", item.item_id),
                    )
                })?;
                sanitize_relative_path(rel)?;
            }
            ItemKind::Text | ItemKind::Link => {
                if item.size_bytes > MAX_INLINE_TEXT_BYTES as u64 {
                    return Err(CoreError::new(
                        ErrorCode::ManifestLimitExceeded,
                        format!(
                            "inline item '{}' size {} exceeds limit {}",
                            item.item_id, item.size_bytes, MAX_INLINE_TEXT_BYTES
                        ),
                    ));
                }
            }
        }

        sum_bytes = sum_bytes.checked_add(item.size_bytes).ok_or_else(|| {
            CoreError::new(
                ErrorCode::IntegritySizeMismatch,
                "offer total_bytes overflow",
            )
        })?;
    }

    if sum_bytes != offer.total_bytes {
        return Err(CoreError::new(
            ErrorCode::IntegritySizeMismatch,
            format!(
                "offer declared total_bytes {} does not match sum of item sizes {}",
                offer.total_bytes, sum_bytes
            ),
        ));
    }

    Ok(())
}

// -----------------------------------------------------------------------------
// Optimistic Single-Winner Accept / Reject (`STALE_OPERATION_REJECTED`)
// -----------------------------------------------------------------------------

pub(crate) async fn accept_incoming_transfer(
    core: &EngineCore,
    transfer_id: &str,
    receive_directory: Option<String>,
    conflict_policy: Option<ConflictPolicy>,
    verification_code_confirmed: Option<bool>,
    accepted_item_ids: Option<Vec<String>>,
) -> CoreResult<Transfer> {
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return Err(CoreError::new(
            ErrorCode::RuntimeOwnerShuttingDown,
            "runtime owner is shutting down",
        ));
    }

    let mut transfer = core.store.get_transfer(transfer_id).await?.ok_or_else(|| {
        CoreError::new(
            ErrorCode::TransferNotFound,
            format!("transfer '{transfer_id}' not found"),
        )
    })?;

    if transfer.direction != TransferDirection::Incoming {
        return Err(CoreError::new(
            ErrorCode::InvalidStateTransition,
            format!("transfer '{transfer_id}' is not an incoming transfer"),
        ));
    }

    // Optimistic single-winner arbitration (`specs/protocol.md` §2.5):
    // once another caller has claimed or transitioned this incoming offer out of
    // `waiting_acceptance`, concurrent/duplicate callers receive STALE_OPERATION_REJECTED.
    if transfer.state != TransferState::WaitingAcceptance {
        return Err(CoreError::new(
            ErrorCode::StaleOperationRejected,
            format!(
                "incoming transfer '{transfer_id}' was already decided (current state: {})",
                transfer.state
            ),
        ));
    }

    if verification_code_confirmed == Some(false) {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "cannot accept transfer when verification_code_confirmed is explicitly false",
        ));
    }

    if accepted_item_ids.is_some() && transfer.protocol != Some(ProtocolKind::Dazzdrop) {
        return Err(CoreError::new(
            ErrorCode::AdapterCapabilityUnsupported,
            "per-item selection (accepted_item_ids) is only supported for the dazzdrop protocol",
        ));
    }
    if let Some(ref ids) = accepted_item_ids {
        if ids.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "accepted_item_ids must not be empty (use transfer.reject to decline all items)",
            ));
        }
    }

    let effective_receive_dir =
        receive_directory.unwrap_or_else(|| state.settings.receive_directory.clone());
    ensure_dir_writable(Path::new(&effective_receive_dir))?;
    let effective_conflict = conflict_policy.unwrap_or(state.settings.conflict_policy);

    let pending = state
        .pending_incoming_offers
        .remove(transfer_id)
        .ok_or_else(|| {
            CoreError::new(
                ErrorCode::StaleOperationRejected,
                format!("incoming transfer '{transfer_id}' offer is no longer pending"),
            )
        })?;

    let now = current_timestamp_ms();
    let prev = transfer.state;
    transfer.receive_directory_applied = Some(effective_receive_dir.clone());
    transfer.conflict_policy_applied = Some(effective_conflict);
    TransferState::transition_at(&mut transfer, TransferState::Transferring, None, now)?;
    core.store.save_transfer(&transfer).await?;
    state.volatile_verification_codes.remove(transfer_id);

    state.events.broadcast(
        now,
        EventKind::TransferStateChanged,
        transfer_state_changed_payload(&transfer, Some(prev)),
    );

    let _ = pending.decision_tx.send(IncomingOfferDecision::Accept {
        receive_directory: effective_receive_dir,
        conflict_policy: effective_conflict,
        accepted_item_ids,
    });

    Ok(transfer)
}

fn compute_file_prefix_sha256(path: &Path, len: u64) -> CoreResult<(String, Sha256Hasher)> {
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|err| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!(
                "failed opening staged file '{}' for prefix hash: {err}",
                path.display()
            ),
        )
    })?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    let mut remaining = len;
    while remaining > 0 {
        let to_read = usize::try_from(remaining.min(buf.len() as u64)).unwrap_or(buf.len());
        let n = file.read(&mut buf[..to_read]).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!(
                    "failed reading staged file '{}' for prefix hash: {err}",
                    path.display()
                ),
            )
        })?;
        if n == 0 {
            return Err(CoreError::new(
                ErrorCode::StorageIoError,
                "unexpected EOF while hashing staged prefix",
            ));
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }
    let prefix_hex = hasher.clone_digest_hex();
    Ok((prefix_hex, hasher))
}

pub(crate) async fn reject_incoming_transfer(
    core: &EngineCore,
    transfer_id: &str,
    reason_code: Option<ErrorCode>,
) -> CoreResult<Transfer> {
    let mut state = core.state.lock().await;
    if state.shutting_down {
        return Err(CoreError::new(
            ErrorCode::RuntimeOwnerShuttingDown,
            "runtime owner is shutting down",
        ));
    }

    let mut transfer = core.store.get_transfer(transfer_id).await?.ok_or_else(|| {
        CoreError::new(
            ErrorCode::TransferNotFound,
            format!("transfer '{transfer_id}' not found"),
        )
    })?;

    if transfer.direction != TransferDirection::Incoming {
        return Err(CoreError::new(
            ErrorCode::InvalidStateTransition,
            format!("transfer '{transfer_id}' is not an incoming transfer"),
        ));
    }

    if transfer.state != TransferState::WaitingAcceptance {
        return Err(CoreError::new(
            ErrorCode::StaleOperationRejected,
            format!(
                "incoming transfer '{transfer_id}' was already decided (current state: {})",
                transfer.state
            ),
        ));
    }

    let pending = state.pending_incoming_offers.remove(transfer_id);
    let reason = reason_code.unwrap_or(ErrorCode::TransferRejectedByUser);

    let now = current_timestamp_ms();
    let prev = transfer.state;
    TransferState::transition_at(&mut transfer, TransferState::Rejected, Some(reason), now)?;
    core.store.save_transfer(&transfer).await?;
    state.volatile_verification_codes.remove(transfer_id);
    state.events.broadcast(
        now,
        EventKind::TransferStateChanged,
        transfer_state_changed_payload(&transfer, Some(prev)),
    );

    if let Some(pending) = pending {
        let _ = pending.decision_tx.send(IncomingOfferDecision::Reject {
            reason_code: reason,
        });
    }

    Ok(transfer)
}

// -----------------------------------------------------------------------------
// Coalesced Progress Emitter & Transfer State Finalizers
// -----------------------------------------------------------------------------

pub(crate) struct ProgressSignal {
    pub(crate) tick: TransferProgressTick,
    pub(crate) completed_items: u32,
    pub(crate) force_flush: bool,
}

pub(crate) fn spawn_progress_emitter(
    core: Arc<EngineCore>,
    transfer_id: String,
    total_items: u32,
) -> (
    mpsc::UnboundedSender<ProgressSignal>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<ProgressSignal>();
    let handle = tokio::spawn(async move {
        let started = Instant::now();
        let mut last_emit = Instant::now() - PROGRESS_COALESCE_INTERVAL;
        let mut last_emitted_pct: u64 = 0;

        while let Some(mut sig) = rx.recv().await {
            // Drain any already-queued ticks so we coalesce bursty chunks cleanly.
            while let Ok(next) = rx.try_recv() {
                let keep_flush = sig.force_flush || next.force_flush;
                sig = next;
                sig.force_flush = keep_flush;
            }

            let pct = sig
                .tick
                .bytes_transferred
                .saturating_mul(100)
                .checked_div(sig.tick.total_bytes)
                .unwrap_or(100);

            let due = sig.force_flush
                || last_emit.elapsed() >= PROGRESS_COALESCE_INTERVAL
                || pct >= last_emitted_pct.saturating_add(1);

            if !due {
                continue;
            }

            last_emit = Instant::now();
            last_emitted_pct = pct;

            let elapsed_secs = started.elapsed().as_secs_f64().max(0.001);
            let bps = (sig.tick.bytes_transferred as f64 / elapsed_secs) as u64;
            let now = current_timestamp_ms();

            let mut state = core.state.lock().await;
            state.events.broadcast(
                now,
                EventKind::TransferProgress,
                json!({
                    "transfer_id": transfer_id,
                    "current_item_id": sig.tick.item_id,
                    "transferred_bytes": sig.tick.bytes_transferred,
                    "total_bytes": sig.tick.total_bytes,
                    "completed_items": sig.completed_items,
                    "total_items": total_items,
                    "bytes_per_second": bps,
                }),
            );
        }
    });
    (tx, handle)
}

pub(crate) async fn transition_and_persist(
    core: &EngineCore,
    transfer: &mut Transfer,
    next_state: TransferState,
    error_code: Option<ErrorCode>,
    error_message: Option<String>,
) -> bool {
    let mut state = core.state.lock().await;
    if let Ok(Some(current)) = core.store.get_transfer(&transfer.transfer_id).await {
        if current.state.is_terminal() {
            *transfer = current;
            return false;
        }
        transfer.state = current.state;
        transfer.started_at = current.started_at;
    }

    let prev = transfer.state;
    let now = current_timestamp_ms();
    if TransferState::transition_at(transfer, next_state, error_code, now).is_err() {
        return false;
    }
    if error_message.is_some() {
        transfer.error_message = error_message;
    }
    let _ = core.store.save_transfer(transfer).await;
    state.events.broadcast(
        now,
        EventKind::TransferStateChanged,
        transfer_state_changed_payload(transfer, Some(prev)),
    );
    true
}

pub(crate) async fn finalize_transfer_completed(
    core: &EngineCore,
    transfer: &mut Transfer,
    items: &[TransferItem],
) {
    let mut state = core.state.lock().await;
    state.active_transfer_cancels.remove(&transfer.transfer_id);
    state.transfer_owners.remove(&transfer.transfer_id);
    state
        .volatile_verification_codes
        .remove(&transfer.transfer_id);

    if let Ok(Some(current)) = core.store.get_transfer(&transfer.transfer_id).await {
        if current.state.is_terminal() {
            return;
        }
        transfer.state = current.state;
        transfer.started_at = current.started_at;
    }

    let prev = transfer.state;
    let now = current_timestamp_ms();
    transfer.transferred_bytes = transfer.total_bytes;

    if TransferState::transition_at(transfer, TransferState::Completed, None, now).is_ok() {
        let _ = core.store.save_transfer_with_items(transfer, items);
        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(transfer, Some(prev)),
        );
        let items_json = serde_json::to_value(items).unwrap_or_else(|_| json!([]));
        state.events.broadcast(
            now,
            EventKind::TransferCompleted,
            json!({
                "transfer_id": transfer.transfer_id,
                "direction": transfer.direction,
                "protocol": transfer.protocol,
                "items": items_json,
            }),
        );
    }
}

pub(crate) async fn finalize_transfer_failure(
    core: &EngineCore,
    transfer: &mut Transfer,
    code: ErrorCode,
    message: Option<String>,
) {
    let mut state = core.state.lock().await;
    state.active_transfer_cancels.remove(&transfer.transfer_id);
    state.pending_incoming_offers.remove(&transfer.transfer_id);
    state.transfer_owners.remove(&transfer.transfer_id);
    state
        .volatile_verification_codes
        .remove(&transfer.transfer_id);

    if let Ok(Some(current)) = core.store.get_transfer(&transfer.transfer_id).await {
        if current.state.is_terminal() {
            return;
        }
        transfer.state = current.state;
    }

    let prev = transfer.state;
    let now = current_timestamp_ms();
    if TransferState::transition_at(transfer, TransferState::Failed, Some(code), now).is_ok() {
        transfer.error_message = message;
        let _ = core.store.save_transfer(transfer).await;
        cleanup_transfer_staging_dirs(
            &transfer.transfer_id,
            &state.settings.receive_directory,
            transfer.receive_directory_applied.as_deref(),
        );
        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(transfer, Some(prev)),
        );
    }
}

pub(crate) async fn finalize_transfer_rejected(
    core: &EngineCore,
    transfer: &mut Transfer,
    reason: ErrorCode,
) {
    let mut state = core.state.lock().await;
    state.active_transfer_cancels.remove(&transfer.transfer_id);
    state.pending_incoming_offers.remove(&transfer.transfer_id);
    state.transfer_owners.remove(&transfer.transfer_id);
    state
        .volatile_verification_codes
        .remove(&transfer.transfer_id);

    if let Ok(Some(current)) = core.store.get_transfer(&transfer.transfer_id).await {
        if current.state.is_terminal() {
            return;
        }
        transfer.state = current.state;
    }

    let prev = transfer.state;
    let now = current_timestamp_ms();
    if TransferState::transition_at(transfer, TransferState::Rejected, Some(reason), now).is_ok() {
        let _ = core.store.save_transfer(transfer).await;
        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(transfer, Some(prev)),
        );
    }
}

pub(crate) async fn finalize_transfer_expired(core: &EngineCore, transfer: &mut Transfer) {
    let mut state = core.state.lock().await;
    state.active_transfer_cancels.remove(&transfer.transfer_id);
    state.pending_incoming_offers.remove(&transfer.transfer_id);
    state.transfer_owners.remove(&transfer.transfer_id);
    state
        .volatile_verification_codes
        .remove(&transfer.transfer_id);

    if let Ok(Some(current)) = core.store.get_transfer(&transfer.transfer_id).await {
        if current.state.is_terminal() {
            return;
        }
        transfer.state = current.state;
    }

    let prev = transfer.state;
    let now = current_timestamp_ms();
    if TransferState::transition_at(
        transfer,
        TransferState::Expired,
        Some(ErrorCode::TimeoutOfferExpired),
        now,
    )
    .is_ok()
    {
        transfer.error_message = Some("transfer offer expired before decision".to_string());
        let _ = core.store.save_transfer(transfer).await;
        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(transfer, Some(prev)),
        );
    }
}

pub(crate) async fn finalize_transfer_cancelled(
    core: &EngineCore,
    transfer: &mut Transfer,
    reason: ErrorCode,
    message: &str,
) {
    let mut state = core.state.lock().await;
    state.active_transfer_cancels.remove(&transfer.transfer_id);
    state.pending_incoming_offers.remove(&transfer.transfer_id);
    state.transfer_owners.remove(&transfer.transfer_id);
    state
        .volatile_verification_codes
        .remove(&transfer.transfer_id);

    if let Ok(Some(current)) = core.store.get_transfer(&transfer.transfer_id).await {
        if current.state.is_terminal() {
            return;
        }
        transfer.state = current.state;
    }

    let prev = transfer.state;
    let now = current_timestamp_ms();
    if TransferState::transition_at(transfer, TransferState::Cancelled, Some(reason), now).is_ok() {
        transfer.error_message = Some(message.to_string());
        let _ = core.store.save_transfer(transfer).await;
        cleanup_transfer_staging_dirs(
            &transfer.transfer_id,
            &state.settings.receive_directory,
            transfer.receive_directory_applied.as_deref(),
        );
        state.events.broadcast(
            now,
            EventKind::TransferStateChanged,
            transfer_state_changed_payload(transfer, Some(prev)),
        );
    }
}

async fn remove_active_cancel(core: &EngineCore, transfer_id: &str) {
    let mut state = core.state.lock().await;
    state.active_transfer_cancels.remove(transfer_id);
}

// -----------------------------------------------------------------------------
// Filesystem & DTO Helpers
// -----------------------------------------------------------------------------

pub(crate) fn create_confined_directory(
    receive_dir: &Path,
    sanitized_rel_path: &str,
) -> CoreResult<PathBuf> {
    let normalized = sanitize_relative_path(sanitized_rel_path)?;
    let canonical_root = StagingPaths::new(receive_dir)?.ensure_receive_directory()?;

    let mut current = receive_dir.to_path_buf();
    for segment in normalized.split('/') {
        current.push(segment);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CoreError::new(
                        ErrorCode::PathSymlinkRejected,
                        format!(
                            "directory component '{}' is a symlink and is rejected",
                            current.display()
                        ),
                    ));
                }
                if !meta.is_dir() {
                    return Err(CoreError::new(
                        ErrorCode::StoragePathNotWritable,
                        format!(
                            "directory component '{}' exists and is not a directory",
                            current.display()
                        ),
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|create_err| {
                    CoreError::new(
                        ErrorCode::StorageIoError,
                        format!(
                            "failed to create directory '{}': {create_err}",
                            current.display()
                        ),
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

        let canonical_step = fs::canonicalize(&current).map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to canonicalize '{}': {err}", current.display()),
            )
        })?;
        if !canonical_step.starts_with(&canonical_root) {
            return Err(CoreError::new(
                ErrorCode::PathSymlinkRejected,
                format!(
                    "resolved directory '{}' escapes receive directory '{}'",
                    canonical_step.display(),
                    canonical_root.display()
                ),
            ));
        }
    }

    Ok(current)
}

fn ensure_dir_writable(dir: &Path) -> CoreResult<()> {
    let staging = StagingPaths::new(dir)?;
    staging.ensure_receive_directory_writable()?;
    Ok(())
}

fn build_transient_peer_device(
    peer: &PeerIdentityInfo,
    trust_level: TrustLevel,
    key_mismatch: bool,
    now: TimestampMs,
) -> Device {
    Device {
        device_id: peer.device_id.clone(),
        display_name: peer.display_name.clone(),
        device_kind: peer.device_kind,
        endpoints: vec![DeviceEndpoint {
            protocol: ProtocolKind::Dazzdrop,
            protocol_peer_id: peer.device_id.clone(),
            available_channels: vec![ChannelKind::LanDirect],
            address_hint: Some(peer.peer_addr.to_string()),
            verification_hint: Some(peer.key_fingerprint.clone()),
            last_seen_at: now,
        }],
        preferred_protocol: ProtocolKind::Dazzdrop,
        supported_protocols: vec![ProtocolKind::Dazzdrop],
        public_key: Some(peer.identity_public_key.clone()),
        key_fingerprint: Some(peer.key_fingerprint.clone()),
        trust_level,
        available_channels: vec![ChannelKind::LanDirect],
        is_online: true,
        key_mismatch,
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

pub(crate) async fn wait_for_flag(rx: &mut watch::Receiver<bool>) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventBus;
    use dazzdrop_adapters::AdapterRegistry;
    use dazzdrop_core::{DeviceKind, ReceiveSettings};

    fn test_mutable_state() -> (
        EngineMutableState,
        mpsc::UnboundedReceiver<dazzdrop_protocol::EventEnvelope>,
    ) {
        let mut events = EventBus::new(1);
        events.register_session("test-sess");
        let mut rx = events.take_session_receiver("test-sess").unwrap();
        events.subscribe("test-sess", None, None, 100, |seq| json!({ "seq": seq }));
        let snap = rx.try_recv().expect("expected initial snapshot");
        assert_eq!(snap.event, EventKind::RuntimeSnapshot);

        let identity = LocalIdentity {
            device_id: "local-1".to_string(),
            display_name: "Local".to_string(),
            device_kind: DeviceKind::Desktop,
            public_key: "pk".to_string(),
            key_fingerprint: "fp".to_string(),
            private_key_ref: "ref".to_string(),
            runtime_epoch: "1".to_string(),
            created_at: 100,
            updated_at: 100,
        };
        let state = EngineMutableState {
            identity,
            settings: ReceiveSettings::with_defaults("/tmp/dazzdrop-test", 100),
            adapters: AdapterRegistry::new(),
            sessions: HashMap::new(),
            transfer_owners: HashMap::new(),
            volatile_verification_codes: HashMap::new(),
            discovery_active: true,
            shutting_down: false,
            events,
            discovered_observations: HashMap::new(),
            devices: HashMap::new(),
            pending_invitations: HashMap::new(),
            pending_pairings: HashMap::new(),
            pending_incoming_offers: HashMap::new(),
            active_transfer_cancels: HashMap::new(),
            localsend_incoming_sessions: HashMap::new(),
            quick_share_incoming_sessions: HashMap::new(),
            airdrop_incoming_sessions: HashMap::new(),
            web_sessions: HashMap::new(),
            web_session_tokens: HashMap::new(),
            web_incoming_uploads: HashMap::new(),
            web_outgoing_downloads: HashMap::new(),
            sender_resume_entries: HashMap::new(),
            receiver_resume_entries: HashMap::new(),
        };
        (state, rx)
    }

    fn airdrop_obs(peer_id: &str, name: &str, addr: &str, last_seen_at: u64) -> DiscoveredEndpoint {
        DiscoveredEndpoint {
            display_name: name.to_string(),
            device_kind: DeviceKind::Desktop,
            endpoint: DeviceEndpoint {
                protocol: ProtocolKind::Airdrop,
                protocol_peer_id: peer_id.to_string(),
                available_channels: vec![ChannelKind::LanDirect],
                address_hint: Some(addr.to_string()),
                verification_hint: Some("abcd".repeat(16)),
                last_seen_at,
            },
            correlation: Some(CorrelationSignal::LocalUnicastIp("192.168.1.55".into())),
            public_key: None,
            key_fingerprint: None,
            trust_level: TrustLevel::Untrusted,
            key_mismatch: false,
        }
    }

    #[test]
    fn recompute_devices_ignores_last_seen_at_only_refreshes_and_emits_on_metadata_change() {
        let (mut state, mut rx) = test_mutable_state();

        // Initial discovery emits exactly one `device.discovered`.
        state.discovered_observations.insert(
            (ProtocolKind::Airdrop, "a1b2c3d4e5f6".to_string()),
            airdrop_obs(
                "a1b2c3d4e5f6",
                "Alice Mac",
                "https://192.168.1.55:8770",
                1_000,
            ),
        );
        recompute_devices_and_emit(&mut state, 1_000, "goodbye");
        let ev1 = rx.try_recv().expect("expected device.discovered");
        assert_eq!(ev1.event, EventKind::DeviceDiscovered);
        assert!(rx.try_recv().is_err());

        // Rapid mDNS refreshes updating ONLY `last_seen_at` must update `state.devices`
        // without flooding `device.updated` events!
        for ts in [1_050u64, 1_100, 1_150, 1_200] {
            state.discovered_observations.insert(
                (ProtocolKind::Airdrop, "a1b2c3d4e5f6".to_string()),
                airdrop_obs("a1b2c3d4e5f6", "Alice Mac", "https://192.168.1.55:8770", ts),
            );
            recompute_devices_and_emit(&mut state, ts, "goodbye");
            assert!(
                rx.try_recv().is_err(),
                "last_seen_at-only refresh at {ts} must not emit device.updated"
            );
            let dev = state.devices.get("airdrop:a1b2c3d4e5f6").unwrap();
            assert_eq!(dev.last_seen_at, ts);
            assert_eq!(dev.endpoints[0].last_seen_at, ts);
        }

        // Changing actual device metadata (display_name) MUST emit `device.updated`.
        state.discovered_observations.insert(
            (ProtocolKind::Airdrop, "a1b2c3d4e5f6".to_string()),
            airdrop_obs(
                "a1b2c3d4e5f6",
                "Alice Studio",
                "https://192.168.1.55:8770",
                1_300,
            ),
        );
        recompute_devices_and_emit(&mut state, 1_300, "goodbye");
        let ev2 = rx
            .try_recv()
            .expect("expected device.updated on name change");
        assert_eq!(ev2.event, EventKind::DeviceUpdated);
        assert_eq!(ev2.payload["device"]["display_name"], "Alice Studio");
        assert!(rx.try_recv().is_err());

        // Changing endpoint metadata (address_hint) MUST also emit `device.updated`.
        state.discovered_observations.insert(
            (ProtocolKind::Airdrop, "a1b2c3d4e5f6".to_string()),
            airdrop_obs(
                "a1b2c3d4e5f6",
                "Alice Studio",
                "https://192.168.1.55:9000",
                1_400,
            ),
        );
        recompute_devices_and_emit(&mut state, 1_400, "goodbye");
        let ev3 = rx
            .try_recv()
            .expect("expected device.updated on endpoint change");
        assert_eq!(ev3.event, EventKind::DeviceUpdated);
        assert_eq!(
            ev3.payload["device"]["endpoints"][0]["address_hint"],
            "https://192.168.1.55:9000"
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn parse_address_hint_and_select_stable_lan_ip_prevent_ipv6_dedup_split() {
        let lan_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 3, 197));
        let roamed_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 4, 22));
        let global_v6: IpAddr = "2409:8a1e:1234:5678::42".parse().unwrap();
        let fe80_1: IpAddr = "fe80::1".parse().unwrap();

        assert_eq!(
            parse_address_hint_socket_addr("192.168.3.197:58362"),
            Some(SocketAddr::new(lan_v4, 58362))
        );
        assert_eq!(
            parse_address_hint_socket_addr("https://192.168.3.197:8770"),
            Some(SocketAddr::new(lan_v4, 8770))
        );
        assert_eq!(
            parse_address_hint_socket_addr("https://[2409:8a1e:1234:5678::42]:8770"),
            Some(SocketAddr::new(global_v6, 8770))
        );

        // Transient IPv6-only or fe80::1 update on the same port must NOT
        // downgrade an already-known RFC 1918 LAN IPv4 address.
        assert_eq!(
            select_stable_lan_ip(Some("192.168.3.197:58362"), global_v6, 58362),
            lan_v4
        );
        assert_eq!(
            select_stable_lan_ip(Some("https://192.168.3.197:8770"), global_v6, 8770),
            lan_v4
        );
        assert_eq!(
            select_stable_lan_ip(Some("192.168.3.197:58362"), fe80_1, 58362),
            lan_v4
        );

        // Upgrading from IPv6 to RFC 1918 LAN IPv4 on the same port succeeds.
        assert_eq!(
            select_stable_lan_ip(Some("https://[2409:8a1e:1234:5678::42]:8770"), lan_v4, 8770),
            lan_v4
        );

        // Roaming to a new preferred LAN IPv4 subnet or restarting on a new port
        // always accepts the fresh candidate address.
        assert_eq!(
            select_stable_lan_ip(Some("192.168.3.197:58362"), roamed_v4, 58362),
            roamed_v4
        );
        assert_eq!(
            select_stable_lan_ip(Some("192.168.3.197:58362"), global_v6, 59999),
            global_v6
        );
    }

    #[test]
    fn cross_protocol_endpoints_stay_unified_when_transient_ipv6_update_arrives() {
        let now = 2_000u64;
        let (mut state, _rx) = test_mutable_state();

        let lan_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 3, 197));
        let global_v6: IpAddr = "2409:8a1e:1234:5678::42".parse().unwrap();

        state.discovered_observations.insert(
            (ProtocolKind::Dazzdrop, "d06f488f".to_string()),
            DiscoveredEndpoint {
                display_name: "Mac MBP".to_string(),
                device_kind: DeviceKind::Desktop,
                endpoint: DeviceEndpoint {
                    protocol: ProtocolKind::Dazzdrop,
                    protocol_peer_id: "d06f488f".to_string(),
                    available_channels: vec![ChannelKind::LanDirect],
                    address_hint: Some("192.168.3.197:58362".to_string()),
                    verification_hint: None,
                    last_seen_at: now,
                },
                correlation: Some(CorrelationSignal::LocalUnicastIp(lan_v4.to_string())),
                public_key: None,
                key_fingerprint: None,
                trust_level: TrustLevel::Untrusted,
                key_mismatch: false,
            },
        );
        let mut ad_obs = airdrop_obs("ad1122334455", "Mac MBP", "https://192.168.3.197:8770", now);
        ad_obs.correlation = Some(CorrelationSignal::LocalUnicastIp(lan_v4.to_string()));
        state
            .discovered_observations
            .insert((ProtocolKind::Airdrop, "ad1122334455".to_string()), ad_obs);
        recompute_devices_and_emit(&mut state, now, "goodbye");
        assert_eq!(state.devices.len(), 1);
        let dev = state.devices.get("d06f488f").unwrap();
        assert_eq!(dev.endpoints.len(), 2);

        // Simulate a transient IPv6-only AirDrop mDNS event arriving for the same
        // peer and port; `select_stable_lan_ip` preserves the RFC 1918 IPv4 so
        // the device card stays unified instead of splitting into 2 cards.
        let existing_hint = state
            .discovered_observations
            .get(&(ProtocolKind::Airdrop, "ad1122334455".to_string()))
            .and_then(|o| o.endpoint.address_hint.as_deref());
        let stable_ip = select_stable_lan_ip(existing_hint, global_v6, 8770);
        assert_eq!(stable_ip, lan_v4);
        let mut updated_ad = airdrop_obs(
            "ad1122334455",
            "Mac MBP",
            &format!("https://{}:8770", stable_ip),
            now + 50,
        );
        updated_ad.correlation = Some(CorrelationSignal::LocalUnicastIp(stable_ip.to_string()));
        state.discovered_observations.insert(
            (ProtocolKind::Airdrop, "ad1122334455".to_string()),
            updated_ad,
        );
        recompute_devices_and_emit(&mut state, now + 50, "goodbye");
        assert_eq!(state.devices.len(), 1);
        assert_eq!(state.devices.get("d06f488f").unwrap().endpoints.len(), 2);
    }
}
