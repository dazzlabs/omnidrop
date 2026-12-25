//! UniFFI runtime bridge for DazzDrop.

#![allow(clippy::large_const_arrays)]

#[cfg(not(target_arch = "wasm32"))]
mod ffi_bridge {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use dazzdrop_core::{
        ClientKind, CoreError, DeviceKind, ErrorCode, RuntimeInstanceInfo, RuntimeOwnerKind,
    };
    use dazzdrop_engine::{connect_hosted_ipc, HostedRuntime, HostedRuntimeOptions};
    use dazzdrop_protocol::{
        ControlErrorBody, ControlMethod, ControlRequest, ControlResponse, EventEnvelope,
    };
    use dazzdrop_storage::DataDirLayout;
    use dazzdrop_transport::LocalIpcTransportClient;
    use serde_json::Value;
    use tokio::sync::{mpsc, Mutex as AsyncMutex};

    /// Structured FFI error returned across the UniFFI boundary.
    #[derive(Debug, thiserror::Error, uniffi::Error)]
    pub enum RuntimeFfiError {
        #[error("[{code}] {message}")]
        Control {
            code: String,
            message: String,
            retryable: bool,
            details_json: Option<String>,
        },
        #[error("[{code}] {message}")]
        Transport { code: String, message: String },
        #[error("invalid argument: {message}")]
        InvalidArgument { message: String },
    }

    /// Startup summary returned by [`DazzDropRuntimeHandle::start_info`].
    #[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
    pub struct RuntimeStartInfo {
        /// `"hosted"` or `"attached"`.
        pub mode: String,
        /// `"desktop"`, `"daemon"`, or `"cli_ephemeral"`.
        pub owner_kind: String,
        pub client_session_id: String,
        pub epoch: u64,
        pub pid: u32,
        pub attached_clients: u32,
        pub ipc_endpoint: String,
        pub lan_listen_port: Option<u16>,
    }

    enum RuntimeBackend {
        Hosted {
            host: HostedRuntime,
            session_id: String,
            events: AsyncMutex<mpsc::UnboundedReceiver<EventEnvelope>>,
        },
        Attached {
            client: LocalIpcTransportClient,
        },
    }

    /// Live handle to an in-process hosted or IPC-attached DazzDrop runtime.
    #[derive(uniffi::Object)]
    pub struct DazzDropRuntimeHandle {
        backend: RuntimeBackend,
        start_info: RuntimeStartInfo,
        next_request_id: AtomicU64,
        is_shut_down: AtomicBool,
        shutdown_lock: AsyncMutex<bool>,
    }

    impl DazzDropRuntimeHandle {
        fn from_hosted(
            host: HostedRuntime,
            session_id: String,
            info: RuntimeInstanceInfo,
            events_rx: mpsc::UnboundedReceiver<EventEnvelope>,
        ) -> Self {
            let lan_listen_port = Some(host.lan_listen_addr().port());
            let start_info = RuntimeStartInfo {
                mode: "hosted".to_string(),
                owner_kind: info.owner_kind.as_str().to_string(),
                client_session_id: session_id.clone(),
                epoch: info.epoch.parse::<u64>().unwrap_or(0),
                pid: info.pid,
                attached_clients: info.attached_clients,
                ipc_endpoint: info.ipc_endpoint,
                lan_listen_port,
            };
            Self {
                backend: RuntimeBackend::Hosted {
                    host,
                    session_id,
                    events: AsyncMutex::new(events_rx),
                },
                start_info,
                next_request_id: AtomicU64::new(1),
                is_shut_down: AtomicBool::new(false),
                shutdown_lock: AsyncMutex::new(false),
            }
        }

        fn from_attached(client: LocalIpcTransportClient) -> Self {
            let info = client.runtime_info().clone();
            let start_info = RuntimeStartInfo {
                mode: "attached".to_string(),
                owner_kind: info.owner_kind.as_str().to_string(),
                client_session_id: client.client_session_id().to_string(),
                epoch: info.epoch.parse::<u64>().unwrap_or(0),
                pid: info.pid,
                attached_clients: info.attached_clients,
                ipc_endpoint: info.ipc_endpoint,
                lan_listen_port: None,
            };
            Self {
                backend: RuntimeBackend::Attached { client },
                start_info,
                next_request_id: AtomicU64::new(1),
                is_shut_down: AtomicBool::new(false),
                shutdown_lock: AsyncMutex::new(false),
            }
        }

