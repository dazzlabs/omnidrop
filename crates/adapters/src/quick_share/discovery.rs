//! Quick Share LAN mDNS / DNS-SD discovery (`_FC9F5ED42C8A._tcp.local.`),
//! Nearby Connections endpoint name & TXT `n` record encoding/decoding, and
//! canonical [`DeviceEndpoint`] / [`DiscoveredEndpoint`] mapping
//! (`specs/adapters.md` §5.2 & §6.5).

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use dazzdrop_core::{
    ChannelKind, CoreError, CoreResult, DeviceEndpoint, DeviceKind, ErrorCode, ProtocolKind,
    TimestampMs, TrustLevel,
};
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::registry::{CorrelationSignal, DiscoveredEndpoint};

/// Canonical Quick Share / Nearby Sharing mDNS service type.
pub const QUICK_SHARE_MDNS_SERVICE: &str = "_FC9F5ED42C8A._tcp.local.";

/// Canonical Nearby Connections service ID for Quick Share.
pub const QUICK_SHARE_SERVICE_ID: &str = "NearbySharing";

/// Endpoint name header byte: version `1` (3 bits) | PCP `P2P_POINT_TO_POINT (3)` (5 bits).
const ENDPOINT_NAME_HEADER_V1_P2P: u8 = (1 << 5) | 3;

/// Fixed 4-byte length of Nearby Connections endpoint IDs.
pub const QUICK_SHARE_ENDPOINT_ID_LEN: usize = 4;

/// Fixed length of salt (2) + encrypted_metadata_key (14) in anonymous endpoint_info.
const ENDPOINT_INFO_METADATA_KEY_LEN: usize = 16;

/// Maximum UTF-8 byte length of the device display name inside endpoint_info / TXT `n`.
const MAX_ENDPOINT_DISPLAY_NAME_BYTES: usize = 200;

const SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_millis(500);

/// Returns current UNIX timestamp in milliseconds.
pub(crate) fn now_timestamp_ms() -> TimestampMs {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as TimestampMs)
        .unwrap_or(0)
}

/// Generates a random 4-character uppercase ASCII alphanumeric Quick Share `endpoint_id`.
pub fn generate_endpoint_id() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut random = [0u8; QUICK_SHARE_ENDPOINT_ID_LEN];
    OsRng.fill_bytes(&mut random);
    random
        .iter()
        .map(|&b| ALPHABET[(b as usize) % ALPHABET.len()] as char)
        .collect()
}

/// Computes the 3-byte Nearby Connections service ID hash (`SHA-256("NearbySharing")[..3]`).
fn service_id_hash() -> [u8; 3] {
    let digest = Sha256::digest(QUICK_SHARE_SERVICE_ID.as_bytes());
    [digest[0], digest[1], digest[2]]
}

/// Encodes a 4-byte ASCII Quick Share `endpoint_id` into a Nearby Connections
/// mDNS DNS-SD instance name (URL-safe Base64 without padding):
/// `[version_pcp(1) || endpoint_id(4) || sha256("NearbySharing")[..3](3) || reserved(2)]`.
pub fn encode_endpoint_name(endpoint_id: &str) -> CoreResult<String> {
    if endpoint_id.len() != QUICK_SHARE_ENDPOINT_ID_LEN || !endpoint_id.is_ascii() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "Quick Share endpoint_id must be exactly {QUICK_SHARE_ENDPOINT_ID_LEN} ASCII bytes"
            ),
        ));
    }

    let hash = service_id_hash();
    let mut raw = [0u8; 10];
    raw[0] = ENDPOINT_NAME_HEADER_V1_P2P;
    raw[1..5].copy_from_slice(endpoint_id.as_bytes());
    raw[5..8].copy_from_slice(&hash);
    raw[8] = 0;
    raw[9] = 0;

    Ok(URL_SAFE_NO_PAD.encode(raw))
}

