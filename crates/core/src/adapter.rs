//! Pure, platform-agnostic protocol adapter abstraction, capability validation,
//! and deterministic protocol routing priority (`specs/adapters.md` §2–§4).

use crate::entities::{
    DeviceEndpoint, ProtocolAdapterCapabilities, ProtocolAdapterState, TransferItem,
};
use crate::enums::{
    AdapterDirectionSupport, AdapterStatus, ChannelKind, ProtocolKind, TransferDirection,
};
use crate::error::{CoreError, CoreResult, ErrorCode};

/// Canonical default protocol routing priority (`specs/adapters.md` §4.3):
/// `dazzdrop` first, followed by `localsend`, `quick_share`, and `airdrop`.
pub const PROTOCOL_PRIORITY: [ProtocolKind; 4] = [
    ProtocolKind::Dazzdrop,
    ProtocolKind::Localsend,
    ProtocolKind::QuickShare,
    ProtocolKind::Airdrop,
];

/// Returns the deterministic priority rank for `protocol` (lower is higher priority).
pub const fn protocol_priority_rank(protocol: ProtocolKind) -> u8 {
    match protocol {
        ProtocolKind::Dazzdrop => 0,
        ProtocolKind::Localsend => 1,
        ProtocolKind::QuickShare => 2,
        ProtocolKind::Airdrop => 3,
    }
}

/// Returns whether `protocol` supports the given transport `channel`
/// (`specs/adapters.md` §3 and `specs/transport.md` §2.2).
pub const fn protocol_supports_channel(protocol: ProtocolKind, channel: ChannelKind) -> bool {
    match protocol {
        ProtocolKind::Dazzdrop => matches!(
            channel,
            ChannelKind::LanDirect
                | ChannelKind::EncryptedRelay
                | ChannelKind::WebLocal
                | ChannelKind::WebRelay
        ),
        ProtocolKind::Localsend => matches!(channel, ChannelKind::LanDirect),
        ProtocolKind::QuickShare => {
            matches!(
                channel,
                ChannelKind::ProximityDirect | ChannelKind::LanDirect
            )
        }
        ProtocolKind::Airdrop => {
            matches!(
                channel,
                ChannelKind::ProximityDirect | ChannelKind::LanDirect
            )
        }
    }
}

/// Pure, platform-agnostic protocol adapter contract describing static/runtime
/// metadata, capabilities, direction support, and item preflight validation.
pub trait ProtocolAdapter {
    /// Canonical protocol identifier implemented by this adapter.
    fn protocol(&self) -> ProtocolKind;

    /// Current adaptive runtime state on the host.
    fn state(&self) -> ProtocolAdapterState;

    /// Read-only protocol capability declaration.
    fn capabilities(&self) -> ProtocolAdapterCapabilities {
        self.state().capabilities
    }

    /// Current effective direction support on the host.
    fn direction_support(&self) -> AdapterDirectionSupport {
        self.state().direction_support
    }

    /// Validates whether `items` can be transferred in `direction` given this
    /// adapter's current runtime status, direction support, and capabilities.
    fn validate_items(
        &self,
        direction: TransferDirection,
        items: &[TransferItem],
    ) -> CoreResult<()> {
        validate_items_for_adapter(&self.state(), direction, items)
    }
}

/// Returns `true` if `state` represents an enabled adapter capable of sending
/// on the current host (`specs/adapters.md` §4.3).
pub const fn is_adapter_send_capable(state: &ProtocolAdapterState) -> bool {
    state.enabled
        && matches!(
            state.status,
            AdapterStatus::Available | AdapterStatus::Degraded
        )
        && state.direction_support.can_send()
}

/// Deduplicates and sorts the protocols exposed by `endpoints` in canonical
/// routing priority order (`dazzdrop > localsend > quick_share > airdrop`).
pub fn sort_supported_protocols(endpoints: &[DeviceEndpoint]) -> Vec<ProtocolKind> {
    let mut supported = Vec::new();
    for protocol in PROTOCOL_PRIORITY {
        if endpoints.iter().any(|ep| ep.protocol == protocol) {
            supported.push(protocol);
        }
    }
    supported
}

/// Deterministically selects the default preferred send protocol for a peer
/// given its active `endpoints` and the host's current `adapters` states
/// (`specs/adapters.md` §4.3).
///
/// Always prefers `dazzdrop` when present on the peer and send-capable on the
/// host, then falls back in stable order: `localsend` > `quick_share` > `airdrop`.
pub fn select_preferred_protocol(
    endpoints: &[DeviceEndpoint],
    adapters: &[ProtocolAdapterState],
) -> Option<ProtocolKind> {
    for protocol in PROTOCOL_PRIORITY {
        let peer_has_endpoint = endpoints.iter().any(|ep| ep.protocol == protocol);
        if !peer_has_endpoint {
            continue;
        }
        let host_send_capable = adapters
            .iter()
            .find(|adapter| adapter.protocol == protocol)
            .is_some_and(is_adapter_send_capable);
        if host_send_capable {
            return Some(protocol);
        }
    }
    None
}