        fn next_req_id(&self) -> String {
            let seq = self.next_request_id.fetch_add(1, Ordering::Relaxed);
            format!("ffi-{seq}")
        }
    }

    #[uniffi::export]
    pub fn runtime_version() -> String {
        dazzdrop_engine::version().to_string()
    }

    #[uniffi::export]
    pub fn ping() -> String {
        dazzdrop_engine::ping()
    }

    #[uniffi::export]
    pub fn greet(name: String) -> String {
        dazzdrop_engine::greet(&name)
    }

    /// Starts or attaches a desktop runtime using Attach-First semantics:
    /// 1. Attempts to attach over local IPC if an existing host is running (or if `explicit_ipc` is set).
    /// 2. Otherwise starts an in-process [`HostedRuntime`] with `RuntimeOwnerKind::Desktop` and local IPC enabled.
    #[uniffi::export(async_runtime = "tokio")]
    pub async fn start_desktop(
        data_dir: Option<String>,
        explicit_ipc: Option<String>,
        default_receive_dir: Option<String>,
    ) -> Result<Arc<DazzDropRuntimeHandle>, RuntimeFfiError> {
        let explicit_data_dir = data_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Path::new);
        let layout = DataDirLayout::resolve(explicit_data_dir).map_err(core_error_to_startup)?;

