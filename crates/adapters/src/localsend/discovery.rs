//! LocalSend v2 UDP multicast discovery (`224.0.0.167:53317`) with graceful
//! fallback (`ErrorCode::DiscoveryUnavailable`), own-fingerprint filtering, and
//! dynamic `discoverable` control (`specs/adapters.md` §5.1 & §6.5).

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dazzdrop_core::{CoreError, CoreResult, ErrorCode, TimestampMs};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::localsend::protocol::{
    normalize_fingerprint, now_timestamp_ms, LocalSendAnnouncement, LocalSendInfoDto,
    LocalSendPeer, LOCALSEND_MULTICAST_ADDR, LOCALSEND_MULTICAST_PORT,
};

/// Default periodic multicast announcement interval.
pub const DEFAULT_ANNOUNCE_INTERVAL: Duration = Duration::from_secs(5);

/// Events emitted by [`LocalSendMulticastDiscovery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalSendDiscoveryEvent {
    /// A remote LocalSend v2 peer announced itself on the LAN.
    PeerDiscovered(LocalSendPeer),
}

/// Configuration for [`LocalSendMulticastDiscovery`].
#[derive(Debug, Clone)]
pub struct LocalSendMulticastConfig {
    /// Multicast IPv4 group address (default: `224.0.0.167`).
    pub multicast_addr: Ipv4Addr,
    /// UDP multicast port (default: `53317`).
    pub port: u16,
    /// Local device info broadcast in announcements.
    pub local_info: LocalSendInfoDto,
    /// Interval between periodic multicast announcements when `discoverable == true`.
    pub announce_interval: Duration,
    /// Whether this device actively broadcasts presence (`ReceiveSettings.discoverable`).
    pub discoverable: bool,
    /// Enables multicast loopback (`IP_MULTICAST_LOOP`), helpful for local tests.
    pub multicast_loop: bool,
}

impl LocalSendMulticastConfig {
    /// Creates a config with standard LocalSend v2 multicast group `224.0.0.167:53317`.
    pub fn new(local_info: LocalSendInfoDto) -> Self {
        Self {
            multicast_addr: LOCALSEND_MULTICAST_ADDR,
            port: LOCALSEND_MULTICAST_PORT,
            local_info,
            announce_interval: DEFAULT_ANNOUNCE_INTERVAL,
            discoverable: true,
            multicast_loop: false,
        }
    }
}

/// Active LocalSend v2 UDP multicast discovery service.
pub struct LocalSendMulticastDiscovery {
    local_addr: SocketAddr,
    multicast_target: SocketAddrV4,
    socket: Arc<UdpSocket>,
    local_info: LocalSendInfoDto,
    discoverable: Arc<AtomicBool>,
    shutdown_tx: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl LocalSendMulticastDiscovery {
    /// Starts UDP multicast discovery on `config.multicast_addr:config.port`.
    ///
    /// Gracefully returns `Err(CoreError { code: DiscoveryUnavailable, .. })` without
    /// panicking if binding the UDP socket or joining the multicast group fails.
    pub async fn start(
        config: LocalSendMulticastConfig,
    ) -> CoreResult<(Self, mpsc::UnboundedReceiver<LocalSendDiscoveryEvent>)> {
        let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, config.port);
        let socket = UdpSocket::bind(bind_addr).await.map_err(|e| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to bind LocalSend multicast UDP socket on {bind_addr}: {e}"),
            )
        })?;

        socket
            .join_multicast_v4(config.multicast_addr, Ipv4Addr::UNSPECIFIED)
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::DiscoveryUnavailable,
                    format!(
                        "failed to join LocalSend multicast group {}: {e}",
                        config.multicast_addr
                    ),
                )
            })?;

        let _ = socket.set_multicast_loop_v4(config.multicast_loop);
        let local_addr = socket.local_addr().map_err(|e| {
            CoreError::new(
                ErrorCode::DiscoveryUnavailable,
                format!("failed to query LocalSend multicast socket local_addr: {e}"),
            )
        })?;

        let multicast_target = SocketAddrV4::new(config.multicast_addr, local_addr.port());
        let socket = Arc::new(socket);
        let discoverable = Arc::new(AtomicBool::new(config.discoverable));
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let task_socket = Arc::clone(&socket);
        let task_discoverable = Arc::clone(&discoverable);
        let task_info = config.local_info.clone();
        let announce_interval = config.announce_interval.max(Duration::from_millis(100));

        // Send an initial announcement immediately when discoverable.
        if config.discoverable {
            let _ =
                send_announcement_packet(&socket, multicast_target, &config.local_info, true).await;
        }

        let task = tokio::spawn(async move {
            let mut recv_buf = vec![0u8; 8192];
            let mut ticker = tokio::time::interval(announce_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume immediate first tick (we already sent initial announcement above).
            ticker.tick().await;

            loop {
                tokio::select! {
                    biased;
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        if task_discoverable.load(Ordering::Relaxed) {
                            let _ = send_announcement_packet(
                                &task_socket,
                                multicast_target,
                                &task_info,
                                true,
                            ).await;
                        }
                    }
                    recv_res = task_socket.recv_from(&mut recv_buf) => {
                        let Ok((len, src_addr)) = recv_res else {
                            continue;
                        };
                        if let Some((peer, should_reply)) = parse_announcement_datagram(
                            &recv_buf[..len],
                            src_addr.ip(),
                            &task_info.fingerprint,
                            now_timestamp_ms(),
                        ) {
                            if event_tx.send(LocalSendDiscoveryEvent::PeerDiscovered(peer)).is_err() {
                                break;
                            }
                            if should_reply && task_discoverable.load(Ordering::Relaxed) {
                                let _ = send_announcement_packet(
                                    &task_socket,
                                    multicast_target,
                                    &task_info,
                                    false,
                                ).await;
                            }
                        }
                    }
                }
            }
        });

        Ok((
            Self {
                local_addr,
                multicast_target,
                socket,
                local_info: config.local_info,
                discoverable,
                shutdown_tx,
                task: Some(task),
            },
            event_rx,
        ))
    }

    /// Returns the bound local UDP socket address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Updates whether this device actively broadcasts announcements (`ReceiveSettings.discoverable`).
    pub fn set_discoverable(&self, discoverable: bool) {
        self.discoverable.store(discoverable, Ordering::Relaxed);
    }

    /// Immediately broadcasts a LocalSend v2 multicast announcement (`announce = true`).
    pub async fn announce_now(&self) -> CoreResult<()> {
        send_announcement_packet(&self.socket, self.multicast_target, &self.local_info, true)
            .await
            .map(|_| ())
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::DiscoveryUnavailable,
                    format!("failed to broadcast LocalSend multicast announcement: {e}"),
                )
            })
    }

    /// Stops multicast discovery cleanly and releases background resources.
    pub fn shutdown(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.task.take() {
            handle.abort();
        }
    }
}

