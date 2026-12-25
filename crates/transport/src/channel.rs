//! Transport channel contracts, LAN mDNS service constants, and zero-knowledge
//! relay configuration (`specs/transport.md` §2–§4).

use async_trait::async_trait;
use dazzdrop_core::{
    ChannelCapabilities, ChannelKind, CoreError, CoreResult, ErrorCode, DEFAULT_RELAY_ENDPOINT,
};
use serde::{Deserialize, Serialize};

/// Canonical default zero-knowledge live relay host (`dazzdrop.dazzlabs.io`).
pub const DEFAULT_RELAY_HOST: &str = DEFAULT_RELAY_ENDPOINT;

/// Canonical mDNS / DNS-SD service type for DazzDrop LAN presence discovery.
pub const MDNS_SERVICE_TYPE: &str = "_dazzdrop._tcp.local.";

/// Default rendezvous room TTL in seconds before unpaired expiry (`specs/transport.md` §4.3).
pub const DEFAULT_RELAY_ROOM_TTL_SECONDS: u32 = 300;

/// Default active relay stream idle timeout in seconds (`specs/transport.md` §4.3).
pub const DEFAULT_RELAY_IDLE_TIMEOUT_SECONDS: u32 = 60;

/// Configuration for the stateless zero-knowledge live relay client
/// (`dazzdrop` protocol only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayConfig {
    pub enabled: bool,
    pub endpoint: String,
    pub room_ttl_seconds: u32,
    pub idle_timeout_seconds: u32,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            endpoint: DEFAULT_RELAY_HOST.to_string(),
            room_ttl_seconds: DEFAULT_RELAY_ROOM_TTL_SECONDS,
            idle_timeout_seconds: DEFAULT_RELAY_IDLE_TIMEOUT_SECONDS,
        }
    }
}

impl RelayConfig {
    /// Creates a [`RelayConfig`] targeting a custom relay host.
    pub fn with_endpoint(endpoint: impl Into<String>, enabled: bool) -> Self {
        Self {
            enabled,
            endpoint: endpoint.into(),
            ..Self::default()
        }
    }

    /// Validates relay configuration syntax and policy gates before dialing.
    pub fn validate_for_use(&self) -> CoreResult<()> {
        if !self.enabled {
            return Err(CoreError::new(
                ErrorCode::RelayDisabledByPolicy,
                "encrypted relay is disabled by local policy",
            ));
        }
        if self.endpoint.trim().is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "relay endpoint must not be empty",
            ));
        }
        if self.room_ttl_seconds == 0 || self.idle_timeout_seconds == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "relay timeouts must be greater than zero",
            ));
        }
        Ok(())
    }
}

/// Abstract transport channel contract backing `lan_direct`, `proximity_direct`,
/// `encrypted_relay`, `web_local`, and `web_relay`.
#[async_trait]
pub trait ChannelTransport: Send + Sync {
    /// Returns the canonical [`ChannelKind`] implemented by this transport.
    fn channel_kind(&self) -> ChannelKind;

    /// Returns the read-only capability matrix entry for this channel.
    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::for_channel(self.channel_kind())
    }

    /// Reports whether this channel is currently usable under host & policy conditions.
    async fn is_available(&self) -> bool;

    /// Probes reachability of a peer address or rendezvous hint on this channel.
    async fn probe(&self, address_hint: &str) -> CoreResult<()>;
}