/// Decodes a Quick Share mDNS DNS-SD instance name back into its 4-character
/// `endpoint_id`, verifying version `1` and the `NearbySharing` service ID hash.
pub fn decode_endpoint_name(encoded: &str) -> CoreResult<String> {
    let trimmed = encoded.trim().trim_end_matches('=');
    let raw = URL_SAFE_NO_PAD.decode(trimmed).map_err(|e| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("invalid Quick Share mDNS endpoint name base64: {e}"),
        )
    })?;
    if raw.len() < 8 {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "Quick Share mDNS endpoint name too short ({} bytes)",
                raw.len()
            ),
        ));
    }

    let version = (raw[0] >> 5) & 0x07;
    if version != 1 {
        return Err(CoreError::new(
            ErrorCode::ProtocolVersionUnsupported,
            format!("unsupported Quick Share mDNS endpoint name version {version}"),
        ));
    }

    let expected_hash = service_id_hash();
    if raw[5..8] != expected_hash {
        return Err(CoreError::new(
            ErrorCode::AdapterProtocolIncompatible,
            "Quick Share mDNS endpoint name service_id hash mismatch",
        ));
    }

    let endpoint_id = std::str::from_utf8(&raw[1..5]).map_err(|_| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "Quick Share endpoint_id is not valid UTF-8",
        )
    })?;
    if !endpoint_id.is_ascii() {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            "Quick Share endpoint_id must be ASCII",
        ));
    }
    Ok(endpoint_id.to_string())
}

/// Encodes Quick Share anonymous `endpoint_info` binary metadata (used in both
/// mDNS TXT `n` records and `ConnectionRequestFrame.endpoint_info`):
///
/// - Byte 0: `(version=0 << 5) | (visibility=0 << 4) | (device_type << 1)`
///   where `device_type` is `1` (Phone / `DeviceKind::Mobile`) or `3` (Laptop / `DeviceKind::Desktop`).
/// - Bytes 1..17: 16 zero bytes (anonymous mode salt + encrypted metadata key).
/// - Byte 17: UTF-8 byte length of `display_name`.
/// - Bytes 18..: UTF-8 bytes of `display_name`.
pub fn encode_endpoint_info(display_name: &str, device_kind: DeviceKind) -> Vec<u8> {
    let device_type: u8 = match device_kind {
        DeviceKind::Mobile => 1,
        DeviceKind::Desktop => 3,
        DeviceKind::WebGuest => 0,
    };
    let flags = (device_type & 0x07) << 1;
    let truncated = truncate_utf8(display_name, MAX_ENDPOINT_DISPLAY_NAME_BYTES);
    let name_bytes = truncated.as_bytes();

    let mut out = Vec::with_capacity(1 + ENDPOINT_INFO_METADATA_KEY_LEN + 1 + name_bytes.len());
    out.push(flags);
    out.extend_from_slice(&[0u8; ENDPOINT_INFO_METADATA_KEY_LEN]);
    out.push(name_bytes.len() as u8);
    out.extend_from_slice(name_bytes);
    out
}

/// Decodes Quick Share binary `endpoint_info` into `(display_name, DeviceKind)`.
pub fn decode_endpoint_info(bytes: &[u8]) -> CoreResult<(String, DeviceKind)> {
    let min_len = 1 + ENDPOINT_INFO_METADATA_KEY_LEN + 1;
    if bytes.len() < min_len {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "Quick Share endpoint_info too short ({} bytes, need at least {min_len})",
                bytes.len()
            ),
        ));
    }

    let flags = bytes[0];
    let version = (flags >> 5) & 0x07;
    if version != 0 {
        return Err(CoreError::new(
            ErrorCode::ProtocolVersionUnsupported,
            format!("unsupported Quick Share endpoint_info version {version}"),
        ));
    }

    let device_type = (flags >> 1) & 0x07;
    let device_kind = match device_type {
        1 | 2 => DeviceKind::Mobile,
        3 => DeviceKind::Desktop,
        _ => DeviceKind::Desktop,
    };

    let name_len = bytes[1 + ENDPOINT_INFO_METADATA_KEY_LEN] as usize;
    let name_start = min_len;
    let name_end = name_start + name_len;
    if bytes.len() < name_end {
        return Err(CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!(
                "Quick Share endpoint_info truncated display name (need {name_end} bytes, got {})",
                bytes.len()
            ),
        ));
    }

    let display_name = std::str::from_utf8(&bytes[name_start..name_end])
        .map_err(|e| {
            CoreError::new(
                ErrorCode::ProtocolMalformedFrame,
                format!("Quick Share endpoint_info display_name is not valid UTF-8: {e}"),
            )
        })?
        .to_string();

    Ok((display_name, device_kind))
}

