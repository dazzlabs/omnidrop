//! Persistent, lock-owning, local-IPC-serving OmniDrop runtime host
//! (`HostedRuntime`) and attached-client connection helper
//! (`connect_hosted_ipc`) (`specs/protocol.md` §2.8 & §6.6,
//! `docs/architecture.md` §6.1–§6.4).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};
use std::time::Duration;

use async_trait::async_trait;
use omnidrop_adapters::{AdapterRegistry, DiscoveredEndpoint};
use omnidrop_core::{
    ClientKind, CoreError, CoreResult, Device, DeviceKind, ErrorCode, LocalIdentity,
    ProtocolAdapterCapabilities, ProtocolAdapterConfig, ProtocolKind, ReceiveSettings,
    RuntimeInstanceInfo, RuntimeOwnerKind, TransferState,
};
use omnidrop_protocol::{
    ControlRequest, ControlResponse, EventEnvelope, EventKind, IdentityKeypair,
};
use omnidrop_storage::{
    CredentialStore, DataDirLayout, FileRuntimeLock, FileRuntimeLockGuard, LockMetadata,
    PrivateFileCredentialStore, RecoveryReport, SqliteStateStore, StagingPaths, StateStore,
    CREDENTIAL_NAMESPACE, IPC_TOKEN_FILE_NAME,
};
use omnidrop_transport::{
    LocalIpcDescriptor, LocalIpcHandler, LocalIpcTransportClient, LocalIpcTransportServer,
    MdnsLanDiscovery, OmniDropLanServer, WebLocalServer,
};
use serde_json::json;
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex, RwLock};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::airdrop_flow::{self, AirDropRuntimeHandle, AirDropRuntimeMeta};
use crate::events::EventBus;
use crate::lan_flow::{
    self, LivePairingSession, PendingIncomingOffer, PendingPairingInvitation, ReceiverResumeEntry,
    SenderResumeEntry,
};
use crate::localsend_flow::{
    self, LocalSendIncomingSession, LocalSendRuntimeHandle, LocalSendRuntimeMeta,
};
use crate::quick_share_flow::{self, QuickShareRuntimeHandle, QuickShareRuntimeMeta};
use crate::web_flow::{self, LiveWebSession, WebIncomingUploadState};
use crate::{
    current_timestamp_ms, default_display_name, default_receive_directory_for, ClientSession,
    LEGACY_DEFAULT_RECEIVE_DIRECTORY,
};

/// Internal session identifier used by direct in-process `dispatch_local` calls.
pub(crate) const LOCAL_DISPATCH_SESSION_ID: &str = "__local_host__";

/// Tracks which client session created/owns an active transfer and whether it
/// survives client detach/disconnect (`specs/protocol.md` §2.5 & §2.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferOwnership {
    pub(crate) owner_session_id: String,
    pub(crate) detach_on_disconnect: bool,
}

/// Mutable runtime state guarded by [`EngineCore::state`].
#[derive(Debug)]
pub(crate) struct EngineMutableState {
    pub(crate) identity: LocalIdentity,
    pub(crate) settings: ReceiveSettings,
    pub(crate) adapters: AdapterRegistry,
    pub(crate) sessions: HashMap<String, ClientSession>,
    pub(crate) transfer_owners: HashMap<String, TransferOwnership>,
    pub(crate) volatile_verification_codes: HashMap<String, String>,
    pub(crate) discovery_active: bool,
    pub(crate) shutting_down: bool,
    pub(crate) events: EventBus,
    pub(crate) discovered_observations: HashMap<(ProtocolKind, String), DiscoveredEndpoint>,
    pub(crate) devices: HashMap<String, Device>,
    pub(crate) pending_invitations: HashMap<String, PendingPairingInvitation>,
    pub(crate) pending_pairings: HashMap<String, Arc<LivePairingSession>>,
    pub(crate) pending_incoming_offers: HashMap<String, PendingIncomingOffer>,
    pub(crate) active_transfer_cancels: HashMap<String, watch::Sender<bool>>,
    pub(crate) localsend_incoming_sessions: HashMap<String, LocalSendIncomingSession>,
    pub(crate) quick_share_incoming_sessions: HashMap<String, String>,
    pub(crate) airdrop_incoming_sessions: HashMap<String, String>,
    pub(crate) web_sessions: HashMap<String, LiveWebSession>,
    pub(crate) web_session_tokens: HashMap<String, String>,
    pub(crate) web_incoming_uploads: HashMap<String, WebIncomingUploadState>,
    pub(crate) web_outgoing_downloads: HashMap<String, HashSet<String>>,
    /// Volatile short-TTL sender resume tokens keyed by `transfer_id` (`omnidrop` only).
    pub(crate) sender_resume_entries: HashMap<String, SenderResumeEntry>,
    /// Volatile short-TTL receiver partial staging state keyed by `resume_token` (`omnidrop` only).
    pub(crate) receiver_resume_entries: HashMap<String, ReceiverResumeEntry>,
}

/// Shared state owned by [`HostedRuntime`] and invoked by [`LocalIpcTransportServer`].
pub(crate) struct EngineCore {
    pub(crate) layout: DataDirLayout,
    pub(crate) store: SqliteStateStore,
    pub(crate) credentials: PrivateFileCredentialStore,
    pub(crate) keypair: Arc<IdentityKeypair>,
    pub(crate) lan_server: Arc<OmniDropLanServer>,
    pub(crate) lan_listen_addr: SocketAddr,
    pub(crate) mdns: Option<Arc<MdnsLanDiscovery>>,
    pub(crate) localsend_runtime: AsyncMutex<Option<LocalSendRuntimeHandle>>,
    pub(crate) localsend_meta: StdRwLock<Option<LocalSendRuntimeMeta>>,
    pub(crate) quick_share_runtime: AsyncMutex<Option<QuickShareRuntimeHandle>>,
    pub(crate) quick_share_meta: StdRwLock<Option<QuickShareRuntimeMeta>>,
    pub(crate) airdrop_runtime: AsyncMutex<Option<AirDropRuntimeHandle>>,
    pub(crate) airdrop_meta: StdRwLock<Option<AirDropRuntimeMeta>>,
    pub(crate) web_server: AsyncMutex<Option<WebLocalServer>>,
    pub(crate) web_listen_addr: StdRwLock<Option<SocketAddr>>,
    pub(crate) state: AsyncMutex<EngineMutableState>,
    pub(crate) shutdown_tx: watch::Sender<bool>,
    pub(crate) owner_kind: RuntimeOwnerKind,
    pub(crate) epoch: u64,
    pub(crate) pid: u32,
    pub(crate) started_at: u64,
    pub(crate) ipc_endpoint: String,
    pub(crate) attached_clients: AtomicU32,
    pub(crate) shutting_down_flag: AtomicBool,
}

