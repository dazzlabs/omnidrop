//! Built-in native DazzDrop protocol adapter (`ProtocolKind::Dazzdrop`).
//!
//! Core invariant (`specs/adapters.md` §2.2): `dazzdrop` can never enter
//! `AdapterStatus::Disabled` or `AdapterStatus::Unsupported`.

use dazzdrop_core::{
    AdapterDirectionSupport, AdapterStatus, ErrorCode, ProtocolAdapter,
    ProtocolAdapterCapabilities, ProtocolAdapterState, ProtocolKind,
};
use dazzdrop_transport::{DEFAULT_RELAY_HOST, MDNS_SERVICE_TYPE};

/// Built-in core DazzDrop protocol adapter.
#[derive(Debug, Clone)]
pub struct DazzdropAdapter {
    status: AdapterStatus,
    direction_support: AdapterDirectionSupport,
    status_reason_code: Option<ErrorCode>,
}

impl DazzdropAdapter {
    /// Creates a healthy native `dazzdrop` adapter (`Available`, `SendAndReceive`).
    pub fn new() -> Self {
        Self {
            status: AdapterStatus::Available,
            direction_support: AdapterDirectionSupport::SendAndReceive,
            status_reason_code: None,
        }
    }

    /// Creates a degraded `dazzdrop` adapter (e.g., restricted LAN discovery
    /// where relay or manual probe remains usable).
    pub fn degraded(direction_support: AdapterDirectionSupport, reason: ErrorCode) -> Self {
        Self {
            status: AdapterStatus::Degraded,
            direction_support,
            status_reason_code: Some(reason),
        }
    }

    /// Canonical mDNS service type advertised by the native DazzDrop adapter.
    pub const fn mdns_service_type(&self) -> &'static str {
        MDNS_SERVICE_TYPE
    }

    /// Canonical default zero-knowledge relay host for native DazzDrop fallback.
    pub const fn default_relay_host(&self) -> &'static str {
        DEFAULT_RELAY_HOST
    }
}

impl Default for DazzdropAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ProtocolAdapter for DazzdropAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Dazzdrop
    }

    fn state(&self) -> ProtocolAdapterState {
        ProtocolAdapterState {
            protocol: ProtocolKind::Dazzdrop,
            enabled: true,
            status: self.status,
            direction_support: self.direction_support,
            status_reason_code: self.status_reason_code,
            capabilities: ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Dazzdrop),
        }
    }
}
