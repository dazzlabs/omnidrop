//! Concrete local-only IPC server and client implementations (`specs/protocol.md` §2.8 & §6.6,
//! `docs/architecture.md` §6.2).
//!
//! - On Unix platforms (`#[cfg(unix)]`), binds a `0600` Unix domain socket (`tokio::net::UnixListener`)
//!   with constant-time per-epoch token verification, multiplexed `Request` / `Response` handling,
//!   and concurrent server-to-client `Event` streaming.
//! - On non-Unix platforms (`#[cfg(not(unix))]`), provides matching public types returning
//!   `ErrorCode::RuntimeIpcUnavailable` until the Windows Named Pipe backend is implemented.

#[cfg(unix)]
mod unix_impl {
    use std::collections::HashMap;
    use std::fmt;
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::Duration;

    use dazzdrop_core::{ClientKind, CoreError, CoreResult, ErrorCode, RuntimeInstanceInfo};
    use dazzdrop_protocol::{ControlErrorBody, ControlRequest, ControlResponse, EventEnvelope};
    use tokio::net::{UnixListener, UnixStream};
    use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex, Notify};
    use tokio::task::{JoinHandle, JoinSet};

    use crate::ipc::{
        constant_time_eq, read_ipc_frame, write_ipc_frame, IpcWireMessage, LocalIpcDescriptor,
        LocalIpcHandler,
    };

    const IPC_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
    const IPC_PROBE_TIMEOUT: Duration = Duration::from_millis(500);

    fn validate_unix_socket_path(socket_path: &Path) -> CoreResult<&str> {
        let path_str = socket_path.to_str().ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                "local IPC socket path must be valid UTF-8",
            )
        })?;
        LocalIpcDescriptor::validate_endpoint(path_str)?;
        if !path_str.trim().starts_with('/') {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "Unix local IPC endpoint must be an absolute filesystem path",
            ));
        }
        Ok(path_str)
    }

    async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }

    /// Unix domain socket local-only IPC server bound by the exclusive
    /// `runtime.lock` owner (`specs/protocol.md` §6.6).
    pub struct LocalIpcTransportServer {
        socket_path: PathBuf,
        shutdown_tx: watch::Sender<bool>,
        accept_handle: AsyncMutex<Option<JoinHandle<()>>>,
        cleaned_up: AtomicBool,
    }

    impl fmt::Debug for LocalIpcTransportServer {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("LocalIpcTransportServer")
                .field("socket_path", &self.socket_path)
                .field("shutting_down", &*self.shutdown_tx.borrow())
                .finish()
        }
    }

    impl LocalIpcTransportServer {
        /// Validates `socket_path` as a local-only Unix socket path, removes any
        /// stale socket file (caller must hold `runtime.lock`), binds the socket
        /// with `0600` permissions, and spawns the accept loop.
        pub fn bind(
            socket_path: &Path,
            auth_token: String,
            handler: Arc<dyn LocalIpcHandler>,
        ) -> CoreResult<Self> {
            validate_unix_socket_path(socket_path)?;

            if auth_token.trim().is_empty() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "local IPC auth_token must not be empty",
                ));
            }

            if let Some(parent) = socket_path.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    std::fs::create_dir_all(parent).map_err(|err| {
                        CoreError::new(
                            ErrorCode::StoragePathNotWritable,
                            format!(
                                "failed to create local IPC socket parent directory {}: {err}",
                                parent.display()
                            ),
                        )
                    })?;
                    let _ =
                        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
            }

            match std::fs::symlink_metadata(socket_path) {
                Ok(meta) => {
                    if meta.is_dir() {
                        return Err(CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!(
                                "local IPC socket path {} points to a directory",
                                socket_path.display()
                            ),
                        ));
                    }
                    std::fs::remove_file(socket_path).map_err(|err| {
                        CoreError::new(
                            ErrorCode::RuntimeIpcUnavailable,
                            format!(
                                "failed to remove stale local IPC socket {}: {err}",
                                socket_path.display()
                            ),
                        )
                    })?;
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        format!(
                            "failed to inspect local IPC socket path {}: {err}",
                            socket_path.display()
                        ),
                    ));
                }
            }

            let listener = UnixListener::bind(socket_path).map_err(|err| {
                CoreError::new(
                    ErrorCode::RuntimeIpcUnavailable,
                    format!(
                        "failed to bind local IPC Unix socket {}: {err}",
                        socket_path.display()
                    ),
                )
            })?;

            if let Err(err) =
                std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))
            {
                drop(listener);
                let _ = std::fs::remove_file(socket_path);
                return Err(CoreError::new(
                    ErrorCode::StoragePathNotWritable,
                    format!(
                        "failed to set 0600 permissions on local IPC socket {}: {err}",
                        socket_path.display()
                    ),
                ));
            }

            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let expected_token = Arc::new(auth_token);
            let accept_handle = tokio::spawn(run_accept_loop(
                listener,
                expected_token,
                handler,
                shutdown_rx,
            ));

            Ok(Self {
                socket_path: socket_path.to_path_buf(),
                shutdown_tx,
                accept_handle: AsyncMutex::new(Some(accept_handle)),
                cleaned_up: AtomicBool::new(false),
            })
        }

        /// Returns the bound Unix domain socket path.
        pub fn socket_path(&self) -> &Path {
            &self.socket_path
        }

        /// Stops accepting new clients, disconnects active client streams (invoking
        /// `on_detach` for each active session), and removes the socket file.
        pub async fn shutdown(&self) -> CoreResult<()> {
            let _ = self.shutdown_tx.send(true);

            let handle = self.accept_handle.lock().await.take();
            if let Some(handle) = handle {
                let _ = handle.await;
            }

            self.cleanup_socket_file();
            Ok(())
        }

        fn cleanup_socket_file(&self) {
            if !self.cleaned_up.swap(true, Ordering::SeqCst) {
                match std::fs::remove_file(&self.socket_path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    Err(_) => {}
                }
            }
        }
    }

    impl Drop for LocalIpcTransportServer {
        fn drop(&mut self) {
            let _ = self.shutdown_tx.send(true);
            if let Ok(mut guard) = self.accept_handle.try_lock() {
                if let Some(handle) = guard.take() {
                    handle.abort();
                }
            }
            self.cleanup_socket_file();
        }
    }

    async fn run_accept_loop(
        listener: UnixListener,
        expected_token: Arc<String>,
        handler: Arc<dyn LocalIpcHandler>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        let mut client_tasks: JoinSet<()> = JoinSet::new();

        loop {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    break;
                }
                Some(_) = client_tasks.join_next(), if !client_tasks.is_empty() => {}
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, _addr)) => {
                            let token = Arc::clone(&expected_token);
                            let handler = Arc::clone(&handler);
                            let conn_shutdown = shutdown_rx.clone();
                            client_tasks.spawn(handle_client_connection(
                                stream,
                                token,
                                handler,
                                conn_shutdown,
                            ));
                        }
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                }
            }
        }

        drop(listener);
        while client_tasks.join_next().await.is_some() {}
    }

    async fn handle_client_connection(
        mut stream: UnixStream,
        expected_token: Arc<String>,
        handler: Arc<dyn LocalIpcHandler>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        // Phase 1: Authenticate Hello handshake.
        let hello = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => return,
            res = tokio::time::timeout(IPC_HANDSHAKE_TIMEOUT, read_ipc_frame(&mut stream)) => {
                match res {
                    Ok(Ok(Some(msg))) => msg,
                    Ok(Ok(None)) | Err(_) => return,
                    Ok(Err(err)) => {
                        let _ = write_ipc_frame(
                            &mut stream,
                            &IpcWireMessage::HelloError {
                                error: ControlErrorBody::from(err),
                            },
                        )
                        .await;
                        return;
                    }
                }
            }
        };

        let (token, client_kind, claims_incoming_ui) = match hello {
            IpcWireMessage::Hello {
                token,
                client_kind,
                claims_incoming_ui,
            } => (token, client_kind, claims_incoming_ui),
            _ => {
                let err = CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    "expected Hello frame as first local IPC message",
                );
                let _ = write_ipc_frame(
                    &mut stream,
                    &IpcWireMessage::HelloError {
                        error: ControlErrorBody::from(err),
                    },
                )
                .await;
                return;
            }
        };

        if expected_token.is_empty()
            || !constant_time_eq(token.as_bytes(), expected_token.as_bytes())
        {
            let err = CoreError::new(
                ErrorCode::RuntimeIpcUnavailable,
                "invalid per-epoch local IPC authentication token",
            );
            let _ = write_ipc_frame(
                &mut stream,
                &IpcWireMessage::HelloError {
                    error: ControlErrorBody::from(err),
                },
            )
            .await;
            return;
        }

        let (client_session_id, runtime) =
            match handler.on_attach(client_kind, claims_incoming_ui).await {
                Ok(attached) => attached,
                Err(err) => {
                    let _ = write_ipc_frame(
                        &mut stream,
                        &IpcWireMessage::HelloError {
                            error: ControlErrorBody::from(err),
                        },
                    )
                    .await;
                    return;
                }
            };

        // From this point onward, `on_detach(&client_session_id)` MUST always run before exit.
        let mut event_rx = handler.subscribe_events(&client_session_id).await;

        let ack = IpcWireMessage::HelloAck {
            client_session_id: client_session_id.clone(),
            runtime,
        };
        if write_ipc_frame(&mut stream, &ack).await.is_err() {
            handler.on_detach(&client_session_id).await;
            return;
        }

        // Phase 2: Multiplexed Request/Response + live server-to-client Event streaming.
        let (mut reader, mut writer) = stream.into_split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<IpcWireMessage>();
        let writer_closed = Arc::new(Notify::new());
        let writer_closed_signal = Arc::clone(&writer_closed);
        let mut writer_shutdown_rx = shutdown_rx.clone();

        let writer_handle = tokio::spawn(async move {
            loop {
                let next_frame = tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut writer_shutdown_rx) => break,
                    maybe_msg = out_rx.recv() => {
                        match maybe_msg {
                            Some(msg) => msg,
                            None => break,
                        }
                    }
                    maybe_event = async {
                        match event_rx.as_mut() {
                            Some(rx) => rx.recv().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        match maybe_event {
                            Some(event) => IpcWireMessage::Event { event },
                            None => {
                                event_rx = None;
                                continue;
                            }
                        }
                    }
                };

                let write_res = tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut writer_shutdown_rx) => break,
                    res = write_ipc_frame(&mut writer, &next_frame) => res,
                };
                if write_res.is_err() {
                    break;
                }
            }
            drop(writer);
            writer_closed_signal.notify_one();
        });

        let mut req_tasks: JoinSet<()> = JoinSet::new();

        loop {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    break;
                }
                _ = writer_closed.notified() => {
                    break;
                }
                frame_res = read_ipc_frame(&mut reader) => {
                    match frame_res {
                        Ok(Some(IpcWireMessage::Request { id, request })) => {
                            let handler = Arc::clone(&handler);
                            let sid = client_session_id.clone();
                            let tx = out_tx.clone();
                            req_tasks.spawn(async move {
                                let response = handler.on_request(&sid, request).await;
                                let _ = tx.send(IpcWireMessage::Response { id, response });
                            });
                            while req_tasks.try_join_next().is_some() {}
                        }
                        Ok(Some(_unexpected)) => {
                            break;
                        }
                        Ok(None) | Err(_) => {
                            break;
                        }
                    }
                }
            }
        }

        req_tasks.abort_all();
        while req_tasks.join_next().await.is_some() {}

        drop(out_tx);
        writer_handle.abort();
        let _ = writer_handle.await;
        drop(reader);

        handler.on_detach(&client_session_id).await;
    }

    struct PendingState {
        closed: bool,
        waiters: HashMap<u64, oneshot::Sender<CoreResult<ControlResponse>>>,
    }

    fn fail_all_pending(pending: &StdMutex<PendingState>, reason: &str) {
        let drained = {
            let mut state = pending.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            std::mem::take(&mut state.waiters)
        };
        for (_, tx) in drained {
            let _ = tx.send(Err(CoreError::new(
                ErrorCode::RuntimeIpcUnavailable,
                reason,
            )));
        }
    }

    struct PendingGuard {
        id: u64,
        pending: Arc<StdMutex<PendingState>>,
        armed: bool,
    }

    impl Drop for PendingGuard {
        fn drop(&mut self) {
            if self.armed {
                let mut state = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                state.waiters.remove(&self.id);
            }
        }
    }

    /// Unix domain socket local-only IPC client used by attached surfaces
    /// (e.g., CLI Attach Mode).
    pub struct LocalIpcTransportClient {
        client_session_id: String,
        runtime_info: RuntimeInstanceInfo,
        next_request_id: AtomicU64,
        out_tx: mpsc::UnboundedSender<IpcWireMessage>,
        pending: Arc<StdMutex<PendingState>>,
        event_rx: AsyncMutex<mpsc::UnboundedReceiver<EventEnvelope>>,
        close_tx: Arc<watch::Sender<bool>>,
        tasks: StdMutex<Option<(JoinHandle<()>, JoinHandle<()>)>>,
    }

    impl fmt::Debug for LocalIpcTransportClient {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("LocalIpcTransportClient")
                .field("client_session_id", &self.client_session_id)
                .field("runtime_info", &self.runtime_info)
                .finish()
        }
    }

    impl LocalIpcTransportClient {
        /// Connects to `socket_path` over a local-only Unix domain socket and
        /// completes the authenticated `Hello` / `HelloAck` handshake.
        pub async fn connect(
            socket_path: &Path,
            auth_token: &str,
            client_kind: ClientKind,
            claims_incoming_ui: bool,
        ) -> CoreResult<Self> {
            validate_unix_socket_path(socket_path)?;

            let mut stream = UnixStream::connect(socket_path).await.map_err(|err| {
                CoreError::new(
                    ErrorCode::RuntimeIpcUnavailable,
                    format!(
                        "failed to connect to local IPC socket {}: {err}",
                        socket_path.display()
                    ),
                )
            })?;

            let hello = IpcWireMessage::Hello {
                token: auth_token.to_string(),
                client_kind,
                claims_incoming_ui,
            };
            write_ipc_frame(&mut stream, &hello).await?;

            let ack_frame =
                tokio::time::timeout(IPC_HANDSHAKE_TIMEOUT, read_ipc_frame(&mut stream))
                    .await
                    .map_err(|_| {
                        CoreError::new(
                            ErrorCode::RuntimeIpcUnavailable,
                            "timed out waiting for local IPC HelloAck",
                        )
                    })??;

            let (client_session_id, runtime_info) = match ack_frame {
                Some(IpcWireMessage::HelloAck {
                    client_session_id,
                    runtime,
                }) => (client_session_id, runtime),
                Some(IpcWireMessage::HelloError { error }) => {
                    return Err(CoreError::from(error));
                }
                Some(_) => {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        "unexpected frame received during local IPC handshake",
                    ));
                }
                None => {
                    return Err(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local IPC server closed connection during handshake",
                    ));
                }
            };

            let (mut reader, mut writer) = stream.into_split();
            let (out_tx, mut out_rx) = mpsc::unbounded_channel::<IpcWireMessage>();
            let (event_tx, event_rx) = mpsc::unbounded_channel::<EventEnvelope>();
            let pending = Arc::new(StdMutex::new(PendingState {
                closed: false,
                waiters: HashMap::new(),
            }));
            let (close_tx, close_rx) = watch::channel(false);
            let close_tx = Arc::new(close_tx);

            let writer_close_tx = Arc::clone(&close_tx);
            let mut writer_close_rx = close_rx.clone();
            let writer_pending = Arc::clone(&pending);
            let writer_handle = tokio::spawn(async move {
                loop {
                    let msg = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut writer_close_rx) => break,
                        maybe_msg = out_rx.recv() => {
                            match maybe_msg {
                                Some(msg) => msg,
                                None => break,
                            }
                        }
                    };
                    let write_res = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut writer_close_rx) => break,
                        res = write_ipc_frame(&mut writer, &msg) => res,
                    };
                    if write_res.is_err() {
                        break;
                    }
                }
                let _ = writer_close_tx.send(true);
                fail_all_pending(&writer_pending, "local IPC connection closed");
                drop(writer);
            });

            let reader_close_tx = Arc::clone(&close_tx);
            let mut reader_close_rx = close_rx;
            let reader_pending = Arc::clone(&pending);
            let reader_handle = tokio::spawn(async move {
                loop {
                    let frame_res = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut reader_close_rx) => break,
                        res = read_ipc_frame(&mut reader) => res,
                    };

                    match frame_res {
                        Ok(Some(IpcWireMessage::Response { id, response })) => {
                            let waiter = {
                                let mut state =
                                    reader_pending.lock().unwrap_or_else(|e| e.into_inner());
                                state.waiters.remove(&id)
                            };
                            if let Some(tx) = waiter {
                                let _ = tx.send(Ok(response));
                            }
                        }
                        Ok(Some(IpcWireMessage::Event { event })) => {
                            let _ = event_tx.send(event);
                        }
                        Ok(Some(_unexpected)) => {
                            break;
                        }
                        Ok(None) | Err(_) => {
                            break;
                        }
                    }
                }
                let _ = reader_close_tx.send(true);
                fail_all_pending(&reader_pending, "local IPC connection closed");
                drop(event_tx);
                drop(reader);
            });

            Ok(Self {
                client_session_id,
                runtime_info,
                next_request_id: AtomicU64::new(1),
                out_tx,
                pending,
                event_rx: AsyncMutex::new(event_rx),
                close_tx,
                tasks: StdMutex::new(Some((reader_handle, writer_handle))),
            })
        }

        /// Returns the `client_session_id` assigned by the runtime during attach.
        pub fn client_session_id(&self) -> &str {
            &self.client_session_id
        }

        /// Returns the [`RuntimeInstanceInfo`] snapshot reported during attach.
        pub fn runtime_info(&self) -> &RuntimeInstanceInfo {
            &self.runtime_info
        }

        /// Sends a [`ControlRequest`] over the multiplexed local IPC connection
        /// and awaits its matching [`ControlResponse`].
        pub async fn call(&self, request: ControlRequest) -> CoreResult<ControlResponse> {
            let id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();

            {
                let mut state = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                if state.closed {
                    return Err(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local IPC connection is closed",
                    ));
                }
                state.waiters.insert(id, tx);
            }

            let mut guard = PendingGuard {
                id,
                pending: Arc::clone(&self.pending),
                armed: true,
            };

            if self
                .out_tx
                .send(IpcWireMessage::Request { id, request })
                .is_err()
            {
                return Err(CoreError::new(
                    ErrorCode::RuntimeIpcUnavailable,
                    "local IPC connection is closed",
                ));
            }

            let result = rx.await;
            guard.armed = false;

            match result {
                Ok(resp) => resp,
                Err(_) => Err(CoreError::new(
                    ErrorCode::RuntimeIpcUnavailable,
                    "local IPC connection closed before response arrived",
                )),
            }
        }

        /// Receives the next server-pushed [`EventEnvelope`], returning `None`
        /// once the local IPC stream has closed and all buffered events have
        /// been drained.
        pub async fn recv_event(&self) -> Option<EventEnvelope> {
            let mut rx = self.event_rx.lock().await;
            rx.recv().await
        }

        /// Cleanly closes the local IPC connection and stops background I/O tasks.
        pub async fn close(&self) {
            let _ = self.close_tx.send(true);
            fail_all_pending(&self.pending, "local IPC client closed");
            let handles = self.tasks.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((reader_handle, writer_handle)) = handles {
                let _ = reader_handle.await;
                let _ = writer_handle.await;
            }
        }
    }

    impl Drop for LocalIpcTransportClient {
        fn drop(&mut self) {
            let _ = self.close_tx.send(true);
            fail_all_pending(&self.pending, "local IPC client dropped");
            let handles = self.tasks.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((reader_handle, writer_handle)) = handles {
                reader_handle.abort();
                writer_handle.abort();
            }
        }
    }

    /// Lightweight reachability probe for `daemon status` and Attach-First
    /// discovery: returns `true` iff a local IPC server is actively listening
    /// on `socket_path`.
    pub async fn probe_local_ipc(socket_path: &Path) -> bool {
        if validate_unix_socket_path(socket_path).is_err() {
            return false;
        }
        matches!(
            tokio::time::timeout(IPC_PROBE_TIMEOUT, UnixStream::connect(socket_path)).await,
            Ok(Ok(_))
        )
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::collections::HashMap;
    use std::fmt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::Duration;

    use dazzdrop_core::{ClientKind, CoreError, CoreResult, ErrorCode, RuntimeInstanceInfo};
    use dazzdrop_protocol::{ControlErrorBody, ControlRequest, ControlResponse, EventEnvelope};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
    use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex, Notify};
    use tokio::task::{JoinHandle, JoinSet};

    use crate::ipc::{
        constant_time_eq, read_ipc_frame, write_ipc_frame, IpcWireMessage, LocalIpcDescriptor,
        LocalIpcHandler,
    };

    const IPC_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
    const IPC_CONNECT_RETRY_TIMEOUT: Duration = Duration::from_millis(500);
    const ERROR_PIPE_BUSY: i32 = 231;

    fn validate_windows_pipe_path(socket_path: &Path) -> CoreResult<&str> {
        let path_str = socket_path.to_str().ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                "local IPC pipe path must be valid UTF-8",
            )
        })?;
        LocalIpcDescriptor::validate_endpoint(path_str)?;
        if !path_str.trim().starts_with(r"\\.\pipe\") {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                r"Windows local IPC endpoint must be a named pipe under \\.\pipe\",
            ));
        }
        Ok(path_str.trim())
    }

    async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }

    /// Windows Named Pipe local-only IPC server bound by the exclusive
    /// `runtime.lock` owner (`specs/protocol.md` §6.6).
    pub struct LocalIpcTransportServer {
        socket_path: PathBuf,
        shutdown_tx: watch::Sender<bool>,
        accept_handle: AsyncMutex<Option<JoinHandle<()>>>,
    }

    impl fmt::Debug for LocalIpcTransportServer {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("LocalIpcTransportServer")
                .field("socket_path", &self.socket_path)
                .field("shutting_down", &*self.shutdown_tx.borrow())
                .finish()
        }
    }

    impl LocalIpcTransportServer {
        /// Validates `socket_path` as a local-only Windows Named Pipe path,
        /// creates the first pipe instance with `reject_remote_clients(true)`,
        /// and spawns the accept loop.
        pub fn bind(
            socket_path: &Path,
            auth_token: String,
            handler: Arc<dyn LocalIpcHandler>,
        ) -> CoreResult<Self> {
            let pipe_name = validate_windows_pipe_path(socket_path)?.to_string();

            if auth_token.trim().is_empty() {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "local IPC auth_token must not be empty",
                ));
            }

            let first_server = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(&pipe_name)
                .map_err(|err| {
                    CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        format!("failed to bind local IPC named pipe {pipe_name}: {err}"),
                    )
                })?;

            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let expected_token = Arc::new(auth_token);
            let accept_handle = tokio::spawn(run_accept_loop(
                first_server,
                pipe_name,
                expected_token,
                handler,
                shutdown_rx,
            ));

            Ok(Self {
                socket_path: socket_path.to_path_buf(),
                shutdown_tx,
                accept_handle: AsyncMutex::new(Some(accept_handle)),
            })
        }

        /// Returns the bound Windows Named Pipe path.
        pub fn socket_path(&self) -> &Path {
            &self.socket_path
        }

        /// Stops accepting new clients and disconnects active client streams.
        pub async fn shutdown(&self) -> CoreResult<()> {
            let _ = self.shutdown_tx.send(true);

            let handle = self.accept_handle.lock().await.take();
            if let Some(handle) = handle {
                let _ = handle.await;
            }
            Ok(())
        }
    }

    impl Drop for LocalIpcTransportServer {
        fn drop(&mut self) {
            let _ = self.shutdown_tx.send(true);
            if let Ok(mut guard) = self.accept_handle.try_lock() {
                if let Some(handle) = guard.take() {
                    handle.abort();
                }
            }
        }
    }

    async fn run_accept_loop(
        mut current_server: NamedPipeServer,
        pipe_name: String,
        expected_token: Arc<String>,
        handler: Arc<dyn LocalIpcHandler>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        let mut client_tasks: JoinSet<()> = JoinSet::new();

        loop {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    break;
                }
                Some(_) = client_tasks.join_next(), if !client_tasks.is_empty() => {}
                connect_res = current_server.connect() => {
                    match connect_res {
                        Ok(()) => {
                            let connected = current_server;
                            let next_server = match ServerOptions::new()
                                .reject_remote_clients(true)
                                .create(&pipe_name)
                            {
                                Ok(srv) => srv,
                                Err(_) => {
                                    // Still service the connected client, then exit loop.
                                    let token = Arc::clone(&expected_token);
                                    let handler = Arc::clone(&handler);
                                    let conn_shutdown = shutdown_rx.clone();
                                    client_tasks.spawn(handle_client_connection(
                                        connected,
                                        token,
                                        handler,
                                        conn_shutdown,
                                    ));
                                    while client_tasks.join_next().await.is_some() {}
                                    return;
                                }
                            };
                            current_server = next_server;

                            let token = Arc::clone(&expected_token);
                            let handler = Arc::clone(&handler);
                            let conn_shutdown = shutdown_rx.clone();
                            client_tasks.spawn(handle_client_connection(
                                connected,
                                token,
                                handler,
                                conn_shutdown,
                            ));
                        }
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                }
            }
        }

        drop(current_server);
        while client_tasks.join_next().await.is_some() {}
    }

    async fn handle_client_connection(
        mut stream: NamedPipeServer,
        expected_token: Arc<String>,
        handler: Arc<dyn LocalIpcHandler>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        let hello = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => return,
            res = tokio::time::timeout(IPC_HANDSHAKE_TIMEOUT, read_ipc_frame(&mut stream)) => {
                match res {
                    Ok(Ok(Some(msg))) => msg,
                    Ok(Ok(None)) | Err(_) => return,
                    Ok(Err(err)) => {
                        let _ = write_ipc_frame(
                            &mut stream,
                            &IpcWireMessage::HelloError {
                                error: ControlErrorBody::from(err),
                            },
                        )
                        .await;
                        return;
                    }
                }
            }
        };

        let (token, client_kind, claims_incoming_ui) = match hello {
            IpcWireMessage::Hello {
                token,
                client_kind,
                claims_incoming_ui,
            } => (token, client_kind, claims_incoming_ui),
            _ => {
                let err = CoreError::new(
                    ErrorCode::ProtocolMalformedFrame,
                    "expected Hello frame as first local IPC message",
                );
                let _ = write_ipc_frame(
                    &mut stream,
                    &IpcWireMessage::HelloError {
                        error: ControlErrorBody::from(err),
                    },
                )
                .await;
                return;
            }
        };

        if expected_token.is_empty()
            || !constant_time_eq(token.as_bytes(), expected_token.as_bytes())
        {
            let err = CoreError::new(
                ErrorCode::RuntimeIpcUnavailable,
                "invalid per-epoch local IPC authentication token",
            );
            let _ = write_ipc_frame(
                &mut stream,
                &IpcWireMessage::HelloError {
                    error: ControlErrorBody::from(err),
                },
            )
            .await;
            return;
        }

        let (client_session_id, runtime) =
            match handler.on_attach(client_kind, claims_incoming_ui).await {
                Ok(attached) => attached,
                Err(err) => {
                    let _ = write_ipc_frame(
                        &mut stream,
                        &IpcWireMessage::HelloError {
                            error: ControlErrorBody::from(err),
                        },
                    )
                    .await;
                    return;
                }
            };

        let mut event_rx = handler.subscribe_events(&client_session_id).await;

        let ack = IpcWireMessage::HelloAck {
            client_session_id: client_session_id.clone(),
            runtime,
        };
        if write_ipc_frame(&mut stream, &ack).await.is_err() {
            handler.on_detach(&client_session_id).await;
            return;
        }

        let (mut reader, mut writer) = tokio::io::split(stream);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<IpcWireMessage>();
        let writer_closed = Arc::new(Notify::new());
        let writer_closed_signal = Arc::clone(&writer_closed);
        let mut writer_shutdown_rx = shutdown_rx.clone();

        let writer_handle = tokio::spawn(async move {
            loop {
                let next_frame = tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut writer_shutdown_rx) => break,
                    maybe_msg = out_rx.recv() => {
                        match maybe_msg {
                            Some(msg) => msg,
                            None => break,
                        }
                    }
                    maybe_event = async {
                        match event_rx.as_mut() {
                            Some(rx) => rx.recv().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        match maybe_event {
                            Some(event) => IpcWireMessage::Event { event },
                            None => {
                                event_rx = None;
                                continue;
                            }
                        }
                    }
                };

                let write_res = tokio::select! {
                    biased;
                    _ = wait_for_shutdown(&mut writer_shutdown_rx) => break,
                    res = write_ipc_frame(&mut writer, &next_frame) => res,
                };
                if write_res.is_err() {
                    break;
                }
            }
            drop(writer);
            writer_closed_signal.notify_one();
        });

        let mut req_tasks: JoinSet<()> = JoinSet::new();

        loop {
            tokio::select! {
                biased;
                _ = wait_for_shutdown(&mut shutdown_rx) => {
                    break;
                }
                _ = writer_closed.notified() => {
                    break;
                }
                frame_res = read_ipc_frame(&mut reader) => {
                    match frame_res {
                        Ok(Some(IpcWireMessage::Request { id, request })) => {
                            let handler = Arc::clone(&handler);
                            let sid = client_session_id.clone();
                            let tx = out_tx.clone();
                            req_tasks.spawn(async move {
                                let response = handler.on_request(&sid, request).await;
                                let _ = tx.send(IpcWireMessage::Response { id, response });
                            });
                            while req_tasks.try_join_next().is_some() {}
                        }
                        Ok(Some(_unexpected)) => {
                            break;
                        }
                        Ok(None) | Err(_) => {
                            break;
                        }
                    }
                }
            }
        }

        req_tasks.abort_all();
        while req_tasks.join_next().await.is_some() {}

        drop(out_tx);
        writer_handle.abort();
        let _ = writer_handle.await;
        drop(reader);

        handler.on_detach(&client_session_id).await;
    }

    struct PendingState {
        closed: bool,
        waiters: HashMap<u64, oneshot::Sender<CoreResult<ControlResponse>>>,
    }

    fn fail_all_pending(pending: &StdMutex<PendingState>, reason: &str) {
        let drained = {
            let mut state = pending.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            std::mem::take(&mut state.waiters)
        };
        for (_, tx) in drained {
            let _ = tx.send(Err(CoreError::new(
                ErrorCode::RuntimeIpcUnavailable,
                reason,
            )));
        }
    }

    struct PendingGuard {
        id: u64,
        pending: Arc<StdMutex<PendingState>>,
        armed: bool,
    }

    impl Drop for PendingGuard {
        fn drop(&mut self) {
            if self.armed {
                let mut state = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                state.waiters.remove(&self.id);
            }
        }
    }

    /// Windows Named Pipe local-only IPC client used by attached surfaces.
    pub struct LocalIpcTransportClient {
        client_session_id: String,
        runtime_info: RuntimeInstanceInfo,
        next_request_id: AtomicU64,
        out_tx: mpsc::UnboundedSender<IpcWireMessage>,
        pending: Arc<StdMutex<PendingState>>,
        event_rx: AsyncMutex<mpsc::UnboundedReceiver<EventEnvelope>>,
        close_tx: Arc<watch::Sender<bool>>,
        tasks: StdMutex<Option<(JoinHandle<()>, JoinHandle<()>)>>,
    }

    impl fmt::Debug for LocalIpcTransportClient {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("LocalIpcTransportClient")
                .field("client_session_id", &self.client_session_id)
                .field("runtime_info", &self.runtime_info)
                .finish()
        }
    }

    impl LocalIpcTransportClient {
        /// Connects to `socket_path` over a local-only Windows Named Pipe and
        /// completes the authenticated `Hello` / `HelloAck` handshake.
        pub async fn connect(
            socket_path: &Path,
            auth_token: &str,
            client_kind: ClientKind,
            claims_incoming_ui: bool,
        ) -> CoreResult<Self> {
            let pipe_name = validate_windows_pipe_path(socket_path)?;

            let deadline = tokio::time::Instant::now() + IPC_CONNECT_RETRY_TIMEOUT;
            let mut stream = loop {
                match ClientOptions::new().open(pipe_name) {
                    Ok(client) => break client,
                    Err(err)
                        if err.raw_os_error() == Some(ERROR_PIPE_BUSY)
                            && tokio::time::Instant::now() < deadline =>
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(err) => {
                        return Err(CoreError::new(
                            ErrorCode::RuntimeIpcUnavailable,
                            format!("failed to connect to local IPC named pipe {pipe_name}: {err}"),
                        ));
                    }
                }
            };

            let hello = IpcWireMessage::Hello {
                token: auth_token.to_string(),
                client_kind,
                claims_incoming_ui,
            };
            write_ipc_frame(&mut stream, &hello).await?;

            let ack_frame =
                tokio::time::timeout(IPC_HANDSHAKE_TIMEOUT, read_ipc_frame(&mut stream))
                    .await
                    .map_err(|_| {
                        CoreError::new(
                            ErrorCode::RuntimeIpcUnavailable,
                            "timed out waiting for local IPC HelloAck",
                        )
                    })??;

            let (client_session_id, runtime_info) = match ack_frame {
                Some(IpcWireMessage::HelloAck {
                    client_session_id,
                    runtime,
                }) => (client_session_id, runtime),
                Some(IpcWireMessage::HelloError { error }) => {
                    return Err(CoreError::from(error));
                }
                Some(_) => {
                    return Err(CoreError::new(
                        ErrorCode::ProtocolMalformedFrame,
                        "unexpected frame received during local IPC handshake",
                    ));
                }
                None => {
                    return Err(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local IPC server closed connection during handshake",
                    ));
                }
            };

            let (mut reader, mut writer) = tokio::io::split(stream);
            let (out_tx, mut out_rx) = mpsc::unbounded_channel::<IpcWireMessage>();
            let (event_tx, event_rx) = mpsc::unbounded_channel::<EventEnvelope>();
            let pending = Arc::new(StdMutex::new(PendingState {
                closed: false,
                waiters: HashMap::new(),
            }));
            let (close_tx, close_rx) = watch::channel(false);
            let close_tx = Arc::new(close_tx);

            let writer_close_tx = Arc::clone(&close_tx);
            let mut writer_close_rx = close_rx.clone();
            let writer_pending = Arc::clone(&pending);
            let writer_handle = tokio::spawn(async move {
                loop {
                    let msg = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut writer_close_rx) => break,
                        maybe_msg = out_rx.recv() => {
                            match maybe_msg {
                                Some(msg) => msg,
                                None => break,
                            }
                        }
                    };
                    let write_res = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut writer_close_rx) => break,
                        res = write_ipc_frame(&mut writer, &msg) => res,
                    };
                    if write_res.is_err() {
                        break;
                    }
                }
                let _ = writer_close_tx.send(true);
                fail_all_pending(&writer_pending, "local IPC connection closed");
                drop(writer);
            });

            let reader_close_tx = Arc::clone(&close_tx);
            let mut reader_close_rx = close_rx;
            let reader_pending = Arc::clone(&pending);
            let reader_handle = tokio::spawn(async move {
                loop {
                    let frame_res = tokio::select! {
                        biased;
                        _ = wait_for_shutdown(&mut reader_close_rx) => break,
                        res = read_ipc_frame(&mut reader) => res,
                    };

                    match frame_res {
                        Ok(Some(IpcWireMessage::Response { id, response })) => {
                            let waiter = {
                                let mut state =
                                    reader_pending.lock().unwrap_or_else(|e| e.into_inner());
                                state.waiters.remove(&id)
                            };
                            if let Some(tx) = waiter {
                                let _ = tx.send(Ok(response));
                            }
                        }
                        Ok(Some(IpcWireMessage::Event { event })) => {
                            let _ = event_tx.send(event);
                        }
                        Ok(Some(_unexpected)) => {
                            break;
                        }
                        Ok(None) | Err(_) => {
                            break;
                        }
                    }
                }
                let _ = reader_close_tx.send(true);
                fail_all_pending(&reader_pending, "local IPC connection closed");
                drop(event_tx);
                drop(reader);
            });

            Ok(Self {
                client_session_id,
                runtime_info,
                next_request_id: AtomicU64::new(1),
                out_tx,
                pending,
                event_rx: AsyncMutex::new(event_rx),
                close_tx,
                tasks: StdMutex::new(Some((reader_handle, writer_handle))),
            })
        }

        /// Returns the `client_session_id` assigned by the runtime during attach.
        pub fn client_session_id(&self) -> &str {
            &self.client_session_id
        }

        /// Returns the [`RuntimeInstanceInfo`] snapshot reported during attach.
        pub fn runtime_info(&self) -> &RuntimeInstanceInfo {
            &self.runtime_info
        }

        /// Sends a [`ControlRequest`] over the multiplexed local IPC connection
        /// and awaits its matching [`ControlResponse`].
        pub async fn call(&self, request: ControlRequest) -> CoreResult<ControlResponse> {
            let id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();

            {
                let mut state = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                if state.closed {
                    return Err(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local IPC connection is closed",
                    ));
                }
                state.waiters.insert(id, tx);
            }

            let mut guard = PendingGuard {
                id,
                pending: Arc::clone(&self.pending),
                armed: true,
            };

            if self
                .out_tx
                .send(IpcWireMessage::Request { id, request })
                .is_err()
            {
                return Err(CoreError::new(
                    ErrorCode::RuntimeIpcUnavailable,
                    "local IPC connection is closed",
                ));
            }

            let result = rx.await;
            guard.armed = false;

            match result {
                Ok(resp) => resp,
                Err(_) => Err(CoreError::new(
                    ErrorCode::RuntimeIpcUnavailable,
                    "local IPC connection closed before response arrived",
                )),
            }
        }

        /// Receives the next server-pushed [`EventEnvelope`], returning `None`
        /// once the local IPC stream has closed and all buffered events have
        /// been drained.
        pub async fn recv_event(&self) -> Option<EventEnvelope> {
            let mut rx = self.event_rx.lock().await;
            rx.recv().await
        }

        /// Cleanly closes the local IPC connection and stops background I/O tasks.
        pub async fn close(&self) {
            let _ = self.close_tx.send(true);
            fail_all_pending(&self.pending, "local IPC client closed");
            let handles = self.tasks.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((reader_handle, writer_handle)) = handles {
                let _ = reader_handle.await;
                let _ = writer_handle.await;
            }
        }
    }

    impl Drop for LocalIpcTransportClient {
        fn drop(&mut self) {
            let _ = self.close_tx.send(true);
            fail_all_pending(&self.pending, "local IPC client dropped");
            let handles = self.tasks.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((reader_handle, writer_handle)) = handles {
                reader_handle.abort();
                writer_handle.abort();
            }
        }
    }

    /// Lightweight reachability probe for `daemon status` and Attach-First
    /// discovery: returns `true` iff a local IPC server is actively listening
    /// on `socket_path`.
    pub async fn probe_local_ipc(socket_path: &Path) -> bool {
        let Ok(pipe_name) = validate_windows_pipe_path(socket_path) else {
            return false;
        };
        match ClientOptions::new().open(pipe_name) {
            Ok(_) => true,
            Err(err) => err.raw_os_error() == Some(ERROR_PIPE_BUSY),
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod fallback_impl {
    use std::fmt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use dazzdrop_core::{ClientKind, CoreError, CoreResult, ErrorCode, RuntimeInstanceInfo};
    use dazzdrop_protocol::{ControlRequest, ControlResponse, EventEnvelope};

    use crate::ipc::{LocalIpcDescriptor, LocalIpcHandler};

    fn unsupported_platform_error() -> CoreError {
        CoreError::new(
            ErrorCode::RuntimeIpcUnavailable,
            "local IPC Unix domain socket backend is unavailable on this platform",
        )
    }

    /// Non-Unix placeholder for [`LocalIpcTransportServer`] until the Windows
    /// Named Pipe backend is implemented.
    pub struct LocalIpcTransportServer {
        socket_path: PathBuf,
    }

    impl fmt::Debug for LocalIpcTransportServer {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("LocalIpcTransportServer")
                .field("socket_path", &self.socket_path)
                .finish()
        }
    }

    impl LocalIpcTransportServer {
        /// Always returns `ErrorCode::RuntimeIpcUnavailable` on non-Unix targets
        /// after validating that `socket_path` is local-only.
        pub fn bind(
            socket_path: &Path,
            _auth_token: String,
            _handler: Arc<dyn LocalIpcHandler>,
        ) -> CoreResult<Self> {
            let path_str = socket_path.to_str().ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    "local IPC socket path must be valid UTF-8",
                )
            })?;
            LocalIpcDescriptor::validate_endpoint(path_str)?;
            Err(unsupported_platform_error())
        }

        /// Returns the configured endpoint path.
        pub fn socket_path(&self) -> &Path {
            &self.socket_path
        }

        /// No-op shutdown for non-Unix placeholder.
        pub async fn shutdown(&self) -> CoreResult<()> {
            Err(unsupported_platform_error())
        }
    }

    /// Non-Unix placeholder for [`LocalIpcTransportClient`] until the Windows
    /// Named Pipe backend is implemented.
    pub struct LocalIpcTransportClient {
        client_session_id: String,
        runtime_info: RuntimeInstanceInfo,
    }

    impl fmt::Debug for LocalIpcTransportClient {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("LocalIpcTransportClient")
                .field("client_session_id", &self.client_session_id)
                .field("runtime_info", &self.runtime_info)
                .finish()
        }
    }

    impl LocalIpcTransportClient {
        /// Always returns `ErrorCode::RuntimeIpcUnavailable` on non-Unix targets.
        pub async fn connect(
            socket_path: &Path,
            _auth_token: &str,
            _client_kind: ClientKind,
            _claims_incoming_ui: bool,
        ) -> CoreResult<Self> {
            let path_str = socket_path.to_str().ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    "local IPC socket path must be valid UTF-8",
                )
            })?;
            LocalIpcDescriptor::validate_endpoint(path_str)?;
            Err(unsupported_platform_error())
        }

        /// Returns the assigned client session ID.
        pub fn client_session_id(&self) -> &str {
            &self.client_session_id
        }

        /// Returns the runtime instance metadata.
        pub fn runtime_info(&self) -> &RuntimeInstanceInfo {
            &self.runtime_info
        }

        /// Always returns `ErrorCode::RuntimeIpcUnavailable` on non-Unix targets.
        pub async fn call(&self, _request: ControlRequest) -> CoreResult<ControlResponse> {
            Err(unsupported_platform_error())
        }

        /// Always returns `None` on non-Unix targets.
        pub async fn recv_event(&self) -> Option<EventEnvelope> {
            None
        }

        /// No-op close for non-Unix placeholder.
        pub async fn close(&self) {}
    }

    /// Always returns `false` on non-Unix targets until Named Pipe probing is implemented.
    pub async fn probe_local_ipc(_socket_path: &Path) -> bool {
        false
    }
}