/// Encodes `(display_name, device_kind)` as a URL-safe Base64 TXT `n` record value.
pub fn encode_txt_endpoint_info(display_name: &str, device_kind: DeviceKind) -> String {
    URL_SAFE_NO_PAD.encode(encode_endpoint_info(display_name, device_kind))
}

/// Decodes a Quick Share mDNS TXT `n` record value into `(display_name, device_kind)`.
pub fn decode_txt_endpoint_info(encoded: &str) -> CoreResult<(String, DeviceKind)> {
    let trimmed = encoded.trim().trim_end_matches('=');
    let raw = URL_SAFE_NO_PAD.decode(trimmed).map_err(|e| {
        CoreError::new(
            ErrorCode::ProtocolMalformedFrame,
            format!("invalid Quick Share TXT 'n' record base64: {e}"),
        )
    })?;
    decode_endpoint_info(&raw)
}

/// Discovered or probed Quick Share LAN peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickSharePeer {
    pub endpoint_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
    pub ip: IpAddr,
    pub port: u16,
    pub last_seen_at: TimestampMs,
}

impl QuickSharePeer {
    /// Returns the peer's direct TCP [`SocketAddr`].
    pub fn socket_addr(&self) -> SocketAddr {
        SocketAddr::new(self.ip, self.port)
    }

    /// Maps this peer into a canonical [`DeviceEndpoint`] (`ProtocolKind::QuickShare`,
    /// `ChannelKind::LanDirect`).
    pub fn to_device_endpoint(&self) -> DeviceEndpoint {
        DeviceEndpoint {
            protocol: ProtocolKind::QuickShare,
            protocol_peer_id: self.endpoint_id.clone(),
            available_channels: vec![ChannelKind::LanDirect],
            address_hint: Some(self.socket_addr().to_string()),
            verification_hint: None,
            last_seen_at: self.last_seen_at,
        }
    }

    /// Maps this peer into a [`DiscoveredEndpoint`] suitable for
    /// [`crate::deduplicate_devices`], carrying `LocalUnicastIp` correlation and
    /// strictly zero DazzDrop identity/trust metadata.
    pub fn to_discovered_endpoint(&self) -> DiscoveredEndpoint {
        DiscoveredEndpoint {
            display_name: self.display_name.clone(),
            device_kind: self.device_kind,
            endpoint: self.to_device_endpoint(),
            correlation: Some(CorrelationSignal::LocalUnicastIp(self.ip.to_string())),
            public_key: None,
            key_fingerprint: None,
            trust_level: TrustLevel::Untrusted,
            key_mismatch: false,
        }
    }
}

/// Asynchronous events emitted by [`QuickShareMdnsDiscovery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickShareDiscoveryEvent {
    PeerDiscovered(QuickSharePeer),
    PeerLost { endpoint_id: String },
}

/// Pure-Rust mDNS / DNS-SD LAN discovery and presence advertiser for Quick Share
/// (`_FC9F5ED42C8A._tcp.local.`).
pub struct QuickShareMdnsDiscovery {
    daemon: ServiceDaemon,
    local_endpoint_id: String,
    event_tx: mpsc::UnboundedSender<QuickShareDiscoveryEvent>,
    fullname_to_endpoint_id: Arc<Mutex<HashMap<String, String>>>,
    registered_fullname: Mutex<Option<String>>,
    bridge_thread: Mutex<Option<JoinHandle<()>>>,
    refresh_lock: Mutex<()>,
    shut_down: AtomicBool,
}

