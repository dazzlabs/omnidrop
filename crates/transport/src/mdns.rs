//! mDNS / DNS-SD LAN peer discovery and presence advertisement
//! (`specs/transport.md` §3.2–§3.3).
//!
//! Advertises `_dazzdrop._tcp.local.` (`MDNS_SERVICE_TYPE`) with minimal
//! non-sensitive TXT metadata (`v`, `id`, `name`, `kind`, `fp`) and browses
//! nearby DazzDrop peers while filtering out the local `device_id`.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dazzdrop_core::{CoreError, CoreResult, DeviceKind, ErrorCode};
use dazzdrop_protocol::PROTOCOL_VERSION;
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::sync::mpsc;

use crate::channel::MDNS_SERVICE_TYPE;
use crate::lan::{detect_preferred_lan_ipv4, is_rfc1918_lan, is_virtual_iface_name};

const MAX_TXT_VALUE_BYTES: usize = 200;
const MAX_DNS_LABEL_BYTES: usize = 63;
const SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_millis(500);

/// Loopback-scoped IPv6 link-local address (`fe80::1`) bound to `lo0` on
/// macOS/BSD. `IpAddr::is_loopback()` returns `false` for `fe80::1`, so
/// auto-address mDNS responders mistakenly advertise it on `fe80::/64` LAN
/// interfaces.
const LOOPBACK_LINK_LOCAL_V6: Ipv6Addr = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);

/// Returns `true` if `ip` is the loopback-scoped link-local IPv6 address
/// `fe80::1`, which is never a valid remote peer address.
pub fn is_loopback_link_local_v6(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V6(v6) if v6 == LOOPBACK_LINK_LOCAL_V6)
}

/// Returns `true` if `ip` is a routable non-TUN LAN IPv4 address (RFC 1918 or
/// non-loopback, non-link-local, non-CGNAT, non-fake-IP IPv4).
pub fn is_preferred_lan_ipv4(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_unspecified() || v4.is_loopback() || v4.is_link_local() {
                return false;
            }
            let o = v4.octets();
            let is_fake_ip_tun = o[0] == 198 && (18..=19).contains(&o[1]);
            let is_cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
            !is_fake_ip_tun && !is_cgnat
        }
        IpAddr::V6(_) => false,
    }
}

/// Creates a [`ServiceDaemon`] pre-configured to exclude `fe80::1` (`lo0`
/// link-local IPv6 on macOS/BSD) so it is never bound or advertised onto LAN
/// interfaces.
pub fn create_mdns_service_daemon() -> CoreResult<ServiceDaemon> {
    let daemon = ServiceDaemon::new().map_err(|err| {
        CoreError::new(
            ErrorCode::DiscoveryUnavailable,
            format!("failed to start mDNS service daemon: {err}"),
        )
    })?;
    let _ = daemon.disable_interface(IfKind::Addr(IpAddr::V6(LOOPBACK_LINK_LOCAL_V6)));
    Ok(daemon)
}

/// Selects clean host addresses for mDNS `ServiceInfo` advertisement without
/// `.enable_addr_auto()`.
///
/// Prefers physical RFC 1918 LAN IPv4 addresses (starting with
/// [`detect_preferred_lan_ipv4`]) and excludes loopback link-local `fe80::1`,
/// global/link-local IPv6 when IPv4 is available, RFC 2544 fake-IP TUNs
/// (`198.18.0.0/15`), and CGNAT/VPN overlays (`100.64.0.0/10`).
///
/// Falls back to global/ULA IPv6 on IPv6-only hosts, or `127.0.0.1` on
/// offline/loopback-only hosts.
pub fn detect_mdns_advertise_addrs() -> Vec<IpAddr> {
    let mut ipv4s: Vec<IpAddr> = Vec::new();
    if let Some(primary) = detect_preferred_lan_ipv4() {
        ipv4s.push(IpAddr::V4(primary));
    }

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in &ifaces {
            if let IpAddr::V4(v4) = iface.ip() {
                if is_rfc1918_lan(v4) && !is_virtual_iface_name(&iface.name) {
                    let ip = IpAddr::V4(v4);
                    if !ipv4s.contains(&ip) {
                        ipv4s.push(ip);
                    }
                }
            }
        }

        if !ipv4s.is_empty() {
            return ipv4s;
        }

        // Pure IPv6-only host fallback: pick non-loopback, non-link-local IPv6
        // on non-virtual interfaces (never `fe80::1` or `fe80::/10`).
        let mut ipv6s: Vec<IpAddr> = Vec::new();
        for iface in &ifaces {
            if let IpAddr::V6(v6) = iface.ip() {
                let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
                if !v6.is_unspecified()
                    && !v6.is_loopback()
                    && !is_link_local
                    && !is_virtual_iface_name(&iface.name)
                {
                    let ip = IpAddr::V6(v6);
                    if !ipv6s.contains(&ip) {
                        ipv6s.push(ip);
                    }
                }
            }
        }
        if !ipv6s.is_empty() {
            return ipv6s;
        }
    }

    if !ipv4s.is_empty() {
        return ipv4s;
    }

    vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]
}

