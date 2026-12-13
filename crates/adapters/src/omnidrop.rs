//! Built-in native OmniDrop protocol adapter (`ProtocolKind::Omnidrop`).
//!
//! Core invariant (`specs/adapters.md` §2.2): `omnidrop` can never enter
//! `AdapterStatus::Disabled` or `AdapterStatus::Unsupported`.

use omnidrop_core::{
    AdapterDirectionSupport, AdapterStatus, ErrorCode, ProtocolAdapter,
    ProtocolAdapterCapabilities, ProtocolAdapterState, ProtocolKind,
};
use omnidrop_transport::{DEFAULT_RELAY_HOST, MDNS_SERVICE_TYPE};

/// Built-in core OmniDrop protocol adapter.
#[derive(Debug, Clone)]
pub struct OmnidropAdapter {
    status: AdapterStatus,
    direction_support: AdapterDirectionSupport,
    status_reason_code: Option<ErrorCode>,
}

impl OmnidropAdapter {
    /// Creates a healthy native `omnidrop` adapter (`Available`, `SendAndReceive`).
    pub fn new() -> Self {
        Self {
            status: AdapterStatus::Available,
            direction_support: AdapterDirectionSupport::SendAndReceive,
            status_reason_code: None,
        }
    }

    /// Creates a degraded `omnidrop` adapter (e.g., restricted LAN discovery
    /// where relay or manual probe remains usable).
    pub fn degraded(direction_support: AdapterDirectionSupport, reason: ErrorCode) -> Self {
        Self {
            status: AdapterStatus::Degraded,
            direction_support,
            status_reason_code: Some(reason),
        }
    }

    /// Canonical mDNS service type advertised by the native OmniDrop adapter.
    pub const fn mdns_service_type(&self) -> &'static str {
        MDNS_SERVICE_TYPE
    }

    /// Canonical default zero-knowledge relay host for native OmniDrop fallback.
    pub const fn default_relay_host(&self) -> &'static str {
        DEFAULT_RELAY_HOST
    }
}

impl Default for OmnidropAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ProtocolAdapter for OmnidropAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Omnidrop
    }

    fn state(&self) -> ProtocolAdapterState {
        ProtocolAdapterState {
            protocol: ProtocolKind::Omnidrop,
            enabled: true,
            status: self.status,
            direction_support: self.direction_support,
            status_reason_code: self.status_reason_code,
            capabilities: ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Omnidrop),
        }
    }
}