#[cfg(unix)]
pub use unix_impl::{probe_local_ipc, LocalIpcTransportClient, LocalIpcTransportServer};

#[cfg(windows)]
pub use windows_impl::{probe_local_ipc, LocalIpcTransportClient, LocalIpcTransportServer};

#[cfg(not(any(unix, windows)))]
pub use fallback_impl::{probe_local_ipc, LocalIpcTransportClient, LocalIpcTransportServer};

#[cfg(all(test, unix))]
mod tests {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use dazzdrop_core::{
        ClientKind, CoreError, CoreResult, ErrorCode, RuntimeInstanceInfo, RuntimeOwnerKind,
    };
    use dazzdrop_protocol::{
        ControlMethod, ControlRequest, ControlResponse, EventCursor, EventEnvelope, EventKind,
    };
    use serde_json::json;
    use tokio::io::{AsyncWriteExt, DuplexStream};
    use tokio::net::UnixStream;
    use tokio::sync::{mpsc, Notify};

    use super::{probe_local_ipc, LocalIpcTransportClient, LocalIpcTransportServer};
    use crate::ipc::{
        constant_time_eq, read_ipc_frame, write_ipc_frame, IpcWireMessage, LocalIpcHandler,
        MAX_IPC_FRAME_BYTES,
    };

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct TempSocketPath {
        path: PathBuf,
    }

