//! AirDrop mDNS / DNS-SD discovery (`_airdrop._tcp.local.`) with graceful
//! fallback (`ErrorCode::DiscoveryUnavailable`), own-peer filtering, and
//! dynamic `discoverable` advertising (`specs/adapters.md` §5.3 & §6.5).

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dazzdrop_core::{CoreError, CoreResult, DeviceKind, ErrorCode};
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use rand::rngs::OsRng;
use rand::RngCore;
use tokio::sync::mpsc;

use crate::airdrop::protocol::{
    infer_device_kind_from_model, now_timestamp_ms, AirDropPeer, AIRDROP_DEFAULT_FLAGS,
    AIRDROP_MDNS_SERVICE,
};

/// Canonical byte length of an AirDrop peer identifier before hex encoding (6 bytes -> 12 hex chars).
pub const AIRDROP_PEER_ID_HEX_LEN: usize = 12;

const SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_millis(500);

/// Generates a random 12-character lowercase hexadecimal AirDrop peer identifier.
pub fn generate_airdrop_peer_id() -> String {
    let mut raw = [0u8; 6];
    OsRng.fill_bytes(&mut raw);
    hex::encode(raw)
}

/// Asynchronous events emitted by [`AirDropMdnsDiscovery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AirDropDiscoveryEvent {
    PeerDiscovered(AirDropPeer),
    PeerLost { peer_id: String },
}

/// Optional parameters advertised in `_airdrop._tcp.local.` mDNS TXT records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AirDropAdvertiseInfo {
    pub display_name: String,
    pub model_name: String,
    pub flags: u16,
    pub port: u16,
    pub protocol: String,
    pub fingerprint: Option<String>,
}

/// Pure-Rust mDNS / DNS-SD LAN discovery and presence advertiser for AirDrop
/// (`_airdrop._tcp.local.`).
pub struct AirDropMdnsDiscovery {
    daemon: ServiceDaemon,
    local_peer_id: String,
    event_tx: mpsc::UnboundedSender<AirDropDiscoveryEvent>,
    fullname_to_peer_id: Arc<Mutex<HashMap<String, String>>>,
    registered_fullname: Mutex<Option<String>>,
    bridge_thread: Mutex<Option<JoinHandle<()>>>,
    refresh_lock: Mutex<()>,
    shut_down: AtomicBool,
}

impl fmt::Debug for AirDropMdnsDiscovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let advertised = self.registered_fullname.lock().ok().and_then(|g| g.clone());
        f.debug_struct("AirDropMdnsDiscovery")
            .field("local_peer_id", &self.local_peer_id)
            .field("advertised_fullname", &advertised)
            .field("shut_down", &self.shut_down.load(Ordering::Acquire))
            .finish()
    }
}