/// Validates `items` purely against `capabilities` (item kinds and
/// `max_single_item_bytes`), returning `ADAPTER_CAPABILITY_UNSUPPORTED` on
/// mismatch or `INVALID_ARGUMENT` when `items` is empty.
pub fn validate_items_against_capabilities(
    capabilities: &ProtocolAdapterCapabilities,
    items: &[TransferItem],
) -> CoreResult<()> {
    if items.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "transfer must contain at least one item",
        ));
    }

    for item in items {
        if !capabilities.supports_item_kind(item.kind) {
            return Err(CoreError::new(
                ErrorCode::AdapterCapabilityUnsupported,
                format!("adapter does not support item kind '{}'", item.kind),
            ));
        }

        if let Some(limit) = capabilities.max_single_item_bytes {
            if item.size_bytes > limit {
                return Err(CoreError::new(
                    ErrorCode::AdapterCapabilityUnsupported,
                    format!(
                        "item '{}' ({} bytes) exceeds adapter max_single_item_bytes ({limit})",
                        item.name, item.size_bytes
                    ),
                ));
            }
        }
    }

    Ok(())
}

/// Performs full adapter status, direction-support, and capability preflight
/// validation for `items` (`specs/adapters.md` §4.4).
pub fn validate_items_for_adapter(
    adapter_state: &ProtocolAdapterState,
    direction: TransferDirection,
    items: &[TransferItem],
) -> CoreResult<()> {
    match adapter_state.status {
        AdapterStatus::Unsupported => {
            return Err(CoreError::new(
                ErrorCode::AdapterUnsupportedOnHost,
                format!(
                    "protocol adapter '{}' is unsupported on this host",
                    adapter_state.protocol
                ),
            ));
        }
        AdapterStatus::Disabled => {
            return Err(CoreError::new(
                ErrorCode::AdapterDisabledByUser,
                format!(
                    "protocol adapter '{}' is disabled by user",
                    adapter_state.protocol
                ),
            ));
        }
        AdapterStatus::Available | AdapterStatus::Degraded => {
            if !adapter_state.enabled {
                return Err(CoreError::new(
                    ErrorCode::AdapterDisabledByUser,
                    format!(
                        "protocol adapter '{}' is disabled by user",
                        adapter_state.protocol
                    ),
                ));
            }
        }
    }

    let direction_allowed = match direction {
        TransferDirection::Outgoing => adapter_state.direction_support.can_send(),
        TransferDirection::Incoming => adapter_state.direction_support.can_receive(),
    };

    if !direction_allowed {
        let code = if adapter_state.status == AdapterStatus::Degraded {
            adapter_state
                .status_reason_code
                .unwrap_or(ErrorCode::AdapterCapabilityUnsupported)
        } else {
            ErrorCode::AdapterCapabilityUnsupported
        };
        return Err(CoreError::new(
            code,
            format!(
                "protocol adapter '{}' does not support {} transfers (direction_support = {})",
                adapter_state.protocol, direction, adapter_state.direction_support
            ),
        ));
    }

    validate_items_against_capabilities(&adapter_state.capabilities, items)
}

/// Executes the complete outgoing preflight route check (`specs/adapters.md` §4.4):
/// peer endpoint presence, optional channel compatibility, host adapter state,
/// direction support, and item capabilities.
pub fn validate_outgoing_route(
    peer_endpoints: &[DeviceEndpoint],
    adapter_state: &ProtocolAdapterState,
    preferred_channel: Option<ChannelKind>,
    items: &[TransferItem],
) -> CoreResult<()> {
    let protocol = adapter_state.protocol;

    if !peer_endpoints.iter().any(|ep| ep.protocol == protocol) {
        return Err(CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            format!("peer does not advertise an endpoint for protocol '{protocol}'"),
        ));
    }

    validate_items_for_adapter(adapter_state, TransferDirection::Outgoing, items)?;

    if let Some(channel) = preferred_channel {
        if !protocol_supports_channel(protocol, channel) {
            let code = if channel.is_relay() || channel.is_web() {
                ErrorCode::AdapterCapabilityUnsupported
            } else {
                ErrorCode::AdapterProtocolIncompatible
            };
            return Err(CoreError::new(
                code,
                format!("protocol '{protocol}' does not support channel '{channel}'"),
            ));
        }
    }

    Ok(())
}

/// Validates a `ProtocolAdapterConfig` update against specification invariants
/// (`specs/adapters.md` §2.1 & `specs/protocol.md` §2.1–§2.2).
pub fn validate_adapter_config_update(
    protocol: ProtocolKind,
    enabled: bool,
    require_pin: bool,
    pin_configured: bool,
    pin_provided: bool,
    host_status: AdapterStatus,
) -> CoreResult<()> {
    if protocol == ProtocolKind::Dazzdrop && !enabled {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "core protocol 'dazzdrop' cannot be disabled",
        ));
    }

    if enabled && host_status == AdapterStatus::Unsupported {
        return Err(CoreError::new(
            ErrorCode::AdapterUnsupportedOnHost,
            format!("cannot enable unsupported protocol adapter '{protocol}'"),
        ));
    }

    let capabilities = ProtocolAdapterCapabilities::for_protocol(protocol);
    if !capabilities.supports_pin_verification && (require_pin || pin_provided) {
        return Err(CoreError::new(
            ErrorCode::AdapterCapabilityUnsupported,
            format!("protocol '{protocol}' does not support PIN verification"),
        ));
    }

    if require_pin && !(pin_configured || pin_provided) {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "enabling require_pin requires an already-configured PIN or a non-empty pin parameter",
        ));
    }

    Ok(())
}
