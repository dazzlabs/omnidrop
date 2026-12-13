//! Pluggable Quick Share interoperability adapter (`ProtocolKind::QuickShare`,
//! `specs/adapters.md` §5.2).

use omnidrop_core::{
    AdapterDirectionSupport, AdapterStatus, ErrorCode, ProtocolAdapter,
    ProtocolAdapterCapabilities, ProtocolAdapterState, ProtocolKind,
};

/// Quick Share BLE + Wi-Fi Direct / LAN interoperability adapter.
#[derive(Debug, Clone)]
pub struct QuickShareAdapter {
    enabled: bool,
    host_supported: bool,
    bluetooth_ready: bool,
    wifi_direct_ready: bool,
}

impl QuickShareAdapter {
    /// Creates a [`QuickShareAdapter`] with ready proximity radios.
    pub fn new(enabled: bool) -> Self {
        Self::with_host_capabilities(enabled, true, true, true)
    }

    /// Creates a [`QuickShareAdapter`] reflecting explicit host hardware readiness.
    pub fn with_host_capabilities(
        enabled: bool,
        host_supported: bool,
        bluetooth_ready: bool,
        wifi_direct_ready: bool,
    ) -> Self {
        Self {
            enabled: enabled && host_supported,
            host_supported,
            bluetooth_ready,
            wifi_direct_ready,
        }
    }

    /// Updates user-configured enabled state (callers must pre-validate host support).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled && self.host_supported;
    }

    /// Reports host hardware support status independent of the user toggle.
    pub const fn host_status(&self) -> AdapterStatus {
        if !self.host_supported {
            AdapterStatus::Unsupported
        } else if !self.bluetooth_ready || !self.wifi_direct_ready {
            AdapterStatus::Degraded
        } else {
            AdapterStatus::Available
        }
    }
}

impl Default for QuickShareAdapter {
    fn default() -> Self {
        Self::new(true)
    }
}

impl ProtocolAdapter for QuickShareAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::QuickShare
    }

    fn state(&self) -> ProtocolAdapterState {
        let (status, direction_support, status_reason_code) = if !self.host_supported {
            (
                AdapterStatus::Unsupported,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterUnsupportedOnHost),
            )
        } else if !self.enabled {
            (
                AdapterStatus::Disabled,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterDisabledByUser),
            )
        } else if !self.bluetooth_ready {
            (
                AdapterStatus::Degraded,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterBluetoothRequired),
            )
        } else if !self.wifi_direct_ready {
            (
                AdapterStatus::Degraded,
                AdapterDirectionSupport::None,
                Some(ErrorCode::AdapterWifiDirectUnavailable),
            )
        } else {
            (
                AdapterStatus::Available,
                AdapterDirectionSupport::SendAndReceive,
                None,
            )
        };

        ProtocolAdapterState {
            protocol: ProtocolKind::QuickShare,
            enabled: self.enabled,
            status,
            direction_support,
            status_reason_code,
            capabilities: ProtocolAdapterCapabilities::for_protocol(ProtocolKind::QuickShare),
        }
    }
}
