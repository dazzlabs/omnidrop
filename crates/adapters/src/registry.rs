//! Multi-protocol adapter registry and deterministic device deduplication
//! (`specs/adapters.md` §4).

use std::collections::HashMap;

use dazzdrop_core::{
    select_preferred_protocol, sort_supported_protocols, validate_adapter_config_update,
    AdapterStatus, ChannelKind, CoreResult, Device, DeviceEndpoint, DeviceKind, ProtocolAdapter,
    ProtocolAdapterState, ProtocolKind, TrustLevel,
};
use dazzdrop_protocol::EventKind;
use serde::{Deserialize, Serialize};

use crate::airdrop::AirDropAdapter;
use crate::dazzdrop::DazzdropAdapter;
use crate::localsend::LocalSendAdapter;
use crate::quick_share::QuickShareAdapter;

/// Registry managing all four canonical protocol adapters on the local host.
#[derive(Debug, Clone)]
pub struct AdapterRegistry {
    dazzdrop: DazzdropAdapter,
    quick_share: QuickShareAdapter,
    airdrop: AirDropAdapter,
    localsend: LocalSendAdapter,
}

impl AdapterRegistry {
    /// Creates a registry populated with default host-adaptive adapter states.
    pub fn new() -> Self {
        Self {
            dazzdrop: DazzdropAdapter::new(),
            quick_share: QuickShareAdapter::default(),
            airdrop: AirDropAdapter::default(),
            localsend: LocalSendAdapter::default(),
        }
    }

    /// Creates a registry from explicitly configured adapter instances.
    pub fn with_adapters(
        dazzdrop: DazzdropAdapter,
        quick_share: QuickShareAdapter,
        airdrop: AirDropAdapter,
        localsend: LocalSendAdapter,
    ) -> Self {
        Self {
            dazzdrop,
            quick_share,
            airdrop,
            localsend,
        }
    }

    /// Returns snapshots of all four registered adapters in canonical `ProtocolKind::ALL` order.
    pub fn list_states(&self) -> Vec<ProtocolAdapterState> {
        ProtocolKind::ALL
            .into_iter()
            .map(|protocol| self.get(protocol).state())
            .collect()
    }

    /// Returns a trait-object reference to the registered adapter for `protocol`.
    pub fn get(&self, protocol: ProtocolKind) -> &dyn ProtocolAdapter {
        match protocol {
            ProtocolKind::Dazzdrop => &self.dazzdrop,
            ProtocolKind::QuickShare => &self.quick_share,
            ProtocolKind::Airdrop => &self.airdrop,
            ProtocolKind::Localsend => &self.localsend,
        }
    }

    /// Toggles user-configured `enabled` state for `protocol`, enforcing:
    /// - `ProtocolKind::Dazzdrop` cannot be disabled (`INVALID_ARGUMENT`).
    /// - `AdapterStatus::Unsupported` adapters cannot be enabled (`ADAPTER_UNSUPPORTED_ON_HOST`).
    pub fn set_enabled(
        &mut self,
        protocol: ProtocolKind,
        enabled: bool,
    ) -> CoreResult<ProtocolAdapterState> {
        let host_status = self.host_status(protocol);
        validate_adapter_config_update(protocol, enabled, false, false, false, host_status)?;

        match protocol {
            ProtocolKind::Dazzdrop => {
                // `validate_adapter_config_update` already rejected `enabled == false`.
            }
            ProtocolKind::QuickShare => self.quick_share.set_enabled(enabled),
            ProtocolKind::Airdrop => self.airdrop.set_enabled(enabled),
            ProtocolKind::Localsend => self.localsend.set_enabled(enabled),
        }

        Ok(self.get(protocol).state())
    }

    /// Returns the canonical runtime event kind emitted when an adapter's
    /// enabled flag or host status changes (`adapter.state_changed`).
    pub const fn state_changed_event_kind() -> EventKind {
        EventKind::AdapterStateChanged
    }

    fn host_status(&self, protocol: ProtocolKind) -> AdapterStatus {
        match protocol {
            ProtocolKind::Dazzdrop => self.dazzdrop.state().status,
            ProtocolKind::QuickShare => self.quick_share.host_status(),
            ProtocolKind::Airdrop => self.airdrop.host_status(),
            ProtocolKind::Localsend => self.localsend.host_status(),
        }
    }
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Deterministic correlation signal tying multiple protocol endpoints to the
/// same physical peer (`specs/adapters.md` §4.2).
///
/// Anti-spoofing invariant: `display_name` is NEVER a valid correlation signal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CorrelationSignal {
    /// Explicit cross-protocol mapping from a signed DazzDrop handshake/record.
    SignedDazzdropMapping(String),
    /// Direct unicast IP address verified on the same local L2 link.
    LocalUnicastIp(String),
    /// Shared physical radio/proximity hardware identifier.
    ProximityHardwareId(String),
}