impl fmt::Debug for EngineCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineCore")
            .field("data_dir", &self.layout.data_dir())
            .field("owner_kind", &self.owner_kind)
            .field("epoch", &self.epoch)
            .field("pid", &self.pid)
            .field("ipc_endpoint", &self.ipc_endpoint)
            .field("lan_listen_addr", &self.lan_listen_addr)
            .field("mdns_active", &self.mdns.is_some())
            .field(
                "attached_clients",
                &self.attached_clients.load(Ordering::SeqCst),
            )
            .field(
                "shutting_down",
                &self.shutting_down_flag.load(Ordering::SeqCst),
            )
            .finish()
    }
}

impl EngineCore {
    /// Returns a lock-free live snapshot of [`RuntimeInstanceInfo`].
    pub(crate) fn runtime_info(&self) -> RuntimeInstanceInfo {
        RuntimeInstanceInfo {
            epoch: self.epoch.to_string(),
            owner_kind: self.owner_kind,
            pid: self.pid,
            started_at: self.started_at,
            attached_clients: self.attached_clients.load(Ordering::SeqCst),
            ipc_endpoint: self.ipc_endpoint.clone(),
        }
    }

    /// Returns whether the runtime has entered shutdown drain mode.
    pub(crate) fn is_shutting_down(&self) -> bool {
        self.shutting_down_flag.load(Ordering::SeqCst)
    }

    /// Registers an attached client session (used by both IPC handshake and
    /// explicit `runtime.attach` calls).
    pub(crate) async fn attach_session(
        &self,
        client_kind: ClientKind,
        claims_incoming_ui: bool,
    ) -> CoreResult<(String, RuntimeInstanceInfo)> {
        let mut state = self.state.lock().await;
        if state.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down and cannot accept new attached clients",
            ));
        }

        let client_session_id = Uuid::new_v4().to_string();
        state.sessions.insert(
            client_session_id.clone(),
            ClientSession {
                client_session_id: client_session_id.clone(),
                client_kind,
                claims_incoming_ui,
            },
        );
        state.events.register_session(&client_session_id);
        self.attached_clients
            .store(state.sessions.len() as u32, Ordering::SeqCst);

        Ok((client_session_id, self.runtime_info()))
    }

    /// Detaches `client_session_id` (idempotent), unregisters its event
    /// subscriptions, closes foreground web sessions (`detach_on_disconnect == false`),
    /// and cancels any non-terminal foreground transfers owned by that session
    /// where `detach_on_disconnect == false` (preserving preset drafts bound to
    /// detached web sessions).
    pub(crate) async fn detach_session(&self, client_session_id: &str) -> bool {
        let removed = {
            let mut state = self.state.lock().await;
            let removed = state.sessions.remove(client_session_id).is_some();
            state.events.remove_session(client_session_id);
            self.attached_clients
                .store(state.sessions.len() as u32, Ordering::SeqCst);

            let detached_presets = web_flow::detached_preset_transfer_ids(&state.web_sessions);

            let foreground_transfer_ids: Vec<String> = state
                .transfer_owners
                .iter()
                .filter(|(transfer_id, owner)| {
                    owner.owner_session_id == client_session_id
                        && !owner.detach_on_disconnect
                        && !detached_presets.contains(*transfer_id)
                })
                .map(|(transfer_id, _)| transfer_id.clone())
                .collect();

            if !foreground_transfer_ids.is_empty() {
                let now = current_timestamp_ms();
                let default_receive_dir = state.settings.receive_directory.clone();
                for transfer_id in foreground_transfer_ids {
                    state.transfer_owners.remove(&transfer_id);
                    state.volatile_verification_codes.remove(&transfer_id);
                    state.pending_incoming_offers.remove(&transfer_id);
                    localsend_flow::remove_incoming_session_by_transfer_id(
                        &mut state.localsend_incoming_sessions,
                        &transfer_id,
                    );
                    quick_share_flow::remove_incoming_session_by_transfer_id(
                        &mut state.quick_share_incoming_sessions,
                        &transfer_id,
                    );
                    airdrop_flow::remove_incoming_session_by_transfer_id(
                        &mut state.airdrop_incoming_sessions,
                        &transfer_id,
                    );
                    if let Some(up) = state.web_incoming_uploads.remove(&transfer_id) {
                        let _ =
                            up.decision_tx
                                .send(web_flow::WebIncomingUploadDecision::Cancelled(
                                    ErrorCode::TransferCancelledLocal,
                                ));
                    }
                    state.web_outgoing_downloads.remove(&transfer_id);
                    if let Some(cancel_tx) = state.active_transfer_cancels.remove(&transfer_id) {
                        let _ = cancel_tx.send(true);
                    }

                    if let Ok(Some(mut transfer)) = self.store.get_transfer(&transfer_id).await {
                        if !transfer.state.is_terminal() {
                            let prev = transfer.state;
                            if TransferState::transition_at(
                                &mut transfer,
                                TransferState::Cancelled,
                                Some(ErrorCode::TransferCancelledLocal),
                                now,
                            )
                            .is_ok()
                            {
                                transfer.error_message =
                                    Some("cancelled because owning client detached".to_string());
                                let _ = self.store.save_transfer(&transfer).await;
                                cleanup_transfer_staging_dirs(
                                    &transfer_id,
                                    &default_receive_dir,
                                    transfer.receive_directory_applied.as_deref(),
                                );
                                state.events.broadcast(
                                    now,
                                    EventKind::TransferStateChanged,
                                    transfer_state_changed_payload(&transfer, Some(prev)),
                                );
                            }
                        }
                    }
                }
            }

            removed
        };

        web_flow::detach_web_sessions_for_client(self, client_session_id).await;
        removed
    }

    /// Transitions the runtime into shutdown drain mode (idempotent):
    /// - Marks `shutting_down = true` and notifies `wait_for_shutdown()`
    /// - Broadcasts `runtime.error(RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)` once
    /// - Cancels all non-terminal transfers with `TRANSFER_CANCELLED_LOCAL` and cleans up staging
    ///
    /// Returns `true` if any attached client or active event subscriber was present
    /// so the caller can allow a brief flush window before closing IPC sockets.
    pub(crate) async fn begin_drain(&self) -> CoreResult<bool> {
        let mut state = self.state.lock().await;
        let had_clients_or_subs =
            !state.sessions.is_empty() || state.events.active_subscription_count() > 0;
        let now = current_timestamp_ms();

        if !state.shutting_down {
            state.shutting_down = true;
            self.shutting_down_flag.store(true, Ordering::SeqCst);
            let _ = self.shutdown_tx.send(true);

            state.events.broadcast(
                now,
                EventKind::RuntimeError,
                json!({
                    "error_code": ErrorCode::RuntimeOwnerShuttingDown,
                    "recoverable": true,
                    "message": "runtime owner is shutting down",
                    "details": {
                        "owner_kind": self.owner_kind,
                        "epoch": self.epoch.to_string(),
                    }
                }),
            );
        }

        for (_, cancel_tx) in state.active_transfer_cancels.drain() {
            let _ = cancel_tx.send(true);
        }
        state.pending_incoming_offers.clear();
        state.localsend_incoming_sessions.clear();
        state.quick_share_incoming_sessions.clear();
        state.airdrop_incoming_sessions.clear();
        for (_, up) in state.web_incoming_uploads.drain() {
            let _ = up
                .decision_tx
                .send(web_flow::WebIncomingUploadDecision::Cancelled(
                    ErrorCode::TransferCancelledLocal,
                ));
        }
        state.web_outgoing_downloads.clear();
        state.pending_invitations.clear();
        let drained_pairings: Vec<Arc<LivePairingSession>> =
            state.pending_pairings.drain().map(|(_, s)| s).collect();
        for session in drained_pairings {
            session.notify.notify_waiters();
        }

        let default_receive_dir = state.settings.receive_directory.clone();
        let all_transfers = self.store.list_transfers(None).await?;
        for mut transfer in all_transfers {
            if transfer.state.is_terminal() {
                continue;
            }
            let prev = transfer.state;
            TransferState::transition_at(
                &mut transfer,
                TransferState::Cancelled,
                Some(ErrorCode::TransferCancelledLocal),
                now,
            )?;
            transfer.error_message =
                Some("cancelled during host runtime shutdown drain".to_string());
            self.store.save_transfer(&transfer).await?;
            state.transfer_owners.remove(&transfer.transfer_id);
            state
                .volatile_verification_codes
                .remove(&transfer.transfer_id);
            cleanup_transfer_staging_dirs(
                &transfer.transfer_id,
                &default_receive_dir,
                transfer.receive_directory_applied.as_deref(),
            );
            state.events.broadcast(
                now,
                EventKind::TransferStateChanged,
                transfer_state_changed_payload(&transfer, Some(prev)),
            );
        }

        Ok(had_clients_or_subs)
    }
}