impl fmt::Debug for QuickShareMdnsDiscovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let advertised = self.registered_fullname.lock().ok().and_then(|g| g.clone());
        f.debug_struct("QuickShareMdnsDiscovery")
            .field("local_endpoint_id", &self.local_endpoint_id)
            .field("advertised_fullname", &advertised)
            .field("shut_down", &self.shut_down.load(Ordering::Acquire))
            .finish()
    }
}

impl QuickShareMdnsDiscovery {
    /// Starts browsing `_FC9F5ED42C8A._tcp.local.` and optionally advertises the
    /// local Quick Share endpoint when `discoverable == true` and `port > 0`.
    ///
    /// Gracefully returns `Err(CoreError { code: DiscoveryUnavailable, .. })` if
    /// OS multicast sockets are blocked or unavailable.
    pub fn start(
        local_endpoint_id: String,
        display_name: String,
        device_kind: DeviceKind,
        port: u16,
        discoverable: bool,
    ) -> CoreResult<(Self, mpsc::UnboundedReceiver<QuickShareDiscoveryEvent>)> {
        // Validate endpoint ID up front so subsequent advertise/filtering is deterministic.
        let _ = encode_endpoint_name(&local_endpoint_id)?;

        let daemon = dazzdrop_transport::create_mdns_service_daemon()?;

        let browse_rx = match daemon.browse(QUICK_SHARE_MDNS_SERVICE) {
            Ok(rx) => rx,
            Err(err) => {
                let _ = daemon.shutdown();
                return Err(CoreError::new(
                    ErrorCode::DiscoveryUnavailable,
                    format!(
                        "failed to browse Quick Share mDNS service {QUICK_SHARE_MDNS_SERVICE}: {err}"
                    ),
                ));
            }
        };

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let fullname_to_endpoint_id = Arc::new(Mutex::new(HashMap::new()));
        let bridge_handle = spawn_browse_bridge(
            browse_rx,
            event_tx.clone(),
            local_endpoint_id.clone(),
            Arc::clone(&fullname_to_endpoint_id),
        )
        .map_err(|err| {
            let _ = daemon.stop_browse(QUICK_SHARE_MDNS_SERVICE);
            let _ = daemon.shutdown();
            err
        })?;

        let discovery = Self {
            daemon,
            local_endpoint_id,
            event_tx,
            fullname_to_endpoint_id,
            registered_fullname: Mutex::new(None),
            bridge_thread: Mutex::new(Some(bridge_handle)),
            refresh_lock: Mutex::new(()),
            shut_down: AtomicBool::new(false),
        };

        if discoverable && port > 0 {
            if let Err(err) = discovery.advertise(&display_name, device_kind, port) {
                discovery.shutdown();
                return Err(err);
            }
        }

        Ok((discovery, event_rx))
    }

    /// Returns this instance's 4-character Quick Share `endpoint_id`.
    pub fn local_endpoint_id(&self) -> &str {
        &self.local_endpoint_id
    }