    impl TempSocketPath {
        fn new(label: &str) -> Self {
            let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            // Keep path well within macOS 104-byte Unix socket sun_path limit.
            let mut base = std::env::temp_dir();
            if base.to_string_lossy().len() > 64 {
                base = PathBuf::from("/tmp");
            }
            let path = base.join(format!("od-{label}-{pid}-{seq}.sock"));
            let _ = std::fs::remove_file(&path);
            Self { path }
        }
    }

    impl Drop for TempSocketPath {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    struct MockIpcHandler {
        runtime_info: RuntimeInstanceInfo,
        next_session: AtomicU64,
        attached: StdMutex<Vec<(String, ClientKind, bool)>>,
        detached: StdMutex<Vec<String>>,
        detach_notify: Notify,
        event_senders: StdMutex<HashMap<String, mpsc::UnboundedSender<EventEnvelope>>>,
        reject_attach_with: StdMutex<Option<ErrorCode>>,
    }

    impl MockIpcHandler {
        fn new(socket_path: &Path) -> Self {
            Self {
                runtime_info: RuntimeInstanceInfo {
                    epoch: "epoch-42".into(),
                    owner_kind: RuntimeOwnerKind::Daemon,
                    pid: std::process::id(),
                    started_at: 1_700_000_000_000,
                    attached_clients: 1,
                    ipc_endpoint: socket_path.to_string_lossy().into_owned(),
                },
                next_session: AtomicU64::new(1),
                attached: StdMutex::new(Vec::new()),
                detached: StdMutex::new(Vec::new()),
                detach_notify: Notify::new(),
                event_senders: StdMutex::new(HashMap::new()),
                reject_attach_with: StdMutex::new(None),
            }
        }