struct EngineIpcHandler(Arc<EngineCore>);

#[async_trait]
impl LocalIpcHandler for EngineIpcHandler {
    async fn on_attach(
        &self,
        client_kind: ClientKind,
        claims_incoming_ui: bool,
    ) -> CoreResult<(String, RuntimeInstanceInfo)> {
        self.0.attach_session(client_kind, claims_incoming_ui).await
    }

    async fn on_request(
        &self,
        client_session_id: &str,
        request: ControlRequest,
    ) -> ControlResponse {
        self.0.dispatch(client_session_id, request).await
    }

    async fn on_detach(&self, client_session_id: &str) {
        let _ = self.0.detach_session(client_session_id).await;
    }

    async fn subscribe_events(
        &self,
        client_session_id: &str,
    ) -> Option<mpsc::UnboundedReceiver<EventEnvelope>> {
        let mut state = self.0.state.lock().await;
        state.events.take_session_receiver(client_session_id)
    }
}

/// Configuration options for starting a [`HostedRuntime`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostedRuntimeOptions {
    /// Whether to bind the local-only IPC server and write `ipc.token` / `runtime.json`.
    ///
    /// Set to `false` on mobile targets where external CLI attachment is unused
    /// and app container paths can exceed Darwin's 104-byte Unix `sun_path` limit.
    pub bind_ipc: bool,
    /// Optional initial receive directory used when initializing `ReceiveSettings`
    /// for the first time (falls back to the platform default when `None`).
    pub default_receive_dir: Option<PathBuf>,
    /// Device form factor recorded when creating a new `LocalIdentity`.
    pub device_kind: DeviceKind,
}

impl Default for HostedRuntimeOptions {
    fn default() -> Self {
        Self {
            bind_ipc: true,
            default_receive_dir: None,
            device_kind: DeviceKind::Desktop,
        }
    }
}

struct HostedResources {
    bind_ipc: bool,
    ipc_server: Option<LocalIpcTransportServer>,
    lan_accept_task: Option<JoinHandle<()>>,
    mdns_event_task: Option<JoinHandle<()>>,
    lock_guard: Option<FileRuntimeLockGuard>,
}

/// Exclusive lock-owning, SQLite-backed, local-IPC-serving OmniDrop runtime host.
pub struct HostedRuntime {
    core: Arc<EngineCore>,
    recovery_report: RecoveryReport,
    shutdown_rx: watch::Receiver<bool>,
    resources: AsyncMutex<HostedResources>,
}

impl fmt::Debug for HostedRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostedRuntime")
            .field("core", &self.core)
            .field("recovery_report", &self.recovery_report)
            .finish()
    }
}

impl HostedRuntime {
    /// Starts a persistent, lock-owning, local-IPC-serving OmniDrop runtime
    /// rooted in `layout` for `owner_kind` using default options and host-adaptive adapters.
    pub async fn start(layout: DataDirLayout, owner_kind: RuntimeOwnerKind) -> CoreResult<Self> {
        Self::start_with_options(layout, owner_kind, HostedRuntimeOptions::default()).await
    }

    /// Starts a [`HostedRuntime`] with explicit [`HostedRuntimeOptions`] and
    /// default host-adaptive adapters.
    pub async fn start_with_options(
        layout: DataDirLayout,
        owner_kind: RuntimeOwnerKind,
        options: HostedRuntimeOptions,
    ) -> CoreResult<Self> {
        Self::start_with_adapters_and_options(layout, owner_kind, AdapterRegistry::new(), options)
            .await
    }