    /// Advertises or updates this host's `_FC9F5ED42C8A._tcp.local.` service
    /// record with the Quick Share TXT `n` payload.
    pub fn advertise(
        &self,
        display_name: &str,
        device_kind: DeviceKind,
        port: u16,
    ) -> CoreResult<()> {
        if self.shut_down.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                "Quick Share mDNS discovery daemon has been shut down",
            ));
        }
        if port == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "Quick Share advertise port must be non-zero",
            ));
        }

        let instance_name = encode_endpoint_name(&self.local_endpoint_id)?;
        let txt_n = encode_txt_endpoint_info(display_name, device_kind);
        let host_name = format!(
            "dazzdrop-qs-{}.local.",
            self.local_endpoint_id.to_ascii_lowercase()
        );
        let properties = [("n", txt_n.as_str())];

        let advertise_addrs = dazzdrop_transport::detect_mdns_advertise_addrs();
        if advertise_addrs.iter().all(|ip| ip.is_loopback()) {
            let _ = self.daemon.enable_interface(IfKind::LoopbackV4);
        }

        let service_info = ServiceInfo::new(
            QUICK_SHARE_MDNS_SERVICE,
            &instance_name,
            &host_name,
            advertise_addrs.as_slice(),
            port,
            &properties[..],
        )
        .map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to construct Quick Share mDNS ServiceInfo: {err}"),
            )
        })?;

        let new_fullname = service_info.get_fullname().to_string();

        let mut guard = self
            .registered_fullname
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(prev_fullname) = guard.as_deref() {
            if prev_fullname != new_fullname {
                let _ = self.daemon.unregister(prev_fullname);
            }
        }

        self.daemon.register(service_info).map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to register Quick Share mDNS service: {err}"),
            )
        })?;

        *guard = Some(new_fullname);
        Ok(())
    }

    /// Actively flushes cached `_FC9F5ED42C8A._tcp.local.` browse state and
    /// issues a fresh, unsuppressed mDNS `PTR` query so online peers are
    /// immediately re-discovered.
    pub fn refresh_browse(&self) -> CoreResult<()> {
        let _refresh_guard = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.shut_down.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                "Quick Share mDNS discovery daemon has been shut down",
            ));
        }

        let _ = self.daemon.stop_browse(QUICK_SHARE_MDNS_SERVICE);
        if let Some(handle) = self
            .bridge_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }

        if self.shut_down.load(Ordering::Acquire) {
            return Ok(());
        }

        let browse_rx = self.daemon.browse(QUICK_SHARE_MDNS_SERVICE).map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!(
                    "failed to restart Quick Share mDNS browse for {QUICK_SHARE_MDNS_SERVICE}: {err}"
                ),
            )
        })?;

        let bridge_handle = spawn_browse_bridge(
            browse_rx,
            self.event_tx.clone(),
            self.local_endpoint_id.clone(),
            Arc::clone(&self.fullname_to_endpoint_id),
        )?;

        *self.bridge_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(bridge_handle);
        Ok(())
    }

    /// Withdraws this host's active `_FC9F5ED42C8A._tcp.local.` presence record
    /// (idempotent if not currently advertising).
    pub fn unadvertise(&self) -> CoreResult<()> {
        let fullname = {
            let mut guard = self
                .registered_fullname
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.take()
        };

        if let Some(fullname) = fullname {
            let status_rx = self.daemon.unregister(&fullname).map_err(|err| {
                CoreError::new(
                    ErrorCode::DiscoveryUnavailable,
                    format!("failed to unregister Quick Share mDNS service {fullname}: {err}"),
                )
            })?;
            let _ = status_rx.recv_timeout(SHUTDOWN_WAIT_TIMEOUT);
        }

        Ok(())
    }

    /// Cleanly withdraws any active advertisement, stops browsing, and shuts
    /// down the mDNS daemon thread. Idempotent.
    pub fn shutdown(&self) {
        if self.shut_down.swap(true, Ordering::AcqRel) {
            return;
        }

        let _refresh_guard = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.unadvertise();
        let _ = self.daemon.stop_browse(QUICK_SHARE_MDNS_SERVICE);
        if let Ok(status_rx) = self.daemon.shutdown() {
            let _ = status_rx.recv_timeout(SHUTDOWN_WAIT_TIMEOUT);
        }

        if let Some(handle) = self
            .bridge_thread
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for QuickShareMdnsDiscovery {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_browse_bridge(
    browse_rx: mdns_sd::Receiver<ServiceEvent>,
    event_tx: mpsc::UnboundedSender<QuickShareDiscoveryEvent>,
    local_endpoint_id: String,
    fullname_to_endpoint_id: Arc<Mutex<HashMap<String, String>>>,
) -> CoreResult<JoinHandle<()>> {
    thread::Builder::new()
        .name("dazzdrop-qs-mdns-bridge".to_string())
        .spawn(move || {
            run_browse_bridge(
                browse_rx,
                event_tx,
                &local_endpoint_id,
                fullname_to_endpoint_id,
            );
        })
        .map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to spawn Quick Share mDNS bridge thread: {err}"),
            )
        })
}

