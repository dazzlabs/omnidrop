//! Pluggable AirDrop interoperability adapter (`ProtocolKind::Airdrop`,
//! `specs/adapters.md` §5.3).
//!
//! Provides both the host-adaptive [`AirDropAdapter`] capability descriptor and
//! the full pure-Rust AirDrop LAN wire interoperability stack:
//! - [`protocol`]: Apple Binary Plist DTOs (`/Discover`, `/Ask`, `/Upload`), UTI <-> MIME helpers, [`AirDropEndpoint`], and [`AirDropPeer`]
//! - [`cpio`]: Pure-Rust streaming POSIX CPIO (`newc` `070701` + `odc` `070707`) + gzip archive writer and hardened security-first extractor
//! - [`discovery`]: `_airdrop._tcp.local.` mDNS / DNS-SD discovery and presence advertiser
//! - [`server`]: Pure-Tokio HTTPS/HTTP AirDrop server (`rcgen` + `rustls` self-signed TLS, keep-alive, session correlation)
//! - [`client`]: Pure-Tokio HTTPS/HTTP AirDrop client (`/Discover`, `/Ask`, chunked streaming CPIO-gzip `/Upload`)

pub mod client;
pub mod cpio;
pub mod discovery;
pub mod protocol;
pub mod server;

pub use client::{
    AirDropClient, AirDropClientConfig, AirDropOutgoingItem, AirDropOutgoingSource, AirDropProgress,
};
pub use cpio::{
    extract_cpio_gzip_stream, write_odc_entry, CpioArchiveWriter, CpioEntryMeta, CpioExtractLimits,
    CPIO_DIR_MODE, CPIO_FILE_MODE,
};
pub use discovery::{
    generate_airdrop_peer_id, AirDropAdvertiseInfo, AirDropDiscoveryEvent, AirDropMdnsDiscovery,
    AIRDROP_PEER_ID_HEX_LEN,
};
pub use protocol::{
    decode_bplist, encode_bplist, extension_to_uti, infer_device_kind_from_model, item_kind_to_uti,
    mime_to_uti, to_device_endpoint, to_discovered_endpoint, uti_to_item_kind, uti_to_mime,
    validate_ask_request, AirDropAskFileEntry, AirDropAskItemEntry, AirDropAskRequest,
    AirDropAskResponse, AirDropDiscoverRequest, AirDropDiscoverResponse, AirDropEndpoint,
    AirDropPeer, AIRDROP_DEFAULT_FLAGS, AIRDROP_DEFAULT_PORT, AIRDROP_MAX_ARCHIVE_ITEMS,
    AIRDROP_MAX_PLIST_BYTES, AIRDROP_MDNS_SERVICE, AIRDROP_SESSION_HEADER,
};
pub use server::{
    map_error_code_to_http_status, AirDropAskDecision, AirDropIncomingAsk, AirDropLocalInfo,
    AirDropServer, AirDropServerConfig, AirDropServerHandler, AirDropTlsIdentity,
    AirDropUploadSink, DEFAULT_AIRDROP_PENDING_SESSION_TTL, DEFAULT_AIRDROP_REQUEST_TIMEOUT,
};

use dazzdrop_core::{
    AdapterDirectionSupport, AdapterStatus, ErrorCode, ProtocolAdapter,
    ProtocolAdapterCapabilities, ProtocolAdapterState, ProtocolKind,
};

/// AirDrop proximity interoperability adapter gated on host wireless capabilities.
#[derive(Debug, Clone)]
pub struct AirDropAdapter {
    enabled: bool,
    host_supported: bool,
    bluetooth_ready: bool,
    direction_support: AdapterDirectionSupport,
}

impl AirDropAdapter {
    /// Creates an [`AirDropAdapter`] initialized for the current compile target.
    pub fn new(enabled: bool) -> Self {
        Self::for_current_host(enabled)
    }

    /// Creates an [`AirDropAdapter`] initialized for the current compile target.
    pub fn for_current_host(enabled: bool) -> Self {
        let host_supported = cfg!(any(target_os = "macos", target_os = "ios"));
        Self::with_host_capabilities(
            enabled,
            host_supported,
            true,
            if host_supported {
                AdapterDirectionSupport::SendAndReceive
            } else {
                AdapterDirectionSupport::None
            },
        )
    }

    /// Creates an [`AirDropAdapter`] with explicit host proximity capabilities.
    pub fn with_host_capabilities(
        enabled: bool,
        host_supported: bool,
        bluetooth_ready: bool,
        direction_support: AdapterDirectionSupport,
    ) -> Self {
        Self {
            enabled: enabled && host_supported,
            host_supported,
            bluetooth_ready,
            direction_support,
        }
    }

    /// Creates an [`AirDropAdapter`] with explicit host proximity capabilities
    /// (alias for [`Self::with_host_capabilities`]).
    pub fn with_state(
        enabled: bool,
        host_supported: bool,
        bluetooth_ready: bool,
        direction_support: AdapterDirectionSupport,
    ) -> Self {
        Self::with_host_capabilities(enabled, host_supported, bluetooth_ready, direction_support)
    }

    /// Updates user-configured enabled state (callers must pre-validate host support).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled && self.host_supported;
    }

    /// Reports host hardware support status independent of the user toggle.
    pub const fn host_status(&self) -> AdapterStatus {
        if !self.host_supported {
            AdapterStatus::Unsupported
        } else if !self.bluetooth_ready
            || !matches!(
                self.direction_support,
                AdapterDirectionSupport::SendAndReceive
            )
        {
            AdapterStatus::Degraded
        } else {
            AdapterStatus::Available
        }
    }
}

impl Default for AirDropAdapter {
    fn default() -> Self {
        Self::for_current_host(true)
    }
}

impl ProtocolAdapter for AirDropAdapter {
    fn protocol(&self) -> ProtocolKind {
        ProtocolKind::Airdrop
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
        } else if !matches!(
            self.direction_support,
            AdapterDirectionSupport::SendAndReceive
        ) {
            (
                AdapterStatus::Degraded,
                self.direction_support,
                Some(ErrorCode::AdapterCapabilityUnsupported),
            )
        } else {
            (AdapterStatus::Available, self.direction_support, None)
        };

        ProtocolAdapterState {
            protocol: ProtocolKind::Airdrop,
            enabled: self.enabled,
            status,
            direction_support,
            status_reason_code,
            capabilities: ProtocolAdapterCapabilities::for_protocol(ProtocolKind::Airdrop),
        }
    }
}
