//! mDNS / DNS-SD LAN peer discovery and presence advertisement
//! (`specs/transport.md` §3.2–§3.3).
//!
//! Advertises `_dazzdrop._tcp.local.` (`MDNS_SERVICE_TYPE`) with minimal
//! non-sensitive TXT metadata (`v`, `id`, `name`, `kind`, `fp`) and browses
//! nearby DazzDrop peers while filtering out the local `device_id`.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dazzdrop_core::{CoreError, CoreResult, DeviceKind, ErrorCode};
use dazzdrop_protocol::PROTOCOL_VERSION;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::sync::mpsc;

use crate::channel::MDNS_SERVICE_TYPE;

const MAX_TXT_VALUE_BYTES: usize = 200;
const MAX_DNS_LABEL_BYTES: usize = 63;
const SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_millis(500);

/// Local device presence metadata published over mDNS (`_dazzdrop._tcp.local.`).
///
/// Strictly limited to non-sensitive discovery fields (`specs/transport.md` §3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanAdvertiseInfo {
    pub device_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
    pub key_fingerprint: String,
    pub port: u16,
}

/// Verified mDNS discovery record for a remote DazzDrop peer on the LAN.
///
/// Full public key identity is NOT carried in mDNS and MUST still be verified
/// during the authenticated `EncryptedPeerStream` handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredLanPeer {
    pub device_id: String,
    pub display_name: String,
    pub device_kind: DeviceKind,
    pub key_fingerprint: String,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
    pub protocol_version: u16,
}

impl DiscoveredLanPeer {
    /// Returns the preferred socket address for dialing this peer, preferring
    /// non-loopback IPv4, then any IPv4, then non-loopback IPv6, then any IPv6.
    pub fn preferred_socket_addr(&self) -> Option<SocketAddr> {
        self.addresses
            .first()
            .copied()
            .map(|ip| SocketAddr::new(ip, self.port))
    }
}

/// Asynchronous discovery events emitted by [`MdnsLanDiscovery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdnsDiscoveryEvent {
    PeerDiscovered(DiscoveredLanPeer),
    PeerLost { device_id: String },
}

/// Pure-Rust mDNS / DNS-SD LAN discovery and presence advertiser for DazzDrop.
pub struct MdnsLanDiscovery {
    daemon: ServiceDaemon,
    local_device_id: String,
    registered_fullname: Mutex<Option<String>>,
    bridge_thread: Mutex<Option<JoinHandle<()>>>,
    shut_down: AtomicBool,
}

impl fmt::Debug for MdnsLanDiscovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let advertised = self.registered_fullname.lock().ok().and_then(|g| g.clone());
        f.debug_struct("MdnsLanDiscovery")
            .field("local_device_id", &self.local_device_id)
            .field("advertised_fullname", &advertised)
            .field("shut_down", &self.shut_down.load(Ordering::Acquire))
            .finish()
    }
}