        fn push_event(&self, session_id: &str, event: EventEnvelope) -> bool {
            let senders = self.event_senders.lock().unwrap();
            if let Some(tx) = senders.get(session_id) {
                tx.send(event).is_ok()
            } else {
                false
            }
        }

        fn detached_sessions(&self) -> Vec<String> {
            self.detached.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl LocalIpcHandler for MockIpcHandler {
        async fn on_attach(
            &self,
            client_kind: ClientKind,
            claims_incoming_ui: bool,
        ) -> CoreResult<(String, RuntimeInstanceInfo)> {
            if let Some(code) = *self.reject_attach_with.lock().unwrap() {
                return Err(CoreError::new(code, "attach rejected by mock"));
            }
            let seq = self.next_session.fetch_add(1, Ordering::Relaxed);
            let sid = format!("sess-{seq}");
            self.attached
                .lock()
                .unwrap()
                .push((sid.clone(), client_kind, claims_incoming_ui));
            Ok((sid, self.runtime_info.clone()))
        }

        async fn on_request(
            &self,
            client_session_id: &str,
            request: ControlRequest,
        ) -> ControlResponse {
            if let Some(delay_ms) = request
                .params
                .as_ref()
                .and_then(|p| p.get("delay_ms"))
                .and_then(|v| v.as_u64())
            {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            ControlResponse::ok(
                request.request_id,
                json!({
                    "session_id": client_session_id,
                    "method": request.method,
                    "params": request.params,
                }),
            )
        }

        async fn on_detach(&self, client_session_id: &str) {
            self.event_senders.lock().unwrap().remove(client_session_id);
            self.detached
                .lock()
                .unwrap()
                .push(client_session_id.to_string());
            self.detach_notify.notify_waiters();
        }

        async fn subscribe_events(
            &self,
            client_session_id: &str,
        ) -> Option<mpsc::UnboundedReceiver<EventEnvelope>> {
            let (tx, rx) = mpsc::unbounded_channel();
            self.event_senders
                .lock()
                .unwrap()
                .insert(client_session_id.to_string(), tx);
            Some(rx)
        }
    }

    #[test]
    fn wire_message_debug_redacts_hello_token_and_constant_time_eq_works() {
        let hello = IpcWireMessage::Hello {
            token: "super-secret-epoch-token".into(),
            client_kind: ClientKind::Cli,
            claims_incoming_ui: false,
        };
        let dbg = format!("{hello:?}");
        assert!(!dbg.contains("super-secret-epoch-token"));
        assert!(dbg.contains("[REDACTED]"));

        assert!(constant_time_eq(b"abc123", b"abc123"));
        assert!(!constant_time_eq(b"abc123", b"abc124"));
        assert!(!constant_time_eq(b"abc123", b"abc12"));
        assert!(!constant_time_eq(b"", b"a"));
        assert!(constant_time_eq(b"", b""));
    }

    #[tokio::test]
    async fn framing_rejects_oversized_and_zero_length_frames_with_malformed_frame() {
        let (mut writer, mut reader): (DuplexStream, DuplexStream) = tokio::io::duplex(64);

        // Oversized length prefix (> MAX_IPC_FRAME_BYTES)
        let bad_len = ((MAX_IPC_FRAME_BYTES + 1) as u32).to_be_bytes();
        writer.write_all(&bad_len).await.unwrap();
        let err = read_ipc_frame(&mut reader).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::ProtocolMalformedFrame);

        // Zero-length frame
        let (mut writer2, mut reader2) = tokio::io::duplex(64);
        writer2.write_all(&0u32.to_be_bytes()).await.unwrap();
        let err2 = read_ipc_frame(&mut reader2).await.unwrap_err();
        assert_eq!(err2.code, ErrorCode::ProtocolMalformedFrame);

        // Invalid JSON payload
        let (mut writer3, mut reader3) = tokio::io::duplex(64);
        let bad_json = b"{not-json";
        writer3
            .write_all(&(bad_json.len() as u32).to_be_bytes())
            .await
            .unwrap();
        writer3.write_all(bad_json).await.unwrap();
        let err3 = read_ipc_frame(&mut reader3).await.unwrap_err();
        assert_eq!(err3.code, ErrorCode::ProtocolMalformedFrame);

        // Valid roundtrip + clean EOF
        let (mut writer4, mut reader4) = tokio::io::duplex(256);
        let msg = IpcWireMessage::Request {
            id: 7,
            request: ControlRequest::new("r1", ControlMethod::RuntimeInfo, None),
        };
        write_ipc_frame(&mut writer4, &msg).await.unwrap();
        drop(writer4);
        assert_eq!(read_ipc_frame(&mut reader4).await.unwrap(), Some(msg));
        assert_eq!(read_ipc_frame(&mut reader4).await.unwrap(), None);
    }

    #[tokio::test]
    async fn server_rejects_network_endpoints_and_sets_0600_socket_permissions() {
        let sock = TempSocketPath::new("perm");
        let handler = Arc::new(MockIpcHandler::new(&sock.path));

        for forbidden in [
            "tcp://127.0.0.1:9000",
            "udp://127.0.0.1:9000",
            "http://127.0.0.1:8080",
            "ws://127.0.0.1:8080",
            "relative/ipc.sock",
        ] {
            let err = LocalIpcTransportServer::bind(
                PathBuf::from(forbidden).as_path(),
                "secret-token".into(),
                handler.clone(),
            )
            .unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidArgument);
        }

        let server =
            LocalIpcTransportServer::bind(&sock.path, "secret-token".into(), handler).unwrap();
        let mode = std::fs::metadata(&sock.path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "socket permissions must be strictly 0600");

        assert!(probe_local_ipc(&sock.path).await);
        server.shutdown().await.unwrap();
        assert!(!sock.path.exists());
        assert!(!probe_local_ipc(&sock.path).await);
    }