/// Filters out loopback-scoped link-local IPv6 (`fe80::1`) and sorts the
/// remaining peer addresses so physical RFC 1918 LAN IPv4 addresses come first.
pub fn normalize_discovered_lan_addresses(addresses: &mut Vec<IpAddr>) {
    addresses.retain(|ip| !is_loopback_link_local_v6(*ip));
    sort_lan_addresses(addresses);
}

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
    /// physical RFC 1918 LAN IPv4 ahead of overlays, loopback, and IPv6.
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
    event_tx: mpsc::UnboundedSender<MdnsDiscoveryEvent>,
    fullname_to_device_id: Arc<Mutex<HashMap<String, String>>>,
    registered_fullname: Mutex<Option<String>>,
    bridge_thread: Mutex<Option<JoinHandle<()>>>,
    refresh_lock: Mutex<()>,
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

        let daemon = create_mdns_service_daemon()?;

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
        let fullname_to_device_id = Arc::new(Mutex::new(HashMap::new()));
        let bridge_handle = spawn_browse_bridge(
            browse_rx,
            event_tx.clone(),
            local_device_id.clone(),
            Arc::clone(&fullname_to_device_id),
        )
        .map_err(|err| {
            let _ = daemon.stop_browse(MDNS_SERVICE_TYPE);
            let _ = daemon.shutdown();
            err
        })?;

        Ok((
            Self {
                daemon,
                local_device_id,
                event_tx,
                fullname_to_device_id,
                registered_fullname: Mutex::new(None),
                bridge_thread: Mutex::new(Some(bridge_handle)),
                refresh_lock: Mutex::new(()),
                shut_down: AtomicBool::new(false),
            },
            event_rx,
        ))
    }

    /// Publishes or refreshes this host's `_dazzdrop._tcp.local.` presence
    /// record with minimal TXT properties (`v`, `id`, `name`, `kind`, `fp`)
    /// using explicit preferred LAN IPv4 addresses (avoiding `fe80::1` and
    /// IPv6-only records).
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

        let advertise_addrs = detect_mdns_advertise_addrs();
        if advertise_addrs.iter().all(|ip| ip.is_loopback()) {
            let _ = self.daemon.enable_interface(IfKind::LoopbackV4);
        }

        let service_info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &instance_name,
            &host_name,
            advertise_addrs.as_slice(),
            info.port,
            &properties[..],
        )
        .map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to construct mDNS ServiceInfo: {err}"),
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
                format!("failed to register mDNS service: {err}"),
            )
        })?;

        *guard = Some(new_fullname);
        Ok(())
    }

    /// Actively flushes cached `_dazzdrop._tcp.local.` browse state and issues
    /// a fresh, unsuppressed mDNS `PTR` query so online peers whose `SRV`/`A`
    /// records expired or were missed are immediately re-discovered.
    pub fn refresh_browse(&self) -> CoreResult<()> {
        let _refresh_guard = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.shut_down.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                "mDNS discovery daemon has been shut down",
            ));
        }

        let _ = self.daemon.stop_browse(MDNS_SERVICE_TYPE);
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

        let browse_rx = self.daemon.browse(MDNS_SERVICE_TYPE).map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to restart mDNS browse for {MDNS_SERVICE_TYPE}: {err}"),
            )
        })?;

        let bridge_handle = spawn_browse_bridge(
            browse_rx,
            self.event_tx.clone(),
            self.local_device_id.clone(),
            Arc::clone(&self.fullname_to_device_id),
        )?;

        *self.bridge_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(bridge_handle);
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

        let _refresh_guard = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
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