impl MdnsLanDiscovery {
    /// Starts the mDNS daemon and begins browsing `_dazzdrop._tcp.local.` for
    /// nearby peers, filtering out `local_device_id`.
    ///
    /// OS multicast failures are mapped to [`ErrorCode::DiscoveryUnavailable`]
    /// without panicking.
    pub fn start(
        local_device_id: String,
    ) -> CoreResult<(Self, mpsc::UnboundedReceiver<MdnsDiscoveryEvent>)> {
        if local_device_id.trim().is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "local_device_id must not be empty for mDNS discovery",
            ));
        }

        let daemon = ServiceDaemon::new().map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to start mDNS service daemon: {err}"),
            )
        })?;

        let browse_rx = match daemon.browse(MDNS_SERVICE_TYPE) {
            Ok(rx) => rx,
            Err(err) => {
                let _ = daemon.shutdown();
                return Err(CoreError::new(
                    ErrorCode::DiscoveryUnavailable,
                    format!("failed to browse mDNS service {MDNS_SERVICE_TYPE}: {err}"),
                ));
            }
        };

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let filter_id = local_device_id.clone();

        let bridge_handle = thread::Builder::new()
            .name("dazzdrop-mdns-bridge".to_string())
            .spawn(move || {
                run_browse_bridge(browse_rx, event_tx, &filter_id);
            })
            .map_err(|err| {
                let _ = daemon.stop_browse(MDNS_SERVICE_TYPE);
                let _ = daemon.shutdown();
                CoreError::new(
                    ErrorCode::DiscoveryUnavailable,
                    format!("failed to spawn mDNS browse bridge thread: {err}"),
                )
            })?;

        Ok((
            Self {
                daemon,
                local_device_id,
                registered_fullname: Mutex::new(None),
                bridge_thread: Mutex::new(Some(bridge_handle)),
                shut_down: AtomicBool::new(false),
            },
            event_rx,
        ))
    }

    /// Publishes or refreshes this host's `_dazzdrop._tcp.local.` presence
    /// record with minimal TXT properties (`v`, `id`, `name`, `kind`, `fp`).
    pub fn advertise(&self, info: LanAdvertiseInfo) -> CoreResult<()> {
        if self.shut_down.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                "mDNS discovery daemon has been shut down",
            ));
        }
        if info.device_id.trim().is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "advertise device_id must not be empty",
            ));
        }
        if info.port == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "advertise port must be non-zero",
            ));
        }

        let instance_name = build_instance_name(&info.device_id);
        let host_name = format!("{instance_name}.local.");
        let version_str = PROTOCOL_VERSION.to_string();
        let id_val = truncate_utf8(&info.device_id, MAX_TXT_VALUE_BYTES);
        let name_val = truncate_utf8(&info.display_name, MAX_TXT_VALUE_BYTES);
        let kind_val = info.device_kind.as_str();
        let fp_val = truncate_utf8(&info.key_fingerprint, MAX_TXT_VALUE_BYTES);

        let properties = [
            ("v", version_str.as_str()),
            ("id", id_val),
            ("name", name_val),
            ("kind", kind_val),
            ("fp", fp_val),
        ];

        let service_info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &instance_name,
            &host_name,
            (),
            info.port,
            &properties[..],
        )
        .map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to construct mDNS ServiceInfo: {err}"),
            )
        })?
        .enable_addr_auto();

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
                format!("failed to register mDNS service: {err}"),
            )
        })?;

        *guard = Some(new_fullname);
        Ok(())
    }

    /// Withdraws this host's active `_dazzdrop._tcp.local.` presence record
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
                    format!("failed to unregister mDNS service {fullname}: {err}"),
                )
            })?;
            let _ = status_rx.recv_timeout(SHUTDOWN_WAIT_TIMEOUT);
        }

        Ok(())
    }

    /// Cleanly withdraws any active advertisement, stops browsing, and shuts
    /// down the underlying mDNS daemon thread. Idempotent.
    pub fn shutdown(&self) {
        if self.shut_down.swap(true, Ordering::AcqRel) {
            return;
        }

        let _ = self.unadvertise();
        let _ = self.daemon.stop_browse(MDNS_SERVICE_TYPE);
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

impl Drop for MdnsLanDiscovery {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_browse_bridge(
    browse_rx: mdns_sd::Receiver<ServiceEvent>,
    event_tx: mpsc::UnboundedSender<MdnsDiscoveryEvent>,
    local_device_id: &str,
) {
    let mut fullname_to_device_id: HashMap<String, String> = HashMap::new();

    while let Ok(event) = browse_rx.recv() {
        match event {
            ServiceEvent::ServiceResolved(info) => {
                let Some(peer) = parse_discovered_peer(&info) else {
                    continue;
                };
                if peer.device_id == local_device_id {
                    continue;
                }
                let key = info.get_fullname().to_lowercase();
                fullname_to_device_id.insert(key, peer.device_id.clone());
                if event_tx
                    .send(MdnsDiscoveryEvent::PeerDiscovered(peer))
                    .is_err()
                {
                    break;
                }
            }
            ServiceEvent::ServiceRemoved(_ty, fullname) => {
                let key = fullname.to_lowercase();
                if let Some(device_id) = fullname_to_device_id.remove(&key) {
                    if device_id != local_device_id
                        && event_tx
                            .send(MdnsDiscoveryEvent::PeerLost { device_id })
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

fn parse_discovered_peer(info: &ServiceInfo) -> Option<DiscoveredLanPeer> {
    let port = info.get_port();
    if port == 0 {
        return None;
    }

    let device_id = info.get_property_val_str("id")?.trim().to_string();
    if device_id.is_empty() {
        return None;
    }

    let protocol_version = info
        .get_property_val_str("v")
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(PROTOCOL_VERSION);

    let display_name = info
        .get_property_val_str("name")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| device_id.clone());

    let device_kind = match info.get_property_val_str("kind").map(str::trim) {
        Some("mobile") => DeviceKind::Mobile,
        Some("web_guest") => DeviceKind::WebGuest,
        _ => DeviceKind::Desktop,
    };

    let key_fingerprint = info
        .get_property_val_str("fp")
        .map(str::trim)
        .unwrap_or_default()
        .to_string();

    let mut addresses: Vec<IpAddr> = info.get_addresses().iter().copied().collect();
    if addresses.is_empty() {
        return None;
    }
    sort_lan_addresses(&mut addresses);

    Some(DiscoveredLanPeer {
        device_id,
        display_name,
        device_kind,
        key_fingerprint,
        addresses,
        port,
        protocol_version,
    })
}

/// Sorts discovered peer IP addresses so physical RFC 1918 LAN IPv4 addresses
/// come ahead of VPN/CGNAT overlays (`100.64.0.0/10`), link-local, loopback,
/// fake-IP TUNs (`198.18.0.0/15`), and IPv6 addresses.
pub fn sort_lan_addresses(addresses: &mut [IpAddr]) {
    addresses.sort_by_key(|ip| {
        let family_rank = match ip {
            IpAddr::V4(_) => 0u8,
            IpAddr::V6(_) => 1u8,
        };
        let scope_rank = match ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                if o[0] == 198 && (18..=19).contains(&o[1]) {
                    5u8 // RFC 2544 benchmark / fake-IP proxy TUN
                } else if v4.is_loopback() {
                    4u8
                } else if v4.is_link_local() {
                    3u8
                } else if o[0] == 100 && (64..=127).contains(&o[1]) {
                    2u8 // CGNAT / Tailscale / WireGuard overlay
                } else if o[0] == 10
                    || (o[0] == 172 && (16..=31).contains(&o[1]))
                    || (o[0] == 192 && o[1] == 168)
                {
                    0u8 // RFC 1918 physical LAN
                } else {
                    1u8
                }
            }
            IpAddr::V6(v6) => {
                if v6.is_loopback() {
                    4u8
                } else if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                    3u8
                } else {
                    0u8
                }
            }
        };
        (family_rank, scope_rank, *ip)
    });
}

fn build_instance_name(device_id: &str) -> String {
    let mut sanitized = String::with_capacity(device_id.len().min(32));
    for ch in device_id.chars() {
        if ch.is_ascii_alphanumeric() {
            sanitized.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_') && !sanitized.ends_with('-') && !sanitized.is_empty() {
            sanitized.push('-');
        }
        if sanitized.len() >= 32 {
            break;
        }
    }
    let trimmed = sanitized.trim_matches('-');
    // Append a short deterministic hex suffix so distinct device_ids with
    // similar sanitized prefixes never collide on DNS instance labels.
    let digest = dazzdrop_protocol::sha256_hex(device_id.as_bytes());
    let suffix = hex::encode(&digest.as_bytes()[..4]);

    let label = if trimmed.is_empty() {
        format!("dazzdrop-{suffix}")
    } else {
        format!("dazzdrop-{trimmed}-{suffix}")
    };

    truncate_utf8(&label, MAX_DNS_LABEL_BYTES)
        .trim_end_matches('-')
        .to_string()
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
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    #[test]
    fn instance_name_is_valid_dns_label_and_collision_resistant() {
        let a = build_instance_name("dev_alpha.1");
        let b = build_instance_name("dev-alpha-1");
        assert_ne!(a, b);
        assert!(a.len() <= MAX_DNS_LABEL_BYTES);
        assert!(b.len() <= MAX_DNS_LABEL_BYTES);
        assert!(a.starts_with("dazzdrop-"));
        assert!(!a.contains('.'));
        assert!(!a.ends_with('-'));

        let unicode = build_instance_name("设备🍎");
        assert!(unicode.starts_with("dazzdrop-"));
        assert!(unicode.is_ascii());
    }

    #[test]
    fn address_sorting_prefers_rfc1918_lan_over_cgnat_and_fake_ip_tun() {
        let mut addrs = vec![
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(100, 96, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 3, 195)),
        ];
        sort_lan_addresses(&mut addrs);
        assert_eq!(addrs[0], IpAddr::V4(Ipv4Addr::new(192, 168, 3, 195)));
        assert_eq!(addrs[1], IpAddr::V4(Ipv4Addr::new(100, 96, 0, 1)));
        assert_eq!(addrs[2], IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(addrs[3], IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)));
    }

    #[test]
    fn truncate_utf8_respects_char_boundaries() {
        let s = "你好世界";
        assert_eq!(truncate_utf8(s, 5), "你");
        assert_eq!(truncate_utf8(s, 6), "你好");
    }
}