        let explicit_ipc_path = match explicit_ipc.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(RuntimeFfiError::InvalidArgument {
                        message: "explicit_ipc must not be empty when provided".to_string(),
                    });
                }
                Some(Path::new(trimmed))
            }
            None => None,
        };

        // Attach-First: prefer attaching to an existing live runtime host.
        match connect_hosted_ipc(&layout, explicit_ipc_path, ClientKind::Desktop, true).await {
            Ok(client) => return Ok(Arc::new(DazzDropRuntimeHandle::from_attached(client))),
            Err(err) => {
                if explicit_ipc_path.is_some() {
                    return Err(if err.code == ErrorCode::InvalidArgument {
                        RuntimeFfiError::InvalidArgument {
                            message: err.message,
                        }
                    } else {
                        core_error_to_transport(err)
                    });
                }
            }
        }

        let receive_dir = default_receive_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let options = HostedRuntimeOptions {
            bind_ipc: true,
            default_receive_dir: receive_dir,
            device_kind: DeviceKind::Desktop,
        };

        match HostedRuntime::start_with_options(layout.clone(), RuntimeOwnerKind::Desktop, options)
            .await
        {
            Ok(host) => {
                let (session_id, info, events_rx) = host
                    .attach_local_session(ClientKind::Desktop, true)
                    .await
                    .map_err(core_error_to_control)?;
                Ok(Arc::new(DazzDropRuntimeHandle::from_hosted(
                    host, session_id, info, events_rx,
                )))
            }
            Err(err) if err.code == ErrorCode::RuntimeLockBusy => {
                // Brief startup race with another host binding IPC: retry attach once.
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Ok(client) =
                    connect_hosted_ipc(&layout, None, ClientKind::Desktop, true).await
                {
                    return Ok(Arc::new(DazzDropRuntimeHandle::from_attached(client)));
                }
                Err(core_error_to_control(err))
            }
            Err(err) => Err(core_error_to_startup(err)),
        }
    }

    /// Starts an in-process mobile runtime without binding a local Unix IPC socket.
    #[uniffi::export(async_runtime = "tokio")]
    pub async fn start_mobile(
        data_dir: String,
        default_receive_dir: String,
    ) -> Result<Arc<DazzDropRuntimeHandle>, RuntimeFfiError> {
        let trimmed_data_dir = data_dir.trim();
        if trimmed_data_dir.is_empty() {
            return Err(RuntimeFfiError::InvalidArgument {
                message: "data_dir must not be empty".to_string(),
            });
        }
        let trimmed_receive_dir = default_receive_dir.trim();
        if trimmed_receive_dir.is_empty() {
            return Err(RuntimeFfiError::InvalidArgument {
                message: "default_receive_dir must not be empty".to_string(),
            });
        }

        let layout =
            DataDirLayout::new(PathBuf::from(trimmed_data_dir)).map_err(core_error_to_startup)?;
        let options = HostedRuntimeOptions {
            bind_ipc: false,
            default_receive_dir: Some(PathBuf::from(trimmed_receive_dir)),
            device_kind: DeviceKind::Mobile,
        };

        let host = HostedRuntime::start_with_options(layout, RuntimeOwnerKind::Desktop, options)
            .await
            .map_err(core_error_to_startup)?;
        let (session_id, info, events_rx) = host
            .attach_local_session(ClientKind::Mobile, true)
            .await
            .map_err(core_error_to_control)?;

        Ok(Arc::new(DazzDropRuntimeHandle::from_hosted(
            host, session_id, info, events_rx,
        )))
    }

    #[uniffi::export]
    impl DazzDropRuntimeHandle {
        /// Returns startup and identity metadata for this runtime handle.
        pub fn start_info(&self) -> RuntimeStartInfo {
            let mut info = self.start_info.clone();
            if let RuntimeBackend::Hosted { ref host, .. } = self.backend {
                info.attached_clients = host.runtime_info().attached_clients;
            }
            info
        }
    }

    #[uniffi::export(async_runtime = "tokio")]
    impl DazzDropRuntimeHandle {
        /// Invokes any canonical Control API method with JSON-encoded params and
        /// returns the serialized JSON result payload.
        pub async fn call(
            &self,
            method: String,
            params_json: String,
        ) -> Result<String, RuntimeFfiError> {
            let control_method: ControlMethod =
                serde_json::from_value(Value::String(method.clone())).map_err(|_| {
                    RuntimeFfiError::InvalidArgument {
                        message: format!("unknown control method '{method}'"),
                    }
                })?;

            let params: Option<Value> = if params_json.trim().is_empty() {
                None
            } else {
                let parsed: Value = serde_json::from_str(&params_json).map_err(|err| {
                    RuntimeFfiError::InvalidArgument {
                        message: format!("invalid params_json: {err}"),
                    }
                })?;
                if parsed.is_null() {
                    None
                } else {
                    Some(parsed)
                }
            };

            if self.is_shut_down.load(Ordering::SeqCst) {
                return Err(RuntimeFfiError::Transport {
                    code: ErrorCode::RuntimeIpcUnavailable.as_str().to_string(),
                    message: "runtime handle has already been shut down".to_string(),
                });
            }

            let request = ControlRequest::new(self.next_req_id(), control_method, params);
            let response = match &self.backend {
                RuntimeBackend::Hosted {
                    host, session_id, ..
                } => host.dispatch_for_session(session_id, request).await,
                RuntimeBackend::Attached { client } => client
                    .call(request)
                    .await
                    .map_err(core_error_to_transport)?,
            };

            convert_control_response(response)
        }

        /// Awaits the next JSON-serialized [`EventEnvelope`] for this session,
        /// returning `Ok(None)` when the event stream closes on shutdown or disconnect.
        pub async fn next_event(&self) -> Result<Option<String>, RuntimeFfiError> {
            let maybe_event = match &self.backend {
                RuntimeBackend::Hosted { events, .. } => {
                    let mut rx = events.lock().await;
                    rx.recv().await
                }
                RuntimeBackend::Attached { client } => client.recv_event().await,
            };

            match maybe_event {
                Some(envelope) => serde_json::to_string(&envelope).map(Some).map_err(|err| {
                    RuntimeFfiError::Control {
                        code: ErrorCode::InternalError.as_str().to_string(),
                        message: format!("failed to serialize event envelope: {err}"),
                        retryable: false,
                        details_json: None,
                    }
                }),
                None => Ok(None),
            }
        }

        /// Idempotently shuts down (if hosted) or detaches (if attached) this runtime handle.
        pub async fn shutdown(&self) -> Result<(), RuntimeFfiError> {
            let mut done = self.shutdown_lock.lock().await;
            if *done {
                return Ok(());
            }

            self.is_shut_down.store(true, Ordering::SeqCst);

            let result = match &self.backend {
                RuntimeBackend::Hosted {
                    host, session_id, ..
                } => {
                    let _ = host.detach_local_session(session_id).await;
                    host.shutdown_drain().await.map_err(core_error_to_control)
                }
                RuntimeBackend::Attached { client } => {
                    let detach_req = ControlRequest::new(
                        self.next_req_id(),
                        ControlMethod::RuntimeDetach,
                        Some(serde_json::json!({
                            "client_session_id": client.client_session_id(),
                        })),
                    );
                    let _ =
                        tokio::time::timeout(Duration::from_secs(2), client.call(detach_req)).await;
                    client.close().await;
                    Ok(())
                }
            };

            *done = true;
            result
        }
    }

    fn convert_control_response(response: ControlResponse) -> Result<String, RuntimeFfiError> {
        if response.ok {
            let result = response.result.unwrap_or(Value::Null);
            serde_json::to_string(&result).map_err(|err| RuntimeFfiError::Control {
                code: ErrorCode::InternalError.as_str().to_string(),
                message: format!("failed to serialize control response result: {err}"),
                retryable: false,
                details_json: None,
            })
        } else {
            let err_body = response.error.unwrap_or_else(|| {
                ControlErrorBody::from(CoreError::new(
                    ErrorCode::InternalError,
                    "control request failed without error details",
                ))
            });
            Err(RuntimeFfiError::Control {
                code: err_body.error_code.as_str().to_string(),
                message: err_body.message,
                retryable: err_body.retryable,
                details_json: err_body
                    .details
                    .and_then(|v| serde_json::to_string(&v).ok()),
            })
        }
    }

    fn core_error_to_control(err: CoreError) -> RuntimeFfiError {
        RuntimeFfiError::Control {
            code: err.code.as_str().to_string(),
            message: err.message,
            retryable: err.recoverable,
            details_json: err.details.and_then(|v| serde_json::to_string(&v).ok()),
        }
    }

    fn core_error_to_transport(err: CoreError) -> RuntimeFfiError {
        RuntimeFfiError::Transport {
            code: err.code.as_str().to_string(),
            message: err.message,
        }
    }

    fn core_error_to_startup(err: CoreError) -> RuntimeFfiError {
        if err.code == ErrorCode::InvalidArgument {
            RuntimeFfiError::InvalidArgument {
                message: err.message,
            }
        } else if err.code == ErrorCode::RuntimeIpcUnavailable {
            core_error_to_transport(err)
        } else {
            core_error_to_control(err)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use ffi_bridge::*;

#[cfg(not(target_arch = "wasm32"))]
uniffi::include_scaffolding!("api");

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::Once;
    use std::time::Duration;

    use dazzdrop_core::{ClientKind, RuntimeOwnerKind};
    use dazzdrop_engine::{connect_hosted_ipc, HostedRuntime};
    use dazzdrop_protocol::{ControlMethod, ControlRequest};
    use dazzdrop_storage::DataDirLayout;
    use serde_json::Value;
    use tempfile::tempdir;

    use super::*;

    fn init_test_env() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            std::env::set_var("DAZZDROP_DISABLE_MDNS", "1");
            std::env::set_var("DAZZDROP_LAN_BIND", "127.0.0.1:0");
        });
    }

    #[test]
    fn exports_delegate_to_engine_and_core() {
        assert_eq!(runtime_version(), dazzdrop_engine::version());
        assert_eq!(runtime_version(), dazzdrop_core::version());
        assert_eq!(ping(), "pong");
        assert_eq!(
            greet("DazzDrop".to_string()),
            format!(
                "Hello, DazzDrop! DazzDrop {} is ready.",
                dazzdrop_engine::version()
            )
        );
    }

    #[tokio::test]
    async fn start_desktop_hosted_accepts_external_ipc_and_streams_snapshot() {
        init_test_env();
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("desktop-data");
        let recv_dir = tmp.path().join("desktop-downloads");
        std::fs::create_dir_all(&recv_dir).unwrap();

        let handle = start_desktop(
            Some(data_dir.display().to_string()),
            None,
            Some(recv_dir.display().to_string()),
        )
        .await
        .expect("start_desktop should host cleanly");

        let info = handle.start_info();
        assert_eq!(info.mode, "hosted");
        assert_eq!(info.owner_kind, "desktop");
        assert_eq!(info.attached_clients, 1);
        assert!(info.epoch >= 1);
        assert!(info.lan_listen_port.is_some());
        assert!(!info.ipc_endpoint.is_empty());

        // External CLI attaches live over local IPC and sees owner_kind=desktop & attached_clients=2.
        let layout = DataDirLayout::new(&data_dir).unwrap();
        let cli_client = connect_hosted_ipc(&layout, None, ClientKind::Cli, false)
            .await
            .expect("external CLI should attach to hosted desktop runtime");
        assert_eq!(
            cli_client.runtime_info().owner_kind,
            RuntimeOwnerKind::Desktop
        );
        assert_eq!(cli_client.runtime_info().attached_clients, 2);
        assert_eq!(handle.start_info().attached_clients, 2);

        // Verify identity.get and settings.get via FFI call().
        let identity_raw = handle
            .call("identity.get".to_string(), String::new())
            .await
            .expect("identity.get should succeed");
        let identity: Value = serde_json::from_str(&identity_raw).unwrap();
        assert_eq!(identity["device_kind"], "desktop");

        let settings_raw = handle
            .call("settings.get".to_string(), String::new())
            .await
            .expect("settings.get should succeed");
        let settings: Value = serde_json::from_str(&settings_raw).unwrap();
        assert_eq!(
            settings["receive_directory"],
            recv_dir.display().to_string()
        );

        // Verify events.subscribe + next_event() delivers runtime.snapshot.
        let sub_raw = handle
            .call("events.subscribe".to_string(), String::new())
            .await
            .expect("events.subscribe should succeed");
        let sub: Value = serde_json::from_str(&sub_raw).unwrap();
        assert!(sub["subscription_id"].is_string());

        let ev_raw = tokio::time::timeout(Duration::from_secs(2), handle.next_event())
            .await
            .expect("next_event should not time out")
            .expect("next_event should succeed")
            .expect("runtime.snapshot event should arrive");
        let ev: Value = serde_json::from_str(&ev_raw).unwrap();
        assert_eq!(ev["event"], "runtime.snapshot");

        // Verify error mapping: unknown method -> InvalidArgument, invalid control op -> Control.
        let unknown_err = handle
            .call("nonexistent.method".to_string(), String::new())
            .await
            .unwrap_err();
        assert!(matches!(
            unknown_err,
            RuntimeFfiError::InvalidArgument { .. }
        ));

        let disable_dazzdrop_err = handle
            .call(
                "adapter.set_enabled".to_string(),
                r#"{"protocol":"dazzdrop","enabled":false}"#.to_string(),
            )
            .await
            .unwrap_err();
        match disable_dazzdrop_err {
            RuntimeFfiError::Control { code, .. } => assert_eq!(code, "INVALID_ARGUMENT"),
            other => panic!("expected Control error, got {other:?}"),
        }

        cli_client.close().await;
        handle.shutdown().await.expect("shutdown should succeed");
        // Idempotent second shutdown succeeds cleanly.
        handle
            .shutdown()
            .await
            .expect("second shutdown should be idempotent");

        // Stream terminates with Ok(None) after shutdown.
        let after_shutdown = tokio::time::timeout(Duration::from_secs(2), handle.next_event())
            .await
            .expect("next_event after shutdown should return immediately")
            .expect("next_event after shutdown should return Ok");
        assert!(after_shutdown.is_none());
    }

    #[tokio::test]
    async fn start_desktop_attaches_to_running_daemon_and_detaches_cleanly() {
        init_test_env();
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("daemon-data");
        let layout = DataDirLayout::new(&data_dir).unwrap();

        let daemon = HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon)
            .await
            .expect("daemon should start");

        // Unreachable explicit_ipc fails with Transport(RUNTIME_IPC_UNAVAILABLE) instead of hosting.
        let missing_sock = tmp.path().join("missing.sock");
        let explicit_err = start_desktop(
            Some(data_dir.display().to_string()),
            Some(missing_sock.display().to_string()),
            None,
        )
        .await
        .err()
        .expect("unreachable explicit_ipc must fail");
        match explicit_err {
            RuntimeFfiError::Transport { code, .. } => {
                assert_eq!(code, "RUNTIME_IPC_UNAVAILABLE");
            }
            other => panic!("expected Transport(RUNTIME_IPC_UNAVAILABLE), got {other:?}"),
        }

        // Attach-First attaches to the running daemon.
        let handle = start_desktop(Some(data_dir.display().to_string()), None, None)
            .await
            .expect("start_desktop should attach to daemon");

        let info = handle.start_info();
        assert_eq!(info.mode, "attached");
        assert_eq!(info.owner_kind, "daemon");
        assert_eq!(info.attached_clients, 1);
        assert!(info.lan_listen_port.is_none());

        let sub_raw = handle
            .call("events.subscribe".to_string(), String::new())
            .await
            .expect("events.subscribe over IPC should succeed");
        assert!(serde_json::from_str::<Value>(&sub_raw).is_ok());

        let ev_raw = tokio::time::timeout(Duration::from_secs(2), handle.next_event())
            .await
            .expect("next_event should not time out")
            .expect("next_event should succeed")
            .expect("runtime.snapshot should arrive over IPC");
        let ev: Value = serde_json::from_str(&ev_raw).unwrap();
        assert_eq!(ev["event"], "runtime.snapshot");

        // Shutting down the attached desktop handle MUST only detach and leave daemon alive.
        handle
            .shutdown()
            .await
            .expect("attached shutdown should detach");
        handle
            .shutdown()
            .await
            .expect("second attached shutdown should be idempotent");

        // Give daemon a brief moment to process disconnect and verify it is still alive.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let daemon_info = daemon.runtime_info();
        assert_eq!(daemon_info.owner_kind, RuntimeOwnerKind::Daemon);
        assert_eq!(daemon_info.attached_clients, 0);

        let info_resp = daemon
            .dispatch_local(ControlRequest::new(
                "check-1",
                ControlMethod::RuntimeInfo,
                None,
            ))
            .await;
        assert!(info_resp.ok);

        daemon
            .shutdown_drain()
            .await
            .expect("daemon shutdown_drain should succeed");
    }

    #[tokio::test]
    async fn start_mobile_skips_ipc_and_runs_in_process() {
        init_test_env();
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("mobile-data");
        let recv_dir = tmp.path().join("mobile-docs");
        std::fs::create_dir_all(&recv_dir).unwrap();
        let layout = DataDirLayout::new(&data_dir).unwrap();

        let handle = start_mobile(
            data_dir.display().to_string(),
            recv_dir.display().to_string(),
        )
        .await
        .expect("start_mobile should start in-process");

        let info = handle.start_info();
        assert_eq!(info.mode, "hosted");
        assert_eq!(info.attached_clients, 1);
        assert!(info.ipc_endpoint.is_empty());
        assert!(info.lan_listen_port.is_some());

        // No IPC socket, token, or descriptor files may be created when bind_ipc == false.
        assert!(!layout.ipc_socket_path().exists());
        assert!(!layout.ipc_token_path().exists());
        assert!(!layout.ipc_descriptor_path().exists());

        let identity_raw = handle
            .call("identity.get".to_string(), String::new())
            .await
            .expect("identity.get should succeed");
        let identity: Value = serde_json::from_str(&identity_raw).unwrap();
        assert_eq!(identity["device_kind"], "mobile");

        let settings_raw = handle
            .call("settings.get".to_string(), String::new())
            .await
            .expect("settings.get should succeed");
        let settings: Value = serde_json::from_str(&settings_raw).unwrap();
        assert_eq!(
            settings["receive_directory"],
            recv_dir.display().to_string()
        );

        let adapters_raw = handle
            .call("adapter.list".to_string(), String::new())
            .await
            .expect("adapter.list should succeed");
        let adapters: Value = serde_json::from_str(&adapters_raw).unwrap();
        assert_eq!(adapters.as_array().map(Vec::len), Some(4));

        handle
            .call("events.subscribe".to_string(), String::new())
            .await
            .expect("events.subscribe should succeed");
        let ev_raw = tokio::time::timeout(Duration::from_secs(2), handle.next_event())
            .await
            .expect("next_event should not time out")
            .expect("next_event should succeed")
            .expect("runtime.snapshot should arrive");
        let ev: Value = serde_json::from_str(&ev_raw).unwrap();
        assert_eq!(ev["event"], "runtime.snapshot");

        handle
            .shutdown()
            .await
            .expect("mobile shutdown should succeed");
        let after = tokio::time::timeout(Duration::from_secs(2), handle.next_event())
            .await
            .expect("next_event after shutdown should not time out")
            .expect("next_event after shutdown should return Ok");
        assert!(after.is_none());
    }
}