    /// Starts a [`HostedRuntime`] with an explicitly configured [`AdapterRegistry`]
    /// and default [`HostedRuntimeOptions`].
    pub async fn start_with_adapters(
        layout: DataDirLayout,
        owner_kind: RuntimeOwnerKind,
        adapters: AdapterRegistry,
    ) -> CoreResult<Self> {
        Self::start_with_adapters_and_options(
            layout,
            owner_kind,
            adapters,
            HostedRuntimeOptions::default(),
        )
        .await
    }

    /// Starts a [`HostedRuntime`] with an explicitly configured [`AdapterRegistry`]
    /// and [`HostedRuntimeOptions`].
    pub async fn start_with_adapters_and_options(
        layout: DataDirLayout,
        owner_kind: RuntimeOwnerKind,
        mut adapters: AdapterRegistry,
        options: HostedRuntimeOptions,
    ) -> CoreResult<Self> {
        // 1. Ensure per-user private data directory (`0700` on Unix).
        layout.ensure_private_dir()?;

        let now = current_timestamp_ms();
        let pid = std::process::id();
        let ipc_socket_path = layout.ipc_socket_path();
        let ipc_endpoint = if options.bind_ipc {
            ipc_socket_path.display().to_string()
        } else {
            String::new()
        };

        // 2. Acquire exclusive OS advisory `runtime.lock` FIRST before touching
        //    `db.sqlite3`, credentials, staging, or IPC files.
        let file_lock = FileRuntimeLock::new(layout.lock_path());
        let mut lock_guard = file_lock.try_acquire(LockMetadata {
            owner_kind,
            pid,
            epoch: 0,
            started_at: now,
            ipc_endpoint: ipc_endpoint.clone(),
        })?;

        // 3. Open SQLite WAL state store and execute atomic crash recovery.
        let store = SqliteStateStore::open_in_data_dir(&layout)?;
        let recovery_report = store.recover_interrupted_on_startup(now)?;
        let epoch = recovery_report.new_epoch;

        // 4. Open private credential store, load/init LocalIdentity & ReceiveSettings,
        //    sync pin_configured & AdapterRegistry, and GC orphan staging directories.
        let credentials = PrivateFileCredentialStore::in_data_dir(&layout);

        let (identity, keypair) =
            load_or_create_identity(&store, &credentials, epoch, now, options.device_kind).await?;
        let settings = load_or_create_settings(
            &store,
            &credentials,
            &mut adapters,
            layout.data_dir(),
            options.default_receive_dir.as_deref(),
            now,
        )
        .await?;

        // GC orphan staging directories on startup without touching committed files.
        gc_startup_staging(&store, &settings, &recovery_report).await?;

        // 5. Bind OmniDrop v1 LAN TCP server and optionally start mDNS discovery.
        let lan_bind_addr = lan_flow::resolve_lan_bind_addr()?;
        let local_lan_info = Arc::new(RwLock::new(lan_flow::local_lan_peer_info(&identity)));
        let (lan_server, incoming_peer_rx) =
            OmniDropLanServer::bind(lan_bind_addr, local_lan_info, Arc::clone(&keypair)).await?;
        let lan_listen_addr = lan_server.local_addr();
        let lan_server = Arc::new(lan_server);

        let (mdns, mdns_rx) = if lan_flow::is_mdns_disabled_by_env() {
            (None, None)
        } else {
            match MdnsLanDiscovery::start(identity.device_id.clone()) {
                Ok((discovery, rx)) => {
                    if settings.discoverable {
                        let _ = discovery.advertise(lan_flow::lan_advertise_info(
                            &identity,
                            lan_listen_addr.port(),
                        ));
                    }
                    (Some(Arc::new(discovery)), Some(rx))
                }
                Err(_) => {
                    // Gracefully ignore `DiscoveryUnavailable` on sandboxed hosts.
                    (None, None)
                }
            }
        };

        let localsend_enabled = adapters.get(ProtocolKind::Localsend).state().enabled;
        let quick_share_enabled = adapters.get(ProtocolKind::QuickShare).state().enabled;
        let airdrop_enabled = adapters.get(ProtocolKind::Airdrop).state().enabled;
        let allow_web_sessions = settings.allow_web_sessions;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let core = Arc::new(EngineCore {
            layout: layout.clone(),
            store,
            credentials,
            keypair,
            lan_server: Arc::clone(&lan_server),
            lan_listen_addr,
            mdns: mdns.clone(),
            localsend_runtime: AsyncMutex::new(None),
            localsend_meta: StdRwLock::new(None),
            quick_share_runtime: AsyncMutex::new(None),
            quick_share_meta: StdRwLock::new(None),
            airdrop_runtime: AsyncMutex::new(None),
            airdrop_meta: StdRwLock::new(None),
            web_server: AsyncMutex::new(None),
            web_listen_addr: StdRwLock::new(None),
            state: AsyncMutex::new(EngineMutableState {
                identity,
                settings,
                adapters,
                sessions: HashMap::new(),
                transfer_owners: HashMap::new(),
                volatile_verification_codes: HashMap::new(),
                discovery_active: true,
                shutting_down: false,
                events: EventBus::new(epoch),
                discovered_observations: HashMap::new(),
                devices: HashMap::new(),
                pending_invitations: HashMap::new(),
                pending_pairings: HashMap::new(),
                pending_incoming_offers: HashMap::new(),
                active_transfer_cancels: HashMap::new(),
                localsend_incoming_sessions: HashMap::new(),
                quick_share_incoming_sessions: HashMap::new(),
                airdrop_incoming_sessions: HashMap::new(),
                web_sessions: HashMap::new(),
                web_session_tokens: HashMap::new(),
                web_incoming_uploads: HashMap::new(),
                web_outgoing_downloads: HashMap::new(),
                sender_resume_entries: HashMap::new(),
                receiver_resume_entries: HashMap::new(),
            }),
            shutdown_tx,
            owner_kind,
            epoch,
            pid,
            started_at: now,
            ipc_endpoint: ipc_endpoint.clone(),
            attached_clients: AtomicU32::new(0),
            shutting_down_flag: AtomicBool::new(false),
        });

        // 5b. Start LocalSend v2 server & multicast discovery when `localsend` is enabled,
        //     Quick Share server & mDNS discovery when `quick_share` is enabled,
        //     and bind the `web_local` HTTP server when `allow_web_sessions == true`.
        if localsend_enabled {
            let _ = localsend_flow::start_localsend_runtime(&core).await;
        }
        if quick_share_enabled {
            let _ = quick_share_flow::start_quick_share_runtime(&core).await;
        }
        if airdrop_enabled {
            let _ = airdrop_flow::start_airdrop_runtime(&core).await;
        }
        if allow_web_sessions {
            let _ = web_flow::ensure_web_server_started(&core).await;
        }

        // 6. Optionally generate fresh 32-byte per-epoch IPC auth token, write `ipc.token` (0600),
        //    bind local-only IPC server (0600), update `runtime.lock` metadata, and write
        //    `runtime.json` (0600).
        let ipc_server = if options.bind_ipc {
            let ipc_token = omnidrop_storage::generate_random_token_hex();
            if let Err(err) =
                layout.write_private_file(layout.ipc_token_path(), ipc_token.as_bytes())
            {
                lan_server.shutdown().await;
                if let Some(ref m) = mdns {
                    m.shutdown();
                }
                return Err(err);
            }

            let server = match LocalIpcTransportServer::bind(
                &ipc_socket_path,
                ipc_token,
                Arc::new(EngineIpcHandler(Arc::clone(&core))) as Arc<dyn LocalIpcHandler>,
            ) {
                Ok(server) => server,
                Err(err) => {
                    lan_server.shutdown().await;
                    if let Some(ref m) = mdns {
                        m.shutdown();
                    }
                    remove_file_if_exists(&layout.ipc_token_path());
                    return Err(err);
                }
            };

            if let Err(err) = lock_guard.update_metadata(LockMetadata {
                owner_kind,
                pid,
                epoch,
                started_at: now,
                ipc_endpoint: ipc_endpoint.clone(),
            }) {
                let _ = server.shutdown().await;
                lan_server.shutdown().await;
                if let Some(ref m) = mdns {
                    m.shutdown();
                }
                remove_file_if_exists(&layout.ipc_token_path());
                return Err(err);
            }

            let descriptor = LocalIpcDescriptor {
                endpoint: ipc_endpoint,
                token_path: layout.ipc_token_path(),
                epoch,
                owner_kind,
                pid,
            };
            let descriptor_bytes = serde_json::to_vec_pretty(&descriptor).map_err(|err| {
                CoreError::new(
                    ErrorCode::InternalError,
                    format!("failed to serialize runtime.json descriptor: {err}"),
                )
            })?;
            if let Err(err) =
                layout.write_private_file(layout.ipc_descriptor_path(), &descriptor_bytes)
            {
                let _ = server.shutdown().await;
                lan_server.shutdown().await;
                if let Some(ref m) = mdns {
                    m.shutdown();
                }
                remove_file_if_exists(&layout.ipc_token_path());
                return Err(err);
            }

            Some(server)
        } else {
            if let Err(err) = lock_guard.update_metadata(LockMetadata {
                owner_kind,
                pid,
                epoch,
                started_at: now,
                ipc_endpoint,
            }) {
                lan_server.shutdown().await;
                if let Some(ref m) = mdns {
                    m.shutdown();
                }
                return Err(err);
            }
            None
        };

        let lan_accept_task = tokio::spawn(lan_flow::run_incoming_lan_loop(
            Arc::clone(&core),
            incoming_peer_rx,
            shutdown_rx.clone(),
        ));
        let mdns_event_task = mdns_rx.map(|rx| {
            tokio::spawn(lan_flow::run_mdns_event_loop(
                Arc::clone(&core),
                rx,
                shutdown_rx.clone(),
            ))
        });

        Ok(Self {
            core,
            recovery_report,
            shutdown_rx,
            resources: AsyncMutex::new(HostedResources {
                bind_ipc: options.bind_ipc,
                ipc_server,
                lan_accept_task: Some(lan_accept_task),
                mdns_event_task,
                lock_guard: Some(lock_guard),
            }),
        })
    }