impl AirDropMdnsDiscovery {
    /// Starts browsing `_airdrop._tcp.local.` and optionally advertises the
    /// local AirDrop endpoint when `advertise_info` is `Some(...)`.
    ///
    /// Gracefully returns `Err(CoreError { code: DiscoveryUnavailable, .. })` if
    /// OS multicast sockets are blocked or unavailable.
    pub fn start(
        local_peer_id: String,
        advertise_info: Option<AirDropAdvertiseInfo>,
    ) -> CoreResult<(Self, mpsc::UnboundedReceiver<AirDropDiscoveryEvent>)> {
        let peer_id = local_peer_id.trim().to_ascii_lowercase();
        if peer_id.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "AirDrop local_peer_id must not be empty",
            ));
        }

        let daemon = dazzdrop_transport::create_mdns_service_daemon()?;

        let browse_rx = match daemon.browse(AIRDROP_MDNS_SERVICE) {
            Ok(rx) => rx,
            Err(err) => {
                let _ = daemon.shutdown();
                return Err(CoreError::new(
                    ErrorCode::DiscoveryUnavailable,
                    format!("failed to browse AirDrop mDNS service {AIRDROP_MDNS_SERVICE}: {err}"),
                ));
            }
        };

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let fullname_to_peer_id = Arc::new(Mutex::new(HashMap::new()));
        let bridge_handle = spawn_browse_bridge(
            browse_rx,
            event_tx.clone(),
            peer_id.clone(),
            Arc::clone(&fullname_to_peer_id),
        )
        .map_err(|err| {
            let _ = daemon.stop_browse(AIRDROP_MDNS_SERVICE);
            let _ = daemon.shutdown();
            err
        })?;

        let discovery = Self {
            daemon,
            local_peer_id: peer_id,
            event_tx,
            fullname_to_peer_id,
            registered_fullname: Mutex::new(None),
            bridge_thread: Mutex::new(Some(bridge_handle)),
            refresh_lock: Mutex::new(()),
            shut_down: AtomicBool::new(false),
        };

        if let Some(info) = advertise_info {
            if info.port > 0 {
                if let Err(err) = discovery.advertise(&info) {
                    discovery.shutdown();
                    return Err(err);
                }
            }
        }

        Ok((discovery, event_rx))
    }

    /// Returns this instance's lowercase AirDrop `peer_id`.
    pub fn local_peer_id(&self) -> &str {
        &self.local_peer_id
    }

    /// Advertises or updates this host's `_airdrop._tcp.local.` service record
    /// with TXT `flags=<u16>` and optional `name`, `model`, `proto`, `fp` keys.
    pub fn advertise(&self, info: &AirDropAdvertiseInfo) -> CoreResult<()> {
        if self.shut_down.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                "AirDrop mDNS discovery daemon has been shut down",
            ));
        }
        if info.port == 0 {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "AirDrop advertise port must be non-zero",
            ));
        }

        let flags_str = info.flags.to_string();
        let proto = info.protocol.trim().to_ascii_lowercase();
        let proto = if proto == "http" { "http" } else { "https" };

        let mut props: Vec<(&str, String)> = vec![("flags", flags_str), ("proto", proto.into())];
        if !info.display_name.trim().is_empty() {
            props.push(("name", info.display_name.trim().to_string()));
        }
        if !info.model_name.trim().is_empty() {
            props.push(("model", info.model_name.trim().to_string()));
        }
        if let Some(fp) = info.fingerprint.as_deref().map(str::trim) {
            if !fp.is_empty() {
                props.push(("fp", fp.to_ascii_lowercase()));
            }
        }
        let prop_refs: Vec<(&str, &str)> = props.iter().map(|(k, v)| (*k, v.as_str())).collect();

        let advertise_addrs = dazzdrop_transport::detect_mdns_advertise_addrs();
        if advertise_addrs.iter().all(|ip| ip.is_loopback()) {
            let _ = self.daemon.enable_interface(IfKind::LoopbackV4);
        }

        let host_name = format!("dazzdrop-ad-{}.local.", self.local_peer_id);
        let service_info = ServiceInfo::new(
            AIRDROP_MDNS_SERVICE,
            &self.local_peer_id,
            &host_name,
            advertise_addrs.as_slice(),
            info.port,
            &prop_refs[..],
        )
        .map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to construct AirDrop mDNS ServiceInfo: {err}"),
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
                format!("failed to register AirDrop mDNS service: {err}"),
            )
        })?;

        *guard = Some(new_fullname);
        Ok(())
    }

    /// Actively flushes cached `_airdrop._tcp.local.` browse state and issues
    /// a fresh, unsuppressed mDNS `PTR` query so online peers are immediately
    /// re-discovered.
    pub fn refresh_browse(&self) -> CoreResult<()> {
        let _refresh_guard = self.refresh_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.shut_down.load(Ordering::Acquire) {
            return Err(CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                "AirDrop mDNS discovery daemon has been shut down",
            ));
        }

        let _ = self.daemon.stop_browse(AIRDROP_MDNS_SERVICE);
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

        let browse_rx = self.daemon.browse(AIRDROP_MDNS_SERVICE).map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to restart AirDrop mDNS browse for {AIRDROP_MDNS_SERVICE}: {err}"),
            )
        })?;

        let bridge_handle = spawn_browse_bridge(
            browse_rx,
            self.event_tx.clone(),
            self.local_peer_id.clone(),
            Arc::clone(&self.fullname_to_peer_id),
        )?;

        *self.bridge_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(bridge_handle);
        Ok(())
    }

    /// Withdraws this host's active `_airdrop._tcp.local.` presence record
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
                    format!("failed to unregister AirDrop mDNS service {fullname}: {err}"),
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
        let _ = self.daemon.stop_browse(AIRDROP_MDNS_SERVICE);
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

impl Drop for AirDropMdnsDiscovery {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_browse_bridge(
    browse_rx: mdns_sd::Receiver<ServiceEvent>,
    event_tx: mpsc::UnboundedSender<AirDropDiscoveryEvent>,
    local_peer_id: String,
    fullname_to_peer_id: Arc<Mutex<HashMap<String, String>>>,
) -> CoreResult<JoinHandle<()>> {
    thread::Builder::new()
        .name("dazzdrop-airdrop-mdns-bridge".to_string())
        .spawn(move || {
            run_browse_bridge(browse_rx, event_tx, &local_peer_id, fullname_to_peer_id);
        })
        .map_err(|err| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to spawn AirDrop mDNS bridge thread: {err}"),
            )
        })
}

