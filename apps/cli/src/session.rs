//! Local runtime attachment, 3-branch startup routing, path canonicalization,
//! and unified Control API transport for `omnidrop` (`specs/clients/cli.md` §2).

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use omnidrop_core::{
    ClientKind, CoreError, CoreResult, ErrorCode, RuntimeInstanceInfo, RuntimeOwnerKind,
};
use omnidrop_engine::{connect_hosted_ipc, HostedRuntime};
use omnidrop_protocol::{ControlMethod, ControlRequest, ControlResponse, EventEnvelope};
use omnidrop_storage::DataDirLayout;
use omnidrop_transport::{validate_local_ipc_endpoint, LocalIpcTransportClient};
use serde_json::{json, Value};

/// Environment variable overriding the local IPC socket/pipe endpoint.
pub const OMNIDROP_IPC_ENV: &str = "OMNIDROP_IPC";

const ATTACH_RETRY_ATTEMPTS: usize = 6;
const ATTACH_RETRY_DELAY: Duration = Duration::from_millis(50);

static NEXT_REQ_ID: AtomicU64 = AtomicU64::new(1);

fn next_request_id() -> String {
    let n = NEXT_REQ_ID.fetch_add(1, Ordering::Relaxed);
    format!("cli-{n}")
}

/// Resolves the effective explicit local IPC endpoint (`--ipc` > `OMNIDROP_IPC`)
/// and validates that it is strictly local-only (never TCP/UDP/HTTP/WS).
pub fn resolve_explicit_ipc(cli_ipc: Option<&str>) -> CoreResult<Option<PathBuf>> {
    let raw = match cli_ipc {
        Some(flag) => Some(flag.to_string()),
        None => std::env::var(OMNIDROP_IPC_ENV)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty()),
    };

    match raw {
        Some(endpoint) => {
            validate_local_ipc_endpoint(&endpoint)?;
            Ok(Some(PathBuf::from(endpoint.trim())))
        }
        None => Ok(None),
    }
}

/// Resolves the active [`DataDirLayout`] using an optional explicit override
/// (used by isolated in-process tests) or `OMNIDROP_DATA_DIR` / OS default.
pub fn resolve_data_dir(explicit: Option<&Path>) -> CoreResult<DataDirLayout> {
    DataDirLayout::resolve(explicit)
}

/// Active CLI connection to the single-instance local runtime engine:
/// either attached to a live host over local IPC (`Attach Mode`) or hosting an
/// exclusive ephemeral runtime in-process (`Standalone Mode`).
pub enum CliRuntime {
    Attached {
        client: LocalIpcTransportClient,
        runtime_info: RuntimeInstanceInfo,
    },
    Standalone {
        host: Box<HostedRuntime>,
        event_client: Option<LocalIpcTransportClient>,
    },
}

impl CliRuntime {
    /// Branch C (Attach-First) connection flow (`specs/clients/cli.md` §2.2):
    ///
    /// 1. Attempts `connect_hosted_ipc` (`Attach Mode`).
    /// 2. If `explicit_ipc` was specified and unreachable, fails immediately
    ///    with `RUNTIME_IPC_UNAVAILABLE` (never silently falls back).
    /// 3. If no live host is reachable and no explicit `--ipc` was forced,
    ///    falls back to `HostedRuntime::start(layout, CliEphemeral)`
    ///    (`Standalone Mode`), retrying briefly if a previous host is in the
    ///    middle of starting up or draining shutdown.
    pub async fn connect_attach_first(
        layout: &DataDirLayout,
        explicit_ipc: Option<&Path>,
        claims_incoming_ui: bool,
    ) -> CoreResult<Self> {
        for attempt in 0..ATTACH_RETRY_ATTEMPTS {
            match connect_hosted_ipc(layout, explicit_ipc, ClientKind::Cli, claims_incoming_ui)
                .await
            {
                Ok(client) => {
                    let runtime_info = client.runtime_info().clone();
                    return Ok(Self::Attached {
                        client,
                        runtime_info,
                    });
                }
                Err(err) if err.code == ErrorCode::RuntimeOwnerShuttingDown => {
                    if attempt + 1 < ATTACH_RETRY_ATTEMPTS {
                        tokio::time::sleep(ATTACH_RETRY_DELAY).await;
                        continue;
                    }
                    return Err(err);
                }
                Err(err) if err.code == ErrorCode::RuntimeIpcUnavailable => {
                    if explicit_ipc.is_some() {
                        return Err(err);
                    }
                    match HostedRuntime::start(layout.clone(), RuntimeOwnerKind::CliEphemeral).await
                    {
                        Ok(host) => {
                            return Ok(Self::Standalone {
                                host: Box::new(host),
                                event_client: None,
                            });
                        }
                        Err(lock_err) if lock_err.code == ErrorCode::RuntimeLockBusy => {
                            if attempt + 1 < ATTACH_RETRY_ATTEMPTS {
                                tokio::time::sleep(ATTACH_RETRY_DELAY).await;
                                continue;
                            }
                            return Err(lock_err);
                        }
                        Err(other) => return Err(other),
                    }
                }
                Err(err) => return Err(err),
            }
        }

        Err(CoreError::new(
            ErrorCode::RuntimeLockBusy,
            "local OmniDrop runtime lock is busy",
        ))
    }