    /// Returns the active [`DataDirLayout`].
    pub fn layout(&self) -> &DataDirLayout {
        &self.core.layout
    }

    /// Returns the bound OmniDrop Protocol v1 LAN TCP listener socket address.
    pub fn lan_listen_addr(&self) -> SocketAddr {
        self.core.lan_listen_addr
    }

    /// Returns the currently bound LocalSend v2 HTTP/HTTPS listener address,
    /// or `None` when the `localsend` adapter is disabled.
    pub fn localsend_listen_addr(&self) -> Option<SocketAddr> {
        self.core
            .localsend_meta
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|m| m.listen_addr))
    }

    /// Returns the active LocalSend v2 wire protocol (`"https"` or `"http"`),
    /// or `None` when the `localsend` adapter is disabled.
    pub fn localsend_protocol(&self) -> Option<String> {
        self.core
            .localsend_meta
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|m| m.protocol.clone()))
    }

    /// Returns the currently bound Quick Share LAN TCP listener address,
    /// or `None` when the `quick_share` adapter is disabled.
    pub fn quick_share_listen_addr(&self) -> Option<SocketAddr> {
        self.core
            .quick_share_meta
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|m| m.listen_addr))
    }

    /// Returns the currently bound AirDrop HTTPS/HTTP listener address,
    /// or `None` when the `airdrop` adapter is disabled or unsupported.
    pub fn airdrop_listen_addr(&self) -> Option<SocketAddr> {
        self.core
            .airdrop_meta
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|m| m.listen_addr))
    }

    /// Returns the active AirDrop wire protocol (`"https"` or `"http"`),
    /// or `None` when the `airdrop` adapter is disabled or unsupported.
    pub fn airdrop_protocol(&self) -> Option<String> {
        self.core
            .airdrop_meta
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|m| m.protocol.clone()))
    }

    /// Returns the currently bound clientless `WebSession` (`web_local`) HTTP
    /// listener socket address, if bound.
    pub fn web_listen_addr(&self) -> Option<SocketAddr> {
        self.core.web_listen_addr.read().ok().and_then(|g| *g)
    }

    /// Returns a live snapshot of [`RuntimeInstanceInfo`] including the current
    /// `attached_clients` count.
    pub fn runtime_info(&self) -> RuntimeInstanceInfo {
        self.core.runtime_info()
    }

    /// Returns the startup [`RecoveryReport`] produced when this host booted.
    pub fn recovery_report(&self) -> &RecoveryReport {
        &self.recovery_report
    }

    /// Registers an in-process attached client session against this hosted
    /// runtime, wiring its event channel and returning
    /// `(client_session_id, runtime_info, events_rx)`.
    pub async fn attach_local_session(
        &self,
        client_kind: ClientKind,
        claims_incoming_ui: bool,
    ) -> CoreResult<(
        String,
        RuntimeInstanceInfo,
        mpsc::UnboundedReceiver<EventEnvelope>,
    )> {
        let (client_session_id, info) = self
            .core
            .attach_session(client_kind, claims_incoming_ui)
            .await?;
        let rx = {
            let mut state = self.core.state.lock().await;
            state.events.take_session_receiver(&client_session_id)
        };
        let events_rx = rx.ok_or_else(|| {
            CoreError::new(
                ErrorCode::InternalError,
                "failed to obtain event receiver for newly attached local session",
            )
        })?;
        Ok((client_session_id, info, events_rx))
    }

    /// Detaches an in-process client session (idempotent), cleaning up its
    /// event subscriptions and any non-detached foreground transfers.
    pub async fn detach_local_session(&self, client_session_id: &str) -> bool {
        self.core.detach_session(client_session_id).await
    }

    /// Dispatches a [`ControlRequest`] directly in-process against this runtime.
    pub async fn dispatch_local(&self, request: ControlRequest) -> ControlResponse {
        self.core.dispatch(LOCAL_DISPATCH_SESSION_ID, request).await
    }

    /// Dispatches a [`ControlRequest`] on behalf of a specific `client_session_id`.
    pub async fn dispatch_for_session(
        &self,
        client_session_id: &str,
        request: ControlRequest,
    ) -> ControlResponse {
        self.core.dispatch(client_session_id, request).await
    }

    /// Completes once shutdown drain has been triggered (e.g. via `runtime.shutdown`
    /// or [`HostedRuntime::shutdown_drain`]).
    pub async fn wait_for_shutdown(&self) {
        let mut rx = self.shutdown_rx.clone();
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }

    /// Executes the ordered, idempotent Host Shutdown Drain sequence
    /// (`docs/architecture.md` §6.1, `specs/protocol.md` §2.8):
    ///
    /// 1. Marks draining & rejects new writes/`attach` (`RUNTIME_OWNER_SHUTTING_DOWN`)
    /// 2. Broadcasts `runtime.error(RUNTIME_OWNER_SHUTTING_DOWN, recoverable = true)`
    /// 3. Cancels all non-terminal transfers (`TRANSFER_CANCELLED_LOCAL`) & cleans up staging
    /// 4. Shuts down the local IPC server
    /// 5. Removes `ipc.token`, `runtime.json`, and `runtime.sock`
    /// 6. Checkpoints SQLite WAL (`PRAGMA wal_checkpoint(TRUNCATE)`)
    /// 7. Releases exclusive `runtime.lock`
    pub async fn shutdown_drain(&self) -> CoreResult<()> {
        let had_clients_or_subs = self.core.begin_drain().await?;

        let mut resources = self.resources.lock().await;
        // Tear down LocalSend v2, Quick Share, AirDrop, and WebLocalServer cleanly.
        localsend_flow::stop_localsend_runtime(&self.core).await;
        quick_share_flow::stop_quick_share_runtime(&self.core).await;
        airdrop_flow::stop_airdrop_runtime(&self.core).await;
        web_flow::shutdown_web_runtime(&self.core).await;

        // Tear down LAN TCP listener and mDNS discovery cleanly.
        self.core.lan_server.shutdown().await;
        if let Some(ref mdns) = self.core.mdns {
            mdns.shutdown();
        }
        if let Ok(mut ls_guard) = self.core.localsend_runtime.try_lock() {
            if let Some(mut handle) = ls_guard.take() {
                handle.server.shutdown();
                if let Some(ref mut disc) = handle.discovery {
                    disc.shutdown();
                }
                if let Some(task) = handle.discovery_task.take() {
                    task.abort();
                }
            }
        }
        if let Ok(mut qs_guard) = self.core.quick_share_runtime.try_lock() {
            if let Some(mut handle) = qs_guard.take() {
                handle.server.shutdown();
                if let Some(ref disc) = handle.discovery {
                    disc.shutdown();
                }
                if let Some(task) = handle.discovery_task.take() {
                    task.abort();
                }
            }
        }
        if let Ok(mut ad_guard) = self.core.airdrop_runtime.try_lock() {
            if let Some(mut handle) = ad_guard.take() {
                handle.server.shutdown();
                if let Some(ref disc) = handle.discovery {
                    disc.shutdown();
                }
                if let Some(task) = handle.discovery_task.take() {
                    task.abort();
                }
            }
        }
        if let Ok(mut web_guard) = self.core.web_server.try_lock() {
            let _ = web_guard.take();
        }
        if let Some(handle) = resources.lan_accept_task.take() {
            let _ = tokio::time::timeout(Duration::from_millis(500), handle).await;
        }
        if let Some(handle) = resources.mdns_event_task.take() {
            let _ = tokio::time::timeout(Duration::from_millis(500), handle).await;
        }

        if let Some(ipc_server) = resources.ipc_server.take() {
            if had_clients_or_subs {
                // Give IPC connection writers a brief window to flush queued
                // `runtime.shutdown` responses and `RUNTIME_OWNER_SHUTTING_DOWN` events.
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            ipc_server.shutdown().await?;
        }

        if let Some(lock_guard) = resources.lock_guard.take() {
            if resources.bind_ipc {
                remove_file_if_exists(&self.core.layout.ipc_token_path());
                remove_file_if_exists(&self.core.layout.ipc_descriptor_path());
                remove_file_if_exists(&self.core.layout.ipc_socket_path());
            }

            self.core.store.checkpoint_wal()?;
            lock_guard.release()?;
        }

        Ok(())
    }
}