fn run_browse_bridge(
    browse_rx: mdns_sd::Receiver<ServiceEvent>,
    event_tx: mpsc::UnboundedSender<AirDropDiscoveryEvent>,
    local_peer_id: &str,
    fullname_to_peer_id: Arc<Mutex<HashMap<String, String>>>,
) {
    while let Ok(event) = browse_rx.recv() {
        match event {
            ServiceEvent::ServiceResolved(info) => {
                let Some(peer) = parse_service_info(&info) else {
                    continue;
                };
                if peer.peer_id.eq_ignore_ascii_case(local_peer_id) {
                    continue;
                }
                let key = info.get_fullname().to_lowercase();
                fullname_to_peer_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, peer.peer_id.clone());
                if event_tx
                    .send(AirDropDiscoveryEvent::PeerDiscovered(peer))
                    .is_err()
                {
                    break;
                }
            }
            ServiceEvent::ServiceRemoved(_ty, fullname) => {
                let key = fullname.to_lowercase();
                let removed_id = fullname_to_peer_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                if let Some(peer_id) = removed_id {
                    if !peer_id.eq_ignore_ascii_case(local_peer_id)
                        && event_tx
                            .send(AirDropDiscoveryEvent::PeerLost { peer_id })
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

/// Parses an mDNS `ServiceInfo` record for `_airdrop._tcp.local.` into an [`AirDropPeer`].
pub(crate) fn parse_service_info(info: &ServiceInfo) -> Option<AirDropPeer> {
    let port = info.get_port();
    if port == 0 {
        return None;
    }

    let instance = extract_instance_label(info.get_fullname())?;
    let peer_id = instance.trim().to_ascii_lowercase();
    if peer_id.is_empty() {
        return None;
    }

    let mut addresses: Vec<IpAddr> = info.get_addresses().iter().copied().collect();
    dazzdrop_transport::normalize_discovered_lan_addresses(&mut addresses);
    if addresses.is_empty() {
        return None;
    }

    let flags = info
        .get_property_val_str("flags")
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(AIRDROP_DEFAULT_FLAGS);

    let display_name = info
        .get_property_val_str("name")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("AirDrop {peer_id}"));

    let model_name = info
        .get_property_val_str("model")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| "Apple Device".to_string());

    let protocol = match info
        .get_property_val_str("proto")
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("http") => "http".to_string(),
        _ => "https".to_string(),
    };

    let fingerprint = info
        .get_property_val_str("fp")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    let device_kind: DeviceKind = infer_device_kind_from_model(&model_name);

    Some(AirDropPeer {
        peer_id,
        display_name,
        model_name,
        device_kind,
        flags,
        ip: addresses[0],
        port,
        protocol,
        fingerprint,
        last_seen_at: now_timestamp_ms(),
    })
}

fn extract_instance_label(fullname: &str) -> Option<&str> {
    let suffix = format!(".{AIRDROP_MDNS_SERVICE}");
    if fullname.len() > suffix.len()
        && fullname[fullname.len() - suffix.len()..].eq_ignore_ascii_case(&suffix)
    {
        return Some(&fullname[..fullname.len() - suffix.len()]);
    }
    fullname.split('.').next().filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn generated_peer_id_is_12_lowercase_hex_chars() {
        let id1 = generate_airdrop_peer_id();
        let id2 = generate_airdrop_peer_id();
        assert_eq!(id1.len(), AIRDROP_PEER_ID_HEX_LEN);
        assert!(id1
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(id1, id2);
    }

    #[test]
    fn parse_service_info_extracts_txt_flags_name_proto_and_fp() {
        let props = [
            ("flags", "1019"),
            ("name", "Alice Mac"),
            ("model", "MacBookPro18,3"),
            ("proto", "https"),
            ("fp", "ABCD1234"),
        ];
        let info = ServiceInfo::new(
            AIRDROP_MDNS_SERVICE,
            "a1b2c3d4e5f6",
            "alice.local.",
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)),
            8770,
            &props[..],
        )
        .unwrap();

        let peer = parse_service_info(&info).unwrap();
        assert_eq!(peer.peer_id, "a1b2c3d4e5f6");
        assert_eq!(peer.display_name, "Alice Mac");
        assert_eq!(peer.model_name, "MacBookPro18,3");
        assert_eq!(peer.device_kind, DeviceKind::Desktop);
        assert_eq!(peer.flags, AIRDROP_DEFAULT_FLAGS);
        assert_eq!(peer.ip, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77)));
        assert_eq!(peer.port, 8770);
        assert_eq!(peer.protocol, "https");
        assert_eq!(peer.fingerprint.as_deref(), Some("abcd1234"));
    }

    #[test]
    fn parse_service_info_rejects_pure_fe80_1_and_prefers_lan_ipv4_over_global_ipv6() {
        let props = [("flags", "1019"), ("name", "Alice Mac")];
        let fe80_1: IpAddr = "fe80::1".parse().unwrap();
        let info_fe80 = ServiceInfo::new(
            AIRDROP_MDNS_SERVICE,
            "a1b2c3d4e5f6",
            "alice.local.",
            fe80_1,
            8770,
            &props[..],
        )
        .unwrap();
        assert!(parse_service_info(&info_fe80).is_none());

        let global_v6: IpAddr = "2409:8a1e:1234::99".parse().unwrap();
        let lan_v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 3, 197));
        let addrs = [fe80_1, global_v6, lan_v4];
        let info_mixed = ServiceInfo::new(
            AIRDROP_MDNS_SERVICE,
            "a1b2c3d4e5f6",
            "alice.local.",
            addrs.as_slice(),
            8770,
            &props[..],
        )
        .unwrap();
        let peer = parse_service_info(&info_mixed).unwrap();
        assert_eq!(peer.ip, lan_v4);
    }
}