    /// Returns `"attached"` when connected to an existing host over local IPC,
    /// or `"standalone"` when running an in-process `cli_ephemeral` host.
    pub fn mode_str(&self) -> &'static str {
        match self {
            Self::Attached { .. } => "attached",
            Self::Standalone { .. } => "standalone",
        }
    }

    /// Returns the `RuntimeOwnerKind` of the active runtime host.
    pub fn owner_kind(&self) -> RuntimeOwnerKind {
        match self {
            Self::Attached { runtime_info, .. } => runtime_info.owner_kind,
            Self::Standalone { host, .. } => host.runtime_info().owner_kind,
        }
    }

    /// Returns `true` when attached over local IPC to an external host process.
    pub fn is_attached(&self) -> bool {
        matches!(self, Self::Attached { .. })
    }

    /// Subscribes this runtime session to ordered runtime events (`events.subscribe`).
    ///
    /// In Standalone mode, attaches a local IPC client to the in-process
    /// [`HostedRuntime`] so event streaming works identically in both Attached
    /// and Standalone modes.
    pub async fn subscribe_events(&mut self, claims_incoming_ui: bool) -> CoreResult<Value> {
        match self {
            Self::Attached { client, .. } => {
                call_ipc(client, ControlMethod::EventsSubscribe, None).await
            }
            Self::Standalone { host, event_client } => {
                if event_client.is_none() {
                    let client = connect_hosted_ipc(
                        host.layout(),
                        None,
                        ClientKind::Cli,
                        claims_incoming_ui,
                    )
                    .await?;
                    *event_client = Some(client);
                }
                let client = event_client.as_ref().expect("event_client initialized");
                call_ipc(client, ControlMethod::EventsSubscribe, None).await
            }
        }
    }

    /// Receives the next ordered [`EventEnvelope`] after [`Self::subscribe_events`].
    pub async fn recv_event(&self) -> Option<EventEnvelope> {
        match self {
            Self::Attached { client, .. } => client.recv_event().await,
            Self::Standalone {
                event_client: Some(client),
                ..
            } => client.recv_event().await,
            Self::Standalone {
                event_client: None, ..
            } => None,
        }
    }

    /// Dispatches a single Control API request and unwraps the result payload
    /// or structured [`CoreError`].
    pub async fn call(&self, method: ControlMethod, params: Option<Value>) -> CoreResult<Value> {
        let request = ControlRequest::new(next_request_id(), method, params);
        let response = match self {
            Self::Attached { client, .. } => client.call(request).await?,
            Self::Standalone {
                event_client: Some(client),
                ..
            } => client.call(request).await?,
            Self::Standalone {
                host,
                event_client: None,
            } => host.dispatch_local(request).await,
        };
        unwrap_control_response(response)
    }

    /// Cleanly detaches from an attached host (calling `runtime.detach` and
    /// closing the IPC client) or drains and releases `runtime.lock` in
    /// standalone mode.
    pub async fn finish(self) -> CoreResult<()> {
        match self {
            Self::Attached { client, .. } => {
                detach_and_close_ipc(client).await;
                Ok(())
            }
            Self::Standalone { host, event_client } => {
                if let Some(client) = event_client {
                    detach_and_close_ipc(client).await;
                }
                host.shutdown_drain().await
            }
        }
    }
}

/// Branch B probe-only IPC helper: connects to a live local runtime host
/// without ever spawning `cli_ephemeral`.
pub async fn probe_hosted_ipc(
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
) -> CoreResult<LocalIpcTransportClient> {
    connect_hosted_ipc(layout, explicit_ipc, ClientKind::Cli, false).await
}