/// Single-protocol discovery observation produced by an adapter before aggregation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredEndpoint {
    pub display_name: String,
    pub device_kind: DeviceKind,
    pub endpoint: DeviceEndpoint,
    /// Deterministic correlation signal; when `None`, this endpoint MUST NOT be
    /// merged with any other protocol's endpoint.
    pub correlation: Option<CorrelationSignal>,
    /// DazzDrop long-term public key (strictly ignored for non-`dazzdrop` endpoints).
    pub public_key: Option<String>,
    /// DazzDrop key fingerprint (strictly ignored for non-`dazzdrop` endpoints).
    pub key_fingerprint: Option<String>,
    /// DazzDrop trust level (strictly forced to `Untrusted` for non-`dazzdrop` endpoints).
    pub trust_level: TrustLevel,
    /// DazzDrop key mismatch flag (strictly forced to `false` for non-`dazzdrop` endpoints).
    pub key_mismatch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum DedupKey {
    Signal(CorrelationSignal),
    Standalone(ProtocolKind, String),
}

/// Deterministically aggregates raw adapter endpoint observations into unified
/// [`Device`] cards (`specs/adapters.md` §4.2–§4.3).
///
/// Guarantees:
/// - Never merges endpoints based on `display_name` or `(display_name, device_kind)`.
/// - Merges only when endpoints share an explicit [`CorrelationSignal`] or identical
///   `(protocol, protocol_peer_id)`.
/// - Populates `public_key`, `key_fingerprint`, `key_mismatch`, and `trust_level`
///   ONLY when an active `ProtocolKind::Dazzdrop` endpoint is present; otherwise
///   resets them cleanly (`None`, `None`, `false`, `TrustLevel::Untrusted`).
pub fn deduplicate_devices(
    observations: &[DiscoveredEndpoint],
    adapters: &[ProtocolAdapterState],
) -> Vec<Device> {
    let mut group_order: Vec<DedupKey> = Vec::new();
    let mut groups: HashMap<DedupKey, Vec<&DiscoveredEndpoint>> = HashMap::new();

    for obs in observations {
        let key = match &obs.correlation {
            Some(signal) => DedupKey::Signal(signal.clone()),
            None => {
                DedupKey::Standalone(obs.endpoint.protocol, obs.endpoint.protocol_peer_id.clone())
            }
        };
        if !groups.contains_key(&key) {
            group_order.push(key.clone());
        }
        groups.entry(key).or_default().push(obs);
    }

    let mut devices = Vec::with_capacity(group_order.len());
    for key in group_order {
        if let Some(group) = groups.remove(&key) {
            // Never collapse two distinct DazzDrop device identities sharing a
            // host IP (e.g. Simulator + Desktop/CLI, multi-user host, or NAT).
            let mut distinct_dazzdrop_ids: Vec<&str> = Vec::new();
            for obs in &group {
                if obs.endpoint.protocol == ProtocolKind::Dazzdrop {
                    let id = obs.endpoint.protocol_peer_id.as_str();
                    if !distinct_dazzdrop_ids.contains(&id) {
                        distinct_dazzdrop_ids.push(id);
                    }
                }
            }

            if distinct_dazzdrop_ids.len() > 1 {
                // Split ambiguous shared-signal bucket: each distinct DazzDrop
                // peer gets its own card, and third-party endpoints stay standalone
                // so they are never attached to an ambiguous DazzDrop identity.
                let mut split_order: Vec<(ProtocolKind, String)> = Vec::new();
                let mut split_groups: HashMap<(ProtocolKind, String), Vec<&DiscoveredEndpoint>> =
                    HashMap::new();
                for obs in group {
                    let sub_key = (obs.endpoint.protocol, obs.endpoint.protocol_peer_id.clone());
                    if !split_groups.contains_key(&sub_key) {
                        split_order.push(sub_key.clone());
                    }
                    split_groups.entry(sub_key).or_default().push(obs);
                }
                for sub_key in split_order {
                    if let Some(sub_group) = split_groups.remove(&sub_key) {
                        devices.push(build_aggregated_device(&sub_group, adapters));
                    }
                }
            } else {
                devices.push(build_aggregated_device(&group, adapters));
            }
        }
    }
    devices
}

