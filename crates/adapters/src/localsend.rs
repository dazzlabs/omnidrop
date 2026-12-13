//! Pluggable LocalSend v2 interoperability adapter (`ProtocolKind::Localsend`,
//! `specs/adapters.md` §5.1).

use omnidrop_core::{
    AdapterDirectionSupport, AdapterStatus, ErrorCode, ProtocolAdapter,
    ProtocolAdapterCapabilities, ProtocolAdapterState, ProtocolKind,
};

/// LocalSend v2 LAN interoperability adapter.
#[derive(Debug, Clone)]
pub struct LocalSendAdapter {
    enabled: bool,
    lan_available: bool,
}

impl LocalSendAdapter {
    /// Creates a [`LocalSendAdapter`] with `enabled` toggle and healthy LAN state.
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            lan_available: true,
        }
    }

    /// Creates a [`LocalSendAdapter`] reflecting explicit host LAN availability.
    pub fn with_lan_availability(enabled: bool, lan_available: bool) -> Self {
        Self {
            enabled,
            lan_available,
        }
    }

    /// Updates user-configured enabled state.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Reports the underlying host support status independent of user toggle.
    pub const fn host_status(&self) -> AdapterStatus {
        if self.lan_available {
            AdapterStatus::Available
        } else {
            AdapterStatus::Degraded
        }
    }
}

impl Default for LocalSendAdapter {
    fn default() -> Self {
        Self::new(true)
    }
}

impl ProtocolAdapter for LocalSendAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Localsend
    }

    fn state(&self) -> ProtocolAdapterState {
        let (status, direction_support, status_reason_code) = if !self.enabled {
            (
                AdapterStatus::Disabled,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterDisabledByUser),
            )
        } else if !self.lan_available {
            (
                AdapterStatus::Degraded,
                AdapterDirectionSupport::None,
                Some(ErrorCode::DiscoveryUnavailable),
            )
        } else {
            (
                AdapterStatus::Available,
                AdapterDirectionSupport::SendAndReceive,
                None,
            )
        };

        ProtocolAdapterState {
            protocol: ProtocolKind::Localsend,
            enabled: self.enabled,
            status,
            direction_support,
            status_reason_code,
            capabilities: ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Localsend),
        }
    }
}