impl Drop for HostedRuntime {
    fn drop(&mut self) {
        self.core.shutting_down_flag.store(true, Ordering::SeqCst);
        let _ = self.core.shutdown_tx.send(true);
        if let Some(ref mdns) = self.core.mdns {
            mdns.shutdown();
        }
        if let Ok(mut ls_guard) = self.core.localsend_runtime.try_lock() {
            if let Some(mut handle) = ls_guard.take() {
                handle.server.shutdown();
                if let Some(ref mut disc) = handle.discovery {
                    disc.shutdown();
                }
                if let Some(task) = handle.discovery_task.take() {
                    task.abort();
                }
            }
        }
        if let Ok(mut qs_guard) = self.core.quick_share_runtime.try_lock() {
            if let Some(mut handle) = qs_guard.take() {
                handle.server.shutdown();
                if let Some(ref disc) = handle.discovery {
                    disc.shutdown();
                }
                if let Some(task) = handle.discovery_task.take() {
                    task.abort();
                }
            }
        }
        if let Ok(mut ad_guard) = self.core.airdrop_runtime.try_lock() {
            if let Some(mut handle) = ad_guard.take() {
                handle.server.shutdown();
                if let Some(ref disc) = handle.discovery {
                    disc.shutdown();
                }
                if let Some(task) = handle.discovery_task.take() {
                    task.abort();
                }
            }
        }
        if let Ok(mut web_guard) = self.core.web_server.try_lock() {
            let _ = web_guard.take();
        }
        if let Ok(mut resources) = self.resources.try_lock() {
            if let Some(handle) = resources.lan_accept_task.take() {
                handle.abort();
            }
            if let Some(handle) = resources.mdns_event_task.take() {
                handle.abort();
            }
            if resources.lock_guard.is_some() && resources.bind_ipc {
                remove_file_if_exists(&self.core.layout.ipc_token_path());
                remove_file_if_exists(&self.core.layout.ipc_descriptor_path());
                remove_file_if_exists(&self.core.layout.ipc_socket_path());
            }
        }
    }
}