fn run_browse_bridge(
    browse_rx: mdns_sd::Receiver<ServiceEvent>,
    event_tx: mpsc::UnboundedSender<QuickShareDiscoveryEvent>,
    local_endpoint_id: &str,
    fullname_to_endpoint_id: Arc<Mutex<HashMap<String, String>>>,
) {
    while let Ok(event) = browse_rx.recv() {
        match event {
            ServiceEvent::ServiceResolved(info) => {
                let Some(peer) = parse_service_info(&info) else {
                    continue;
                };
                if peer.endpoint_id == local_endpoint_id {
                    continue;
                }
                let key = info.get_fullname().to_lowercase();
                fullname_to_endpoint_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, peer.endpoint_id.clone());
                if event_tx
                    .send(QuickShareDiscoveryEvent::PeerDiscovered(peer))
                    .is_err()
                {
                    break;
                }
            }
            ServiceEvent::ServiceRemoved(_ty, fullname) => {
                let key = fullname.to_lowercase();
                let removed_id = fullname_to_endpoint_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                if let Some(endpoint_id) = removed_id {
                    if endpoint_id != local_endpoint_id
                        && event_tx
                            .send(QuickShareDiscoveryEvent::PeerLost { endpoint_id })
                            .is_err()
                    {
                        break;
                    }
                }
            }
            ServiceEvent::SearchStopped(_) => break,
            ServiceEvent::SearchStarted(_) | ServiceEvent::ServiceFound(_, _) => {}
        }
    }
}

fn parse_service_info(info: &ServiceInfo) -> Option<QuickSharePeer> {
    let port = info.get_port();
    if port == 0 {
        return None;
    }

    let instance = extract_instance_label(info.get_fullname())?;
    let endpoint_id = decode_endpoint_name(instance).ok()?;

    let txt_n = info.get_property_val_str("n")?;
    let (display_name, device_kind) = decode_txt_endpoint_info(txt_n).ok()?;
    let display_name = if display_name.trim().is_empty() {
        format!("Quick Share {endpoint_id}")
    } else {
        display_name
    };

    let mut addresses: Vec<IpAddr> = info.get_addresses().iter().copied().collect();
    dazzdrop_transport::normalize_discovered_lan_addresses(&mut addresses);
    if addresses.is_empty() {
        return None;
    }

    Some(QuickSharePeer {
        endpoint_id,
        display_name,
        device_kind,
        ip: addresses[0],
        port,
        last_seen_at: now_timestamp_ms(),
    })
}

fn extract_instance_label(fullname: &str) -> Option<&str> {
    let suffix = format!(".{QUICK_SHARE_MDNS_SERVICE}");
    if fullname.len() > suffix.len()
        && fullname[fullname.len() - suffix.len()..].eq_ignore_ascii_case(&suffix)
    {
        return Some(&fullname[..fullname.len() - suffix.len()]);
    }
    fullname.split('.').next().filter(|s| !s.is_empty())
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn parse_service_info_rejects_pure_fe80_1_and_prefers_lan_ipv4_over_global_ipv6() {
        let instance = encode_endpoint_name("QS42").unwrap();
        let txt_n = encode_txt_endpoint_info("Pixel 10", DeviceKind::Mobile);
        let props = [("n", txt_n.as_str())];

        let fe80_1: IpAddr = "fe80::1".parse().unwrap();
        let info_fe80 = ServiceInfo::new(
            QUICK_SHARE_MDNS_SERVICE,
            &instance,
            "qs42.local.",
            fe80_1,
            39287,
            &props[..],
        )
        .unwrap();
        assert!(parse_service_info(&info_fe80).is_none());

        let global_v6: IpAddr = "2409:8a1e:1234::99".parse().unwrap();
        let lan_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 3, 197));
        let addrs = [fe80_1, global_v6, lan_v4];
        let info_mixed = ServiceInfo::new(
            QUICK_SHARE_MDNS_SERVICE,
            &instance,
            "qs42.local.",
            addrs.as_slice(),
            39287,
            &props[..],
        )
        .unwrap();
        let peer = parse_service_info(&info_mixed).unwrap();
        assert_eq!(peer.endpoint_id, "QS42");
        assert_eq!(peer.ip, lan_v4);
    }
}