fn spawn_browse_bridge(
    browse_rx: mdns_sd::Receiver<ServiceEvent>,
    event_tx: mpsc::UnboundedSender<MdnsDiscoveryEvent>,
    local_device_id: String,
    fullname_to_device_id: Arc<Mutex<HashMap<String, String>>>,
) -> CoreResult<JoinHandle<()>> {
    thread::Builder::new()
        .name("dazzdrop-mdns-bridge".to_string())
        .spawn(move || {
            run_browse_bridge(browse_rx, event_tx, &local_device_id, fullname_to_device_id);
        })
        .map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to spawn mDNS browse bridge thread: {err}"),
            )
        })
}

fn run_browse_bridge(
    browse_rx: mdns_sd::Receiver<ServiceEvent>,
    event_tx: mpsc::UnboundedSender<MdnsDiscoveryEvent>,
    local_device_id: &str,
    fullname_to_device_id: Arc<Mutex<HashMap<String, String>>>,
) {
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
                fullname_to_device_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, peer.device_id.clone());
                if event_tx
                    .send(MdnsDiscoveryEvent::PeerDiscovered(peer))
                    .is_err()
                {
                    break;
                }
            }
            ServiceEvent::ServiceRemoved(_ty, fullname) => {
                let key = fullname.to_lowercase();
                let removed_id = fullname_to_device_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                if let Some(device_id) = removed_id {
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
    normalize_discovered_lan_addresses(&mut addresses);
    if addresses.is_empty() {
        return None;
    }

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
    fn normalize_discovered_lan_addresses_strips_loopback_link_local_v6() {
        let mut only_fe80_1 = vec![IpAddr::V6(LOOPBACK_LINK_LOCAL_V6)];
        normalize_discovered_lan_addresses(&mut only_fe80_1);
        assert!(only_fe80_1.is_empty());

        let global_v6: IpAddr = "2409:8a1e:1234:5678::42".parse().unwrap();
        let lan_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 3, 197));
        let mut mixed = vec![IpAddr::V6(LOOPBACK_LINK_LOCAL_V6), global_v6, lan_v4];
        normalize_discovered_lan_addresses(&mut mixed);
        assert_eq!(mixed, vec![lan_v4, global_v6]);
    }

    #[test]
    fn parse_discovered_peer_rejects_pure_fe80_1_and_prefers_lan_ipv4() {
        let props = [
            ("v", "1"),
            ("id", "peer-fe80-only"),
            ("name", "Bogus Mac"),
            ("kind", "desktop"),
            ("fp", "abcd1234"),
        ];
        let info_fe80 = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            "dazzdrop-fe80",
            "dazzdrop-fe80.local.",
            IpAddr::V6(LOOPBACK_LINK_LOCAL_V6),
            58051,
            &props[..],
        )
        .unwrap();
        assert!(parse_discovered_peer(&info_fe80).is_none());

        let global_v6: IpAddr = "2409:8a1e:1234:5678::42".parse().unwrap();
        let lan_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 3, 195));
        let mixed_ips = [IpAddr::V6(LOOPBACK_LINK_LOCAL_V6), global_v6, lan_v4];
        let info_mixed = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            "dazzdrop-mixed",
            "dazzdrop-mixed.local.",
            mixed_ips.as_slice(),
            58051,
            &props[..],
        )
        .unwrap();
        let peer = parse_discovered_peer(&info_mixed).unwrap();
        assert_eq!(
            peer.preferred_socket_addr(),
            Some(SocketAddr::new(lan_v4, 58051))
        );
        assert!(!peer.addresses.contains(&IpAddr::V6(LOOPBACK_LINK_LOCAL_V6)));
    }

    #[test]
    fn detect_mdns_advertise_addrs_never_includes_fe80_1_or_fake_ip_tun() {
        let addrs = detect_mdns_advertise_addrs();
        assert!(!addrs.is_empty());
        for ip in &addrs {
            assert!(!is_loopback_link_local_v6(*ip));
            if let IpAddr::V4(v4) = ip {
                let o = v4.octets();
                assert!(!(o[0] == 198 && (18..=19).contains(&o[1])));
                assert!(!(o[0] == 100 && (64..=127).contains(&o[1])));
            }
        }
    }

    #[test]
    fn truncate_utf8_respects_char_boundaries() {
        let s = "你好世界";
        assert_eq!(truncate_utf8(s, 5), "你");
        assert_eq!(truncate_utf8(s, 6), "你好");
    }
}