/// Connects an attached client to a live local [`HostedRuntime`] over local-only IPC,
/// reading `runtime.json` (or an explicit socket path) and the per-epoch `ipc.token`.
///
/// Returns [`ErrorCode::RuntimeIpcUnavailable`] if no live server or valid descriptor/token
/// is available, or [`ErrorCode::InvalidArgument`] if `explicit_ipc` is not a local-only
/// IPC endpoint.
pub async fn connect_hosted_ipc(
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    client_kind: ClientKind,
    claims_incoming_ui: bool,
) -> CoreResult<LocalIpcTransportClient> {
    let (socket_path, token_path) = resolve_ipc_connection_paths(layout, explicit_ipc)?;

    let raw_token = std::fs::read_to_string(&token_path).map_err(|err| {
        CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            format!(
                "failed to read local IPC auth token '{}': {err}",
                token_path.display()
            ),
        )
    })?;
    let token = raw_token.trim();
    if token.is_empty() {
        return Err(CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            format!(
                "local IPC auth token file '{}' is empty",
                token_path.display()
            ),
        ));
    }

    LocalIpcTransportClient::connect(&socket_path, token, client_kind, claims_incoming_ui).await
}

fn resolve_ipc_connection_paths(
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
) -> CoreResult<(PathBuf, PathBuf)> {
    let descriptor = read_ipc_descriptor(layout).ok();

    if let Some(explicit) = explicit_ipc {
        let explicit_str = explicit.to_str().ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                "explicit IPC path must be valid UTF-8",
            )
        })?;
        LocalIpcDescriptor::validate_endpoint(explicit_str)?;

        let token_path = if let Some(ref desc) = descriptor {
            if Path::new(&desc.endpoint) == explicit {
                desc.token_path.clone()
            } else {
                sibling_or_layout_token_path(explicit, layout)
            }
        } else {
            sibling_or_layout_token_path(explicit, layout)
        };

        return Ok((explicit.to_path_buf(), token_path));
    }

    let desc = read_ipc_descriptor(layout)?;
    desc.validate_local_only()?;
    Ok((PathBuf::from(desc.endpoint), desc.token_path))
}

fn sibling_or_layout_token_path(explicit_socket: &Path, layout: &DataDirLayout) -> PathBuf {
    if let Some(parent) = explicit_socket.parent() {
        let sibling = parent.join(IPC_TOKEN_FILE_NAME);
        if sibling.exists() {
            return sibling;
        }
    }
    layout.ipc_token_path()
}

fn read_ipc_descriptor(layout: &DataDirLayout) -> CoreResult<LocalIpcDescriptor> {
    let path = layout.ipc_descriptor_path();
    let bytes = std::fs::read(&path).map_err(|err| {
        CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            format!(
                "local runtime IPC descriptor '{}' is unavailable: {err}",
                path.display()
            ),
        )
    })?;
    serde_json::from_slice::<LocalIpcDescriptor>(&bytes).map_err(|err| {
        CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            format!(
                "local runtime IPC descriptor '{}' is malformed: {err}",
                path.display()
            ),
        )
    })
}

async fn load_or_create_identity(
    store: &SqliteStateStore,
    credentials: &PrivateFileCredentialStore,
    epoch: u64,
    now: u64,
    device_kind: DeviceKind,
) -> CoreResult<(LocalIdentity, Arc<IdentityKeypair>)> {
    let epoch_str = epoch.to_string();

    if let Some(mut existing) = store.load_identity().await? {
        let keypair = match credentials.get_secret(&existing.private_key_ref).await? {
            Some(secret_hex) => match decode_ed25519_seed_hex(&secret_hex) {
                Some(seed) => IdentityKeypair::from_secret_bytes(seed),
                None => {
                    let fresh = IdentityKeypair::generate();
                    let encoded = hex::encode(fresh.secret_bytes());
                    credentials
                        .set_secret(&existing.private_key_ref, &encoded)
                        .await?;
                    fresh
                }
            },
            None => {
                let fresh = IdentityKeypair::generate();
                let encoded = hex::encode(fresh.secret_bytes());
                credentials
                    .set_secret(&existing.private_key_ref, &encoded)
                    .await?;
                fresh
            }
        };

        existing.public_key = keypair.public_key_b64();
        existing.key_fingerprint = keypair.key_fingerprint();
        existing.runtime_epoch = epoch_str;
        existing.updated_at = now;
        store.save_identity(&existing).await?;
        return Ok((existing, Arc::new(keypair)));
    }

    let device_id = Uuid::new_v4().to_string();
    let private_key_ref = format!("{CREDENTIAL_NAMESPACE}/identity/{device_id}");

    // Store raw Ed25519 private key strictly in the OS/private credential store,
    // never in SQLite (`specs/core.md` §2.2, `docs/architecture.md` §6.3).
    let keypair = IdentityKeypair::generate();
    let private_key_hex = hex::encode(keypair.secret_bytes());
    credentials
        .set_secret(&private_key_ref, &private_key_hex)
        .await?;

    let identity = LocalIdentity {
        device_id,
        display_name: default_display_name(),
        device_kind,
        public_key: keypair.public_key_b64(),
        key_fingerprint: keypair.key_fingerprint(),
        private_key_ref,
        runtime_epoch: epoch_str,
        created_at: now,
        updated_at: now,
    };
    store.save_identity(&identity).await?;
    Ok((identity, Arc::new(keypair)))
}