/// Dispatches a single Control API request directly over an already-connected
/// [`LocalIpcTransportClient`].
pub async fn call_ipc(
    client: &LocalIpcTransportClient,
    method: ControlMethod,
    params: Option<Value>,
) -> CoreResult<Value> {
    let request = ControlRequest::new(next_request_id(), method, params);
    let response = client.call(request).await?;
    unwrap_control_response(response)
}

/// Best-effort `runtime.detach` followed by closing the local IPC client.
pub async fn detach_and_close_ipc(client: LocalIpcTransportClient) {
    let sid = client.client_session_id().to_string();
    let req = ControlRequest::new(
        next_request_id(),
        ControlMethod::RuntimeDetach,
        Some(json!({ "client_session_id": sid })),
    );
    let _ = client.call(req).await;
    client.close().await;
}

/// Unwraps a [`ControlResponse`] into its result JSON value or [`CoreError`].
pub fn unwrap_control_response(response: ControlResponse) -> CoreResult<Value> {
    if response.ok {
        Ok(response.result.unwrap_or(Value::Null))
    } else if let Some(err) = response.error {
        Err(CoreError::from(err))
    } else {
        Err(CoreError::new(
            ErrorCode::InternalError,
            "control response indicated failure without error body",
        ))
    }
}

/// Canonicalizes a CLI path argument against the current working directory so
/// attached clients never transmit relative paths over local IPC
/// (`specs/clients/cli.md` §2.3).
pub fn canonicalize_local_path(raw: &str) -> CoreResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "path must not be empty or contain NUL bytes",
        ));
    }

    let expanded = expand_tilde_prefix(trimmed);
    let path = Path::new(&expanded);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let cwd = std::env::current_dir().map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to resolve current working directory: {err}"),
            )
        })?;
        cwd.join(path)
    };

    let resolved = match std::fs::canonicalize(&joined) {
        Ok(canon) => canon,
        Err(_) => normalize_lexically(&joined),
    };

    resolved
        .to_str()
        .map(str::to_string)
        .ok_or_else(|| CoreError::new(ErrorCode::InvalidArgument, "path must be valid UTF-8"))
}

/// Resolves an outbound source file or directory path against the CLI's current
/// working directory without following a symlink at the target path itself.
///
/// Returns `(canonical_absolute_path, is_directory)`.
pub fn canonicalize_source_path_no_symlink(raw: &str) -> CoreResult<(String, bool)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "path must not be empty or contain NUL bytes",
        ));
    }

    let expanded = expand_tilde_prefix(trimmed);
    let path = Path::new(&expanded);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let cwd = std::env::current_dir().map_err(|err| {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("failed to resolve current working directory: {err}"),
            )
        })?;
        cwd.join(path)
    };
    let lexical = normalize_lexically(&joined);

    let meta = std::fs::symlink_metadata(&lexical).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CoreError::new(
                ErrorCode::StorageItemNotFound,
                format!("source path '{}' not found", lexical.display()),
            )
        } else {
            CoreError::new(
                ErrorCode::StorageIoError,
                format!("source path '{}' is not readable: {err}", lexical.display()),
            )
        }
    })?;

    if meta.file_type().is_symlink() {
        return Err(CoreError::new(
            ErrorCode::PathSymlinkRejected,
            format!(
                "source path '{}' is a symlink and is rejected",
                lexical.display()
            ),
        ));
    }

    let resolved = std::fs::canonicalize(&lexical).unwrap_or(lexical);
    let resolved_str = resolved
        .to_str()
        .map(str::to_string)
        .ok_or_else(|| CoreError::new(ErrorCode::InvalidArgument, "path must be valid UTF-8"))?;

    Ok((resolved_str, meta.is_dir()))
}

fn expand_tilde_prefix(raw: &str) -> String {
    let home_env = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    if raw == "~" {
        if let Ok(home) = std::env::var(home_env) {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| {
        if cfg!(windows) {
            raw.strip_prefix("~\\")
        } else {
            None
        }
    }) {
        if let Ok(home) = std::env::var(home_env) {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join(rest).display().to_string();
            }
        }
    }
    raw.to_string()
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// Waits for `SIGINT` or `SIGTERM` (on Unix) or `Ctrl+C` (on non-Unix).
pub async fn wait_for_termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut stream) = sigterm {
                    let _ = stream.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
