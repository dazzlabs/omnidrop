//! Single-instance local runtime engine for OmniDrop (`docs/architecture.md` §6.1).
//!
//! Orchestrates `LocalIdentity`, `ReceiveSettings`, `AdapterRegistry`,
//! `RuntimeInstanceInfo`, strictly monotonic `(epoch, seq)` event cursors,
//! attached local-IPC client sessions (`ClientSession`), and the persistent
//! lock-owning IPC host (`HostedRuntime`).

pub(crate) mod airdrop_flow;
pub mod dispatch;
pub mod events;
pub mod hosted;
pub(crate) mod lan_flow;
pub(crate) mod localsend_flow;
pub(crate) mod quick_share_flow;
pub(crate) mod web_flow;

pub use events::{EventBus, SubscriptionRegistration};
pub use hosted::{connect_hosted_ipc, HostedRuntime, HostedRuntimeOptions};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use omnidrop_adapters::AdapterRegistry;
use omnidrop_core::{
    ClientKind, CoreError, CoreResult, DeviceKind, ErrorCode, LocalIdentity, ProtocolAdapterState,
    ProtocolKind, ReceiveSettings, RuntimeInstanceInfo, RuntimeOwnerKind, TimestampMs,
};
use omnidrop_protocol::EventCursor;
use omnidrop_storage::CREDENTIAL_NAMESPACE;
use omnidrop_transport::validate_local_ipc_endpoint;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Returns the OmniDrop engine semantic version string.
pub fn version() -> &'static str {
    omnidrop_core::version()
}

/// Returns a static health-check response.
pub fn ping() -> String {
    omnidrop_core::ping()
}

/// Builds a greeting message including the current OmniDrop version.
pub fn greet(name: &str) -> String {
    omnidrop_core::greet(name)
}

/// Active client surface session attached to the local runtime over local IPC
/// (`specs/protocol.md` §2.8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientSession {
    pub client_session_id: String,
    pub client_kind: ClientKind,
    pub claims_incoming_ui: bool,
}

/// Result returned by [`RuntimeEngine::attach`] matching `runtime.attach` in
/// `specs/protocol.md` §2.8.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachResult {
    pub client_session_id: String,
    pub runtime: RuntimeInstanceInfo,
}

/// Single-instance local OmniDrop runtime engine.
#[derive(Debug)]
pub struct RuntimeEngine {
    identity: LocalIdentity,
    settings: ReceiveSettings,
    adapters: AdapterRegistry,
    runtime_info: RuntimeInstanceInfo,
    epoch: u64,
    seq: AtomicU64,
    sessions: HashMap<String, ClientSession>,
    shutting_down: bool,
}

impl RuntimeEngine {
    /// Creates a new [`RuntimeEngine`] initialized for `owner_kind`, `epoch`,
    /// `ipc_endpoint`, and `receive_directory`.
    pub fn new(
        owner_kind: RuntimeOwnerKind,
        epoch: u64,
        ipc_endpoint: impl Into<String>,
        receive_directory: impl Into<String>,
    ) -> CoreResult<Self> {
        let ipc_endpoint = ipc_endpoint.into();
        validate_local_ipc_endpoint(&ipc_endpoint)?;

        let now = current_timestamp_ms();
        let epoch_str = epoch.to_string();
        let device_id = Uuid::new_v4().to_string();

        let identity = LocalIdentity {
            device_id: device_id.clone(),
            display_name: default_display_name(),
            device_kind: default_device_kind(),
            public_key: format!("ed25519:pending-{device_id}"),
            key_fingerprint: format!("{:08X}", epoch),
            private_key_ref: format!("{CREDENTIAL_NAMESPACE}/identity/{device_id}"),
            runtime_epoch: epoch_str.clone(),
            created_at: now,
            updated_at: now,
        };

        let settings = ReceiveSettings::with_defaults(receive_directory, now);
        let adapters = AdapterRegistry::new();
        let runtime_info = RuntimeInstanceInfo {
            epoch: epoch_str,
            owner_kind,
            pid: std::process::id(),
            started_at: now,
            attached_clients: 0,
            ipc_endpoint,
        };

        Ok(Self {
            identity,
            settings,
            adapters,
            runtime_info,
            epoch,
            seq: AtomicU64::new(0),
            sessions: HashMap::new(),
            shutting_down: false,
        })
    }