fn decode_ed25519_seed_hex(raw: &str) -> Option<[u8; 32]> {
    let bytes = hex::decode(raw.trim()).ok()?;
    bytes.try_into().ok()
}

async fn load_or_create_settings(
    store: &SqliteStateStore,
    credentials: &PrivateFileCredentialStore,
    adapters: &mut AdapterRegistry,
    data_dir: &Path,
    default_receive_dir: Option<&Path>,
    now: u64,
) -> CoreResult<ReceiveSettings> {
    let resolved_default_dir = default_receive_dir
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.display().to_string())
        .unwrap_or_else(|| default_receive_directory_for(Some(data_dir)));

    let mut settings = match store.load_settings().await? {
        Some(mut loaded) => {
            if loaded.receive_directory == LEGACY_DEFAULT_RECEIVE_DIRECTORY
                && !Path::new(LEGACY_DEFAULT_RECEIVE_DIRECTORY).exists()
            {
                loaded.receive_directory = resolved_default_dir;
                loaded.updated_at = now;
            }
            loaded
        }
        None => ReceiveSettings::with_defaults(resolved_default_dir, now),
    };

    // Ensure canonical ordering of all 4 protocol configs and synchronize
    // `pin_configured` from the credential store + `enabled` into `AdapterRegistry`.
    let existing_by_proto: HashMap<ProtocolKind, ProtocolAdapterConfig> = settings
        .protocol_configs
        .into_iter()
        .map(|cfg| (cfg.protocol, cfg))
        .collect();

    let mut synced_configs = Vec::with_capacity(ProtocolKind::ALL.len());
    for protocol in ProtocolKind::ALL {
        let mut cfg = existing_by_proto
            .get(&protocol)
            .cloned()
            .unwrap_or_else(|| ProtocolAdapterConfig::default_for(protocol));

        let caps = ProtocolAdapterCapabilities::for_protocol(protocol);
        if caps.supports_pin_verification {
            cfg.pin_configured = credentials
                .get_secret(&pin_secret_key(protocol))
                .await?
                .is_some();
            if !cfg.pin_configured {
                cfg.require_pin = false;
            }
        } else {
            cfg.require_pin = false;
            cfg.pin_configured = false;
        }

        if protocol == ProtocolKind::Omnidrop {
            cfg.enabled = true;
        } else {
            match adapters.set_enabled(protocol, cfg.enabled) {
                Ok(state) => {
                    cfg.enabled = state.enabled;
                }
                Err(err) if err.code == ErrorCode::AdapterUnsupportedOnHost => {
                    cfg.enabled = false;
                }
                Err(err) => return Err(err),
            }
        }

        synced_configs.push(cfg);
    }

    settings.protocol_configs = synced_configs;
    store.save_settings(&settings).await?;
    Ok(settings)
}

async fn gc_startup_staging(
    store: &SqliteStateStore,
    settings: &ReceiveSettings,
    recovery_report: &RecoveryReport,
) -> CoreResult<()> {
    let mut receive_dirs: HashSet<PathBuf> = HashSet::new();
    let default_dir = PathBuf::from(&settings.receive_directory);
    if default_dir.is_absolute() && default_dir.exists() {
        receive_dirs.insert(default_dir);
    }

    for transfer_id in &recovery_report.interrupted_transfer_ids {
        if let Some(transfer) = store.get_transfer(transfer_id).await? {
            if let Some(applied) = transfer.receive_directory_applied {
                let path = PathBuf::from(applied);
                if path.is_absolute() && path.exists() {
                    receive_dirs.insert(path);
                }
            }
        }
    }

    let active_ids = HashSet::new();
    for dir in receive_dirs {
        if let Ok(staging) = StagingPaths::new(&dir) {
            staging.gc_orphan_staging(&active_ids)?;
        }
    }
    Ok(())
}

pub(crate) fn pin_secret_key(protocol: ProtocolKind) -> String {
    format!("pin/{protocol}")
}

pub(crate) fn cleanup_transfer_staging_dirs(
    transfer_id: &str,
    default_receive_dir: &str,
    applied_receive_dir: Option<&str>,
) {
    let mut dirs = HashSet::new();
    if !default_receive_dir.is_empty() {
        dirs.insert(default_receive_dir);
    }
    if let Some(applied) = applied_receive_dir {
        if !applied.is_empty() {
            dirs.insert(applied);
        }
    }
    for dir in dirs {
        if Path::new(dir).exists() {
            if let Ok(staging) = StagingPaths::new(dir) {
                let _ = staging.cleanup_transfer_staging(transfer_id);
            }
        }
    }
}

pub(crate) fn transfer_state_changed_payload(
    transfer: &omnidrop_core::Transfer,
    previous_state: Option<TransferState>,
) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("transfer_id".to_string(), json!(transfer.transfer_id));
    obj.insert("direction".to_string(), json!(transfer.direction));
    obj.insert("protocol".to_string(), json!(transfer.protocol));
    obj.insert("previous_state".to_string(), json!(previous_state));
    obj.insert("state".to_string(), json!(transfer.state));
    obj.insert("channel".to_string(), json!(transfer.channel));
    if let Some(ref code) = transfer.verification_code {
        obj.insert("verification_code".to_string(), json!(code));
    }
    obj.insert("error_code".to_string(), json!(transfer.error_code));
    serde_json::Value::Object(obj)
}

pub(crate) fn public_identity_json(identity: &LocalIdentity) -> serde_json::Value {
    json!({
        "device_id": identity.device_id,
        "display_name": identity.display_name,
        "device_kind": identity.device_kind,
        "public_key": identity.public_key,
        "key_fingerprint": identity.key_fingerprint,
        "runtime_epoch": identity.runtime_epoch,
        "created_at": identity.created_at,
        "updated_at": identity.updated_at,
    })
}

fn remove_file_if_exists(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(_) => {}
    }
}