    #[tokio::test]
    async fn auth_handshake_succeeds_with_valid_token_and_fails_with_wrong_token() {
        let sock = TempSocketPath::new("auth");
        let handler = Arc::new(MockIpcHandler::new(&sock.path));
        let server =
            LocalIpcTransportServer::bind(&sock.path, "epoch-secret-xyz".into(), handler.clone())
                .unwrap();

        // Wrong token fails with RuntimeIpcUnavailable
        let bad_err =
            LocalIpcTransportClient::connect(&sock.path, "wrong-token", ClientKind::Cli, false)
                .await
                .unwrap_err();
        assert_eq!(bad_err.code, ErrorCode::RuntimeIpcUnavailable);
        assert!(handler.attached.lock().unwrap().is_empty());

        // Valid token succeeds
        let client =
            LocalIpcTransportClient::connect(&sock.path, "epoch-secret-xyz", ClientKind::Cli, true)
                .await
                .unwrap();
        assert_eq!(client.client_session_id(), "sess-1");
        assert_eq!(client.runtime_info().epoch, "epoch-42");

        // Handler attach rejection propagates exact ControlErrorBody error code
        *handler.reject_attach_with.lock().unwrap() = Some(ErrorCode::RuntimeOwnerShuttingDown);
        let shutting_down_err = LocalIpcTransportClient::connect(
            &sock.path,
            "epoch-secret-xyz",
            ClientKind::Desktop,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(shutting_down_err.code, ErrorCode::RuntimeOwnerShuttingDown);

        client.close().await;
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_request_response_multiplexing_over_single_client() {
        let sock = TempSocketPath::new("mux");
        let handler = Arc::new(MockIpcHandler::new(&sock.path));
        let server =
            LocalIpcTransportServer::bind(&sock.path, "mux-token".into(), handler).unwrap();

        let client = Arc::new(
            LocalIpcTransportClient::connect(&sock.path, "mux-token", ClientKind::Cli, false)
                .await
                .unwrap(),
        );

        // Issue slow and fast requests concurrently over the same client socket;
        // fast requests complete without being blocked behind slow ones and every
        // caller receives its exact matched response.
        let mut handles = Vec::new();
        for idx in 0..8u64 {
            let client = Arc::clone(&client);
            let delay_ms = if idx % 2 == 0 { 60 } else { 5 };
            handles.push(tokio::spawn(async move {
                let req = ControlRequest::new(
                    format!("req-{idx}"),
                    ControlMethod::RuntimeInfo,
                    Some(json!({ "idx": idx, "delay_ms": delay_ms })),
                );
                let resp = client.call(req).await.unwrap();
                assert!(resp.ok);
                assert_eq!(resp.request_id, format!("req-{idx}"));
                assert_eq!(resp.result.unwrap()["params"]["idx"], json!(idx));
            }));
        }

        for h in handles {
            h.await.unwrap();
        }

        client.close().await;
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn server_to_client_live_event_streaming_works_alongside_requests() {
        let sock = TempSocketPath::new("events");
        let handler = Arc::new(MockIpcHandler::new(&sock.path));
        let server =
            LocalIpcTransportServer::bind(&sock.path, "evt-token".into(), handler.clone()).unwrap();

        let client =
            LocalIpcTransportClient::connect(&sock.path, "evt-token", ClientKind::Desktop, true)
                .await
                .unwrap();
        let sid = client.client_session_id().to_string();

        let ev1 = EventEnvelope::from_cursor(
            EventCursor::new(42, 1),
            1_700_000_000_001,
            EventKind::RuntimeSnapshot,
            json!({ "snapshot_seq": 1 }),
        );
        let ev2 = EventEnvelope::from_cursor(
            EventCursor::new(42, 2),
            1_700_000_000_002,
            EventKind::DeviceDiscovered,
            json!({ "device_id": "peer-1" }),
        );

        assert!(handler.push_event(&sid, ev1.clone()));
        assert!(handler.push_event(&sid, ev2.clone()));

        // Interleave a ControlRequest while events are in flight
        let resp = client
            .call(ControlRequest::new(
                "r-info",
                ControlMethod::RuntimeInfo,
                None,
            ))
            .await
            .unwrap();
        assert!(resp.ok);

        let got1 = tokio::time::timeout(Duration::from_secs(2), client.recv_event())
            .await
            .unwrap()
            .unwrap();
        let got2 = tokio::time::timeout(Duration::from_secs(2), client.recv_event())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got1, ev1);
        assert_eq!(got2, ev2);

        client.close().await;
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn abnormal_client_drop_triggers_on_detach_cleanly() {
        let sock = TempSocketPath::new("drop");
        let handler = Arc::new(MockIpcHandler::new(&sock.path));
        let server =
            LocalIpcTransportServer::bind(&sock.path, "drop-token".into(), handler.clone())
                .unwrap();

        let client =
            LocalIpcTransportClient::connect(&sock.path, "drop-token", ClientKind::Cli, true)
                .await
                .unwrap();
        let sid = client.client_session_id().to_string();

        // Register waiter before dropping client so we never miss the notify
        let notified = handler.detach_notify.notified();

        // Abnormal drop without calling client.close()
        drop(client);

        tokio::time::timeout(Duration::from_secs(2), async {
            if !handler.detached_sessions().contains(&sid) {
                notified.await;
            }
        })
        .await
        .expect("server must invoke on_detach promptly after abnormal client drop");

        assert_eq!(handler.detached_sessions(), vec![sid]);
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn raw_socket_drop_without_hello_does_not_leak_session() {
        let sock = TempSocketPath::new("raw-eof");
        let handler = Arc::new(MockIpcHandler::new(&sock.path));
        let server =
            LocalIpcTransportServer::bind(&sock.path, "raw-token".into(), handler.clone()).unwrap();

        // Connect and drop immediately (as probe_local_ipc does)
        let raw = UnixStream::connect(&sock.path).await.unwrap();
        drop(raw);
        tokio::time::sleep(Duration::from_millis(30)).await;

        assert!(handler.attached.lock().unwrap().is_empty());
        assert!(handler.detached_sessions().is_empty());

        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn server_shutdown_removes_socket_and_disconnects_active_clients() {
        let sock = TempSocketPath::new("shutdown");
        let handler = Arc::new(MockIpcHandler::new(&sock.path));
        let server =
            LocalIpcTransportServer::bind(&sock.path, "shut-token".into(), handler.clone())
                .unwrap();

        let client =
            LocalIpcTransportClient::connect(&sock.path, "shut-token", ClientKind::Desktop, true)
                .await
                .unwrap();
        let sid = client.client_session_id().to_string();

        assert!(sock.path.exists());
        server.shutdown().await.unwrap();

        // Socket file removed and active client session detached on server
        assert!(!sock.path.exists());
        assert_eq!(handler.detached_sessions(), vec![sid]);

        // Active client observes disconnect cleanly on both event stream and new calls
        let ev = tokio::time::timeout(Duration::from_secs(2), client.recv_event())
            .await
            .expect("recv_event must return None after server shutdown");
        assert!(ev.is_none());

        let call_err = client
            .call(ControlRequest::new(
                "after-shutdown",
                ControlMethod::RuntimeInfo,
                None,
            ))
            .await
            .unwrap_err();
        assert_eq!(call_err.code, ErrorCode::RuntimeIpcUnavailable);

        // New connections fail cleanly with RuntimeIpcUnavailable
        let connect_err =
            LocalIpcTransportClient::connect(&sock.path, "shut-token", ClientKind::Cli, false)
                .await
                .unwrap_err();
        assert_eq!(connect_err.code, ErrorCode::RuntimeIpcUnavailable);
    }

    #[tokio::test]
    async fn bind_removes_stale_socket_and_supports_multiple_concurrent_clients() {
        let sock = TempSocketPath::new("multi");
        // Seed a stale file at the target socket path (simulating crashed lock owner).
        std::fs::write(&sock.path, b"stale").unwrap();

        let handler = Arc::new(MockIpcHandler::new(&sock.path));
        let server =
            LocalIpcTransportServer::bind(&sock.path, "multi-token".into(), handler.clone())
                .unwrap();

        let c1 =
            LocalIpcTransportClient::connect(&sock.path, "multi-token", ClientKind::Desktop, true)
                .await
                .unwrap();
        let c2 =
            LocalIpcTransportClient::connect(&sock.path, "multi-token", ClientKind::Cli, false)
                .await
                .unwrap();
        assert_ne!(c1.client_session_id(), c2.client_session_id());

        // Each client receives only events pushed to its own session
        let ev_for_c2 = EventEnvelope::from_cursor(
            EventCursor::new(42, 9),
            1_700_000_000_009,
            EventKind::RuntimeWarning,
            json!({ "code": "TEST_ONLY_C2" }),
        );
        assert!(handler.push_event(c2.client_session_id(), ev_for_c2.clone()));

        let got = tokio::time::timeout(Duration::from_secs(2), c2.recv_event())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, ev_for_c2);

        // c1 should not have received c2's event
        assert!(
            tokio::time::timeout(Duration::from_millis(50), c1.recv_event())
                .await
                .is_err()
        );

        let sid1 = c1.client_session_id().to_string();
        let sid2 = c2.client_session_id().to_string();
        c1.close().await;
        c2.close().await;
        server.shutdown().await.unwrap();

        let detached = handler.detached_sessions();
        assert!(detached.contains(&sid1));
        assert!(detached.contains(&sid2));
    }

    #[tokio::test]
    async fn in_flight_call_fails_promptly_when_server_shuts_down() {
        let sock = TempSocketPath::new("inflight");
        let handler = Arc::new(MockIpcHandler::new(&sock.path));
        let server =
            LocalIpcTransportServer::bind(&sock.path, "inflight-token".into(), handler).unwrap();

        let client = Arc::new(
            LocalIpcTransportClient::connect(&sock.path, "inflight-token", ClientKind::Cli, false)
                .await
                .unwrap(),
        );

        let call_client = Arc::clone(&client);
        let call_task = tokio::spawn(async move {
            call_client
                .call(ControlRequest::new(
                    "slow-req",
                    ControlMethod::RuntimeInfo,
                    Some(json!({ "delay_ms": 5_000 })),
                ))
                .await
        });

        tokio::time::sleep(Duration::from_millis(30)).await;
        server.shutdown().await.unwrap();

        let err = tokio::time::timeout(Duration::from_secs(2), call_task)
            .await
            .expect("in-flight call must abort promptly on server shutdown")
            .unwrap()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::RuntimeIpcUnavailable);
    }
}