    /// Creates a [`RuntimeEngine`] with sensible platform-default local IPC
    /// endpoint and receive directory for the given `owner_kind`.
    pub fn with_defaults(owner_kind: RuntimeOwnerKind) -> Self {
        let ipc_endpoint = default_ipc_endpoint();
        let receive_dir = default_receive_directory();
        Self::new(owner_kind, 1, ipc_endpoint, receive_dir)
            .expect("default local IPC endpoint is always valid")
    }

    /// Creates an ephemeral in-memory [`RuntimeEngine`] (`RuntimeOwnerKind::CliEphemeral`).
    pub fn new_ephemeral() -> Self {
        Self::with_defaults(RuntimeOwnerKind::CliEphemeral)
    }

    /// Creates a [`RuntimeEngine`] with an explicit [`AdapterRegistry`].
    pub fn with_adapter_registry(mut self, adapters: AdapterRegistry) -> Self {
        self.adapters = adapters;
        self
    }

    /// Returns the OmniDrop semantic version string.
    pub fn version(&self) -> &'static str {
        version()
    }

    /// Returns a static health-check response (`"pong"`).
    pub fn ping(&self) -> String {
        ping()
    }

    /// Builds a greeting message including the current OmniDrop version.
    pub fn greet(&self, name: &str) -> String {
        greet(name)
    }

    /// Returns the local device identity summary.
    pub fn identity(&self) -> &LocalIdentity {
        &self.identity
    }

    /// Returns the current receive and protocol adapter settings.
    pub fn settings(&self) -> &ReceiveSettings {
        &self.settings
    }

    /// Returns the active numeric runtime epoch.
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Returns whether the runtime engine is currently draining for shutdown.
    pub const fn is_shutting_down(&self) -> bool {
        self.shutting_down
    }

    /// Transitions the runtime engine into shutdown drain mode, rejecting
    /// subsequent mutating calls and `attach` requests with
    /// [`ErrorCode::RuntimeOwnerShuttingDown`].
    pub fn begin_shutdown(&mut self) {
        self.shutting_down = true;
    }

    /// Returns a fresh snapshot of [`RuntimeInstanceInfo`] including the live
    /// count of attached clients (`runtime.info`).
    pub fn runtime_info(&self) -> RuntimeInstanceInfo {
        let mut info = self.runtime_info.clone();
        info.attached_clients = self.sessions.len() as u32;
        info
    }

    /// Registers an attached client session (`runtime.attach`), incrementing
    /// `attached_clients` and recording its `claims_incoming_ui` participation.
    pub fn attach(
        &mut self,
        client_kind: ClientKind,
        claims_incoming_ui: bool,
    ) -> CoreResult<AttachResult> {
        if self.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down and cannot accept new attached clients",
            ));
        }

        let client_session_id = Uuid::new_v4().to_string();
        let session = ClientSession {
            client_session_id: client_session_id.clone(),
            client_kind,
            claims_incoming_ui,
        };
        self.sessions.insert(client_session_id.clone(), session);
        self.runtime_info.attached_clients = self.sessions.len() as u32;

        Ok(AttachResult {
            client_session_id,
            runtime: self.runtime_info(),
        })
    }

    /// Detaches an attached client session (`runtime.detach`).
    ///
    /// Idempotent per `specs/protocol.md` §2.8: returns `Ok(true)` if an active
    /// session was removed or `Ok(false)` if the session was already detached.
    pub fn detach(&mut self, client_session_id: &str) -> CoreResult<bool> {
        let removed = self.sessions.remove(client_session_id).is_some();
        self.runtime_info.attached_clients = self.sessions.len() as u32;
        Ok(removed)
    }

    /// Looks up an active attached [`ClientSession`] by `client_session_id`.
    pub fn get_session(&self, client_session_id: &str) -> Option<&ClientSession> {
        self.sessions.get(client_session_id)
    }

    /// Returns all currently attached client sessions sorted by `client_session_id`.
    pub fn attached_sessions(&self) -> Vec<ClientSession> {
        let mut sessions: Vec<ClientSession> = self.sessions.values().cloned().collect();
        sessions.sort_by(|a, b| a.client_session_id.cmp(&b.client_session_id));
        sessions
    }

    /// Returns attached sessions claiming incoming transfer approval UI
    /// (`claims_incoming_ui == true`).
    pub fn incoming_ui_claimants(&self) -> Vec<ClientSession> {
        self.attached_sessions()
            .into_iter()
            .filter(|s| s.claims_incoming_ui)
            .collect()
    }

    /// Returns snapshots of all four registered protocol adapters (`adapter.list`).
    pub fn adapter_list(&self) -> Vec<ProtocolAdapterState> {
        self.adapters.list_states()
    }

    /// Enables or disables a protocol adapter (`adapter.set_enabled`), rejecting
    /// disabling `ProtocolKind::Omnidrop` with [`ErrorCode::InvalidArgument`]
    /// and synchronizing `ReceiveSettings.protocol_configs`.
    pub fn adapter_set_enabled(
        &mut self,
        protocol: ProtocolKind,
        enabled: bool,
    ) -> CoreResult<ProtocolAdapterState> {
        if self.shutting_down {
            return Err(CoreError::new(
                ErrorCode::RuntimeOwnerShuttingDown,
                "runtime owner is shutting down and rejects adapter state mutations",
            ));
        }

        let updated = self.adapters.set_enabled(protocol, enabled)?;
        if let Some(cfg) = self
            .settings
            .protocol_configs
            .iter_mut()
            .find(|cfg| cfg.protocol == protocol)
        {
            cfg.enabled = updated.enabled;
        }
        self.settings.updated_at = current_timestamp_ms();
        Ok(updated)
    }

    /// Atomically allocates and returns the next strictly monotonic
    /// `(epoch, seq)` [`EventCursor`], starting at `seq = 1` for the active epoch.
    pub fn next_event_cursor(&self) -> EventCursor {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        EventCursor::new(self.epoch, seq)
    }
}