/// Removes a single offline endpoint `(protocol, protocol_peer_id)` from `device`
/// and recomputes derived routing & identity fields (`specs/adapters.md` §4.2).
///
/// Returns `None` if no active endpoints remain (caller should emit `device.lost`).
///
/// Endpoint Drop Hygiene: if the dropped endpoint was the last `dazzdrop` endpoint,
/// immediately clears `public_key`, `key_fingerprint`, sets `key_mismatch = false`
/// and `trust_level = TrustLevel::Untrusted`, and updates `device_id` to a
/// third-party identifier so `dazzdrop` trust state NEVER leaks onto pure
/// third-party device cards.
pub fn prune_endpoint(
    device: &Device,
    protocol: ProtocolKind,
    protocol_peer_id: &str,
    adapters: &[ProtocolAdapterState],
) -> Option<Device> {
    let remaining: Vec<DeviceEndpoint> = device
        .endpoints
        .iter()
        .filter(|ep| !(ep.protocol == protocol && ep.protocol_peer_id == protocol_peer_id))
        .cloned()
        .collect();

    if remaining.is_empty() {
        return None;
    }

    let supported_protocols = sort_supported_protocols(&remaining);
    let preferred_protocol =
        select_preferred_protocol(&remaining, adapters).unwrap_or(supported_protocols[0]);
    let available_channels = aggregate_channels(&remaining);
    let last_seen_at = remaining
        .iter()
        .map(|ep| ep.last_seen_at)
        .max()
        .unwrap_or(device.last_seen_at);

    let dazzdrop_ep = remaining
        .iter()
        .find(|ep| ep.protocol == ProtocolKind::Dazzdrop);

    let (device_id, public_key, key_fingerprint, trust_level, key_mismatch) =
        if let Some(od) = dazzdrop_ep {
            (
                od.protocol_peer_id.clone(),
                device.public_key.clone(),
                device.key_fingerprint.clone(),
                device.trust_level,
                device.key_mismatch,
            )
        } else {
            let primary_ep = remaining
                .iter()
                .find(|ep| ep.protocol == preferred_protocol)
                .unwrap_or(&remaining[0]);
            (
                format!("{}:{}", primary_ep.protocol, primary_ep.protocol_peer_id),
                None,
                None,
                TrustLevel::Untrusted,
                false,
            )
        };

    Some(Device {
        device_id,
        display_name: device.display_name.clone(),
        device_kind: device.device_kind,
        endpoints: remaining,
        preferred_protocol,
        supported_protocols,
        public_key,
        key_fingerprint,
        trust_level,
        available_channels,
        is_online: true,
        key_mismatch,
        last_seen_at,
    })
}

fn build_aggregated_device(
    group: &[&DiscoveredEndpoint],
    adapters: &[ProtocolAdapterState],
) -> Device {
    // Deduplicate identical (protocol, protocol_peer_id) keeping the freshest observation.
    let mut endpoints_by_key: HashMap<(ProtocolKind, String), DeviceEndpoint> = HashMap::new();
    let mut ep_order: Vec<(ProtocolKind, String)> = Vec::new();

    for obs in group {
        let ep_key = (obs.endpoint.protocol, obs.endpoint.protocol_peer_id.clone());
        match endpoints_by_key.get_mut(&ep_key) {
            Some(existing) => {
                if obs.endpoint.last_seen_at >= existing.last_seen_at {
                    *existing = obs.endpoint.clone();
                }
            }
            None => {
                ep_order.push(ep_key.clone());
                endpoints_by_key.insert(ep_key, obs.endpoint.clone());
            }
        }
    }

    let endpoints: Vec<DeviceEndpoint> = ep_order
        .into_iter()
        .filter_map(|k| endpoints_by_key.remove(&k))
        .collect();

    let supported_protocols = sort_supported_protocols(&endpoints);
    let preferred_protocol =
        select_preferred_protocol(&endpoints, adapters).unwrap_or(supported_protocols[0]);
    let available_channels = aggregate_channels(&endpoints);
    let last_seen_at = endpoints
        .iter()
        .map(|ep| ep.last_seen_at)
        .max()
        .unwrap_or(0);

    // Prefer the DazzDrop observation for canonical identity & trust metadata.
    let dazzdrop_obs = group
        .iter()
        .copied()
        .filter(|obs| obs.endpoint.protocol == ProtocolKind::Dazzdrop)
        .max_by_key(|obs| obs.endpoint.last_seen_at);

    if let Some(od) = dazzdrop_obs {
        Device {
            device_id: od.endpoint.protocol_peer_id.clone(),
            display_name: od.display_name.clone(),
            device_kind: od.device_kind,
            endpoints,
            preferred_protocol,
            supported_protocols,
            public_key: od.public_key.clone(),
            key_fingerprint: od.key_fingerprint.clone(),
            trust_level: od.trust_level,
            available_channels,
            is_online: true,
            key_mismatch: od.key_mismatch,
            last_seen_at,
        }
    } else {
        // Pure third-party device card: strictly zero DazzDrop trust/key metadata.
        let primary_obs = group
            .iter()
            .copied()
            .find(|obs| obs.endpoint.protocol == preferred_protocol)
            .unwrap_or(group[0]);
        Device {
            device_id: format!(
                "{}:{}",
                primary_obs.endpoint.protocol, primary_obs.endpoint.protocol_peer_id
            ),
            display_name: primary_obs.display_name.clone(),
            device_kind: primary_obs.device_kind,
            endpoints,
            preferred_protocol,
            supported_protocols,
            public_key: None,
            key_fingerprint: None,
            trust_level: TrustLevel::Untrusted,
            available_channels,
            is_online: true,
            key_mismatch: false,
            last_seen_at,
        }
    }
}

fn aggregate_channels(endpoints: &[DeviceEndpoint]) -> Vec<ChannelKind> {
    let mut channels = Vec::new();
    for channel in ChannelKind::ALL {
        if endpoints
            .iter()
            .any(|ep| ep.available_channels.contains(&channel))
        {
            channels.push(channel);
        }
    }
    channels
}