impl Drop for LocalSendMulticastDiscovery {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Parses a raw UDP announcement datagram into a `(LocalSendPeer, should_reply)` tuple.
///
/// Returns `None` for malformed JSON, missing required fields, unsupported protocol
/// scheme, or packets originating from our own `local_fingerprint`.
pub fn parse_announcement_datagram(
    data: &[u8],
    sender_ip: IpAddr,
    local_fingerprint: &str,
    observed_at: TimestampMs,
) -> Option<(LocalSendPeer, bool)> {
    let announcement: LocalSendAnnouncement = serde_json::from_slice(data).ok()?;
    if announcement.fingerprint.trim().is_empty()
        || announcement.alias.trim().is_empty()
        || announcement.port == 0
    {
        return None;
    }

    let proto = announcement.protocol.to_ascii_lowercase();
    if proto != "http" && proto != "https" {
        return None;
    }

    if !local_fingerprint.is_empty()
        && normalize_fingerprint(&announcement.fingerprint)
            == normalize_fingerprint(local_fingerprint)
    {
        return None;
    }

    let should_reply = announcement.announce;
    let peer = LocalSendPeer {
        alias: announcement.alias,
        version: announcement.version,
        device_model: announcement.device_model,
        device_type: announcement.device_type,
        fingerprint: announcement.fingerprint,
        ip: sender_ip,
        port: announcement.port,
        protocol: proto,
        download: announcement.download,
        last_seen_at: observed_at,
    };
    Some((peer, should_reply))
}

async fn send_announcement_packet(
    socket: &UdpSocket,
    target: SocketAddrV4,
    local_info: &LocalSendInfoDto,
    announce: bool,
) -> std::io::Result<usize> {
    let payload = serde_json::to_vec(&local_info.to_announcement(announce))
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    socket.send_to(&payload, target).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_announcement_filters_own_fingerprint_and_extracts_peer() {
        let own_fp = "aaaa1111bbbb2222";
        let remote_fp = "cccc3333dddd4444";

        let own_ann = LocalSendAnnouncement {
            alias: "My Mac".into(),
            version: "2.1".into(),
            device_model: Some("macOS".into()),
            device_type: Some("desktop".into()),
            fingerprint: own_fp.to_ascii_uppercase(),
            port: 53317,
            protocol: "https".into(),
            download: false,
            announce: true,
        };
        let own_bytes = serde_json::to_vec(&own_ann).unwrap();
        assert!(parse_announcement_datagram(
            &own_bytes,
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
            own_fp,
            1000
        )
        .is_none());

        let remote_ann = LocalSendAnnouncement {
            alias: "Bob Pixel".into(),
            version: "2.1".into(),
            device_model: Some("Android".into()),
            device_type: Some("mobile".into()),
            fingerprint: remote_fp.into(),
            port: 53317,
            protocol: "https".into(),
            download: false,
            announce: true,
        };
        let remote_bytes = serde_json::to_vec(&remote_ann).unwrap();
        let (peer, should_reply) = parse_announcement_datagram(
            &remote_bytes,
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 42)),
            own_fp,
            2000,
        )
        .unwrap();
        assert!(should_reply);
        assert_eq!(peer.alias, "Bob Pixel");
        assert_eq!(peer.fingerprint, remote_fp);
        assert_eq!(peer.base_url(), "https://192.168.1.42:53317");
        assert_eq!(peer.last_seen_at, 2000);
    }

    #[test]
    fn parse_announcement_rejects_malformed_or_unsupported_scheme() {
        assert!(parse_announcement_datagram(
            b"not-json",
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "own",
            100
        )
        .is_none());

        let bad_proto = serde_json::json!({
            "alias": "Evil",
            "version": "2.1",
            "fingerprint": "fp-1",
            "port": 53317,
            "protocol": "ftp",
            "announce": true
        });
        assert!(parse_announcement_datagram(
            &serde_json::to_vec(&bad_proto).unwrap(),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "own",
            100
        )
        .is_none());
    }
}