impl Default for RuntimeEngine {
    fn default() -> Self {
        Self::with_defaults(RuntimeOwnerKind::Desktop)
    }
}

pub(crate) fn current_timestamp_ms() -> TimestampMs {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as TimestampMs)
        .unwrap_or(0)
}

pub(crate) fn default_display_name() -> String {
    "OmniDrop Device".to_string()
}

pub(crate) const fn default_device_kind() -> DeviceKind {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        DeviceKind::Mobile
    } else {
        DeviceKind::Desktop
    }
}

fn default_ipc_endpoint() -> String {
    if cfg!(windows) {
        r"\\.\pipe\omnidrop-local".to_string()
    } else {
        "/tmp/omnidrop-ipc.sock".to_string()
    }
}

/// Legacy default receive directory used before user-Downloads resolution.
pub(crate) const LEGACY_DEFAULT_RECEIVE_DIRECTORY: &str = "/tmp/omnidrop-downloads";

pub(crate) fn default_receive_directory() -> String {
    default_receive_directory_for(None)
}

pub(crate) fn default_receive_directory_for(data_dir: Option<&Path>) -> String {
    let home_env = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    if let Ok(home) = std::env::var(home_env) {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            let home_path = PathBuf::from(trimmed);
            if home_path.is_absolute() {
                return home_path
                    .join("Downloads")
                    .join("OmniDrop")
                    .display()
                    .to_string();
            }
        }
    }

    if let Some(dir) = data_dir {
        if dir.is_absolute() {
            return dir.join("downloads").display().to_string();
        }
    }

    std::env::temp_dir()
        .join("omnidrop-downloads")
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use omnidrop_adapters::{AirDropAdapter, LocalSendAdapter, OmnidropAdapter, QuickShareAdapter};
    use omnidrop_core::{AdapterDirectionSupport, AdapterStatus};

    use super::*;

    #[test]
    fn health_and_greeting_helpers_match_core() {
        let engine = RuntimeEngine::default();
        assert_eq!(engine.version(), omnidrop_core::version());
        assert_eq!(engine.ping(), "pong");
        assert_eq!(
            engine.greet("OmniDrop"),
            format!("Hello, OmniDrop! OmniDrop {} is ready.", version())
        );
    }

    #[test]
    fn attach_detach_and_claims_incoming_ui_tracking() {
        let mut engine = RuntimeEngine::with_defaults(RuntimeOwnerKind::Daemon);
        assert_eq!(engine.runtime_info().attached_clients, 0);
        assert_eq!(engine.runtime_info().owner_kind, RuntimeOwnerKind::Daemon);

        let desktop = engine.attach(ClientKind::Desktop, true).unwrap();
        assert_eq!(desktop.runtime.attached_clients, 1);

        let cli_send = engine.attach(ClientKind::Cli, false).unwrap();
        assert_eq!(cli_send.runtime.attached_clients, 2);

        let cli_recv = engine.attach(ClientKind::Cli, true).unwrap();
        assert_eq!(cli_recv.runtime.attached_clients, 3);

        let claimants = engine.incoming_ui_claimants();
        assert_eq!(claimants.len(), 2);
        assert!(claimants
            .iter()
            .any(|s| s.client_session_id == desktop.client_session_id));
        assert!(claimants
            .iter()
            .any(|s| s.client_session_id == cli_recv.client_session_id));
        assert!(!claimants
            .iter()
            .any(|s| s.client_session_id == cli_send.client_session_id));

        // Detach is idempotent and decrements attached_clients accurately.
        assert!(engine.detach(&cli_send.client_session_id).unwrap());
        assert!(!engine.detach(&cli_send.client_session_id).unwrap());
        assert_eq!(engine.runtime_info().attached_clients, 2);

        // Shutdown drain rejects new attach requests with RUNTIME_OWNER_SHUTTING_DOWN.
        engine.begin_shutdown();
        let err = engine.attach(ClientKind::Cli, false).unwrap_err();
        assert_eq!(err.code, ErrorCode::RuntimeOwnerShuttingDown);
    }

    #[test]
    fn adapter_list_and_non_disableable_omnidrop_guard() {
        let registry = AdapterRegistry::with_adapters(
            OmnidropAdapter::new(),
            QuickShareAdapter::new(true),
            AirDropAdapter::with_host_capabilities(
                false,
                false,
                false,
                AdapterDirectionSupport::None,
            ),
            LocalSendAdapter::new(true),
        );
        let mut engine =
            RuntimeEngine::with_defaults(RuntimeOwnerKind::Desktop).with_adapter_registry(registry);

        let list = engine.adapter_list();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0].protocol, ProtocolKind::Omnidrop);

        // Disabling core omnidrop protocol is always rejected with INVALID_ARGUMENT.
        let err = engine
            .adapter_set_enabled(ProtocolKind::Omnidrop, false)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgument);

        // Disabling LocalSend succeeds and syncs ReceiveSettings.protocol_configs.
        let ls = engine
            .adapter_set_enabled(ProtocolKind::Localsend, false)
            .unwrap();
        assert!(!ls.enabled);
        assert_eq!(ls.status, AdapterStatus::Disabled);
        let ls_cfg = engine
            .settings()
            .protocol_configs
            .iter()
            .find(|c| c.protocol == ProtocolKind::Localsend)
            .unwrap();
        assert!(!ls_cfg.enabled);
    }

    #[test]
    fn event_cursor_is_strictly_monotonic_within_epoch() {
        let endpoint = if cfg!(windows) {
            r"\\.\pipe\omnidrop-test"
        } else {
            "/tmp/omnidrop-test.sock"
        };
        let dir = if cfg!(windows) {
            r"C:\Temp\omnidrop"
        } else {
            "/tmp/omnidrop"
        };
        let engine = RuntimeEngine::new(RuntimeOwnerKind::Daemon, 7, endpoint, dir).unwrap();
        assert_eq!(engine.epoch(), 7);
        assert_eq!(engine.runtime_info().epoch, "7");
        assert_eq!(engine.identity().runtime_epoch, "7");

        let c1 = engine.next_event_cursor();
        let c2 = engine.next_event_cursor();
        let c3 = engine.next_event_cursor();
        assert_eq!(c1, EventCursor::new(7, 1));
        assert_eq!(c2, EventCursor::new(7, 2));
        assert_eq!(c3, EventCursor::new(7, 3));
        assert!(c1 < c2 && c2 < c3);
    }
}
