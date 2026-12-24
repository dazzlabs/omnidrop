//! `omnidrop` command-line client entrypoint.

mod cli;
mod exit_code;
mod help;
mod live;
mod session;

use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use clap::error::ErrorKind;
use omnidrop_core::{
    AutoAcceptPolicy, ConflictPolicy, CoreError, CoreResult, ErrorCode, ProtocolAdapterState,
    ProtocolKind, ReceiveSettings, RuntimeInstanceInfo, RuntimeOwnerKind, Transfer, TrustRecord,
};
use omnidrop_engine::HostedRuntime;
use omnidrop_protocol::{ControlMethod, ControlRequest, EventKind};
use omnidrop_storage::DataDirLayout;
use omnidrop_transport::probe_local_ipc;
use serde_json::{json, Map, Value};

use crate::cli::{
    Cli, Command, ConfigCommand, DaemonCommand, DeviceTrustArgs, JsonOutput, StatusArgs,
};
use crate::exit_code::CliExitCode;
use crate::session::{
    call_ipc, canonicalize_local_path, detach_and_close_ipc, probe_hosted_ipc, resolve_data_dir,
    resolve_explicit_ipc, wait_for_termination_signal, CliRuntime,
};

const DAEMON_STATUS_JSON_FIELDS: &[&str] = &[
    "owner_kind",
    "pid",
    "epoch",
    "started_at",
    "attached_clients",
    "ipc_endpoint",
];
const DAEMON_STOP_JSON_FIELDS: &[&str] = &["shutting_down", "owner_kind", "pid", "epoch"];
const STATUS_JSON_FIELDS: &[&str] = &[
    "mode",
    "owner_kind",
    "pid",
    "epoch",
    "started_at",
    "attached_clients",
    "ipc_endpoint",
    "device_id",
    "display_name",
    "device_kind",
    "key_fingerprint",
    "adapters",
    "online_devices",
    "active_transfers",
    "active_web_sessions",
];
pub(crate) const EVENT_JSON_FIELDS: &[&str] = &["epoch", "seq", "timestamp", "event", "payload"];
const CONFIG_JSON_FIELDS: &[&str] = &["key", "value"];
pub(crate) const TRUST_JSON_FIELDS: &[&str] = &[
    "device_id",
    "display_name_snapshot",
    "device_kind",
    "pinned_public_key",
    "key_fingerprint",
    "trust_level",
    "paired_via",
    "paired_at",
    "created_at",
    "updated_at",
    "last_verified_at",
];
pub(crate) const TRUST_REMOVE_JSON_FIELDS: &[&str] = &["device_id", "removed"];
pub(crate) const TRANSFER_JSON_FIELDS: &[&str] = &[
    "transfer_id",
    "direction",
    "state",
    "protocol",
    "target_protocol",
    "peer_device_id",
    "peer_display_name",
    "channel",
    "verification_code",
    "web_session_id",
    "conflict_policy_applied",
    "receive_directory_applied",
    "item_count",
    "total_bytes",
    "transferred_bytes",
    "error_code",
    "error_message",
    "expires_at",
    "created_at",
    "started_at",
    "finished_at",
    "items",
];
const TRANSFER_CLEAR_JSON_FIELDS: &[&str] = &["transfer_id", "deleted", "deleted_count"];
pub(crate) const DEVICE_JSON_FIELDS: &[&str] = &[
    "device_id",
    "display_name",
    "device_kind",
    "endpoints",
    "preferred_protocol",
    "supported_protocols",
    "address_hint",
    "public_key",
    "key_fingerprint",
    "trust_level",
    "available_channels",
    "is_online",
    "key_mismatch",
    "last_seen_at",
];
pub(crate) const PAIR_CREATE_JSON_FIELDS: &[&str] = &[
    "pairing_id",
    "qr_payload",
    "pairing_code",
    "lan_hint",
    "expires_at",
    "device_id",
    "trust_record",
];
pub(crate) const PAIR_JOIN_JSON_FIELDS: &[&str] = &[
    "pairing_id",
    "peer_device_id",
    "peer_display_name",
    "peer_key_fingerprint",
    "key_fingerprint",
    "sas_code",
    "expires_at",
    "peer_device",
    "device_id",
    "trust_record",
];
pub(crate) const PAIR_CONFIRM_JSON_FIELDS: &[&str] = &[
    "pairing_id",
    "status",
    "device_id",
    "display_name_snapshot",
    "device_kind",
    "pinned_public_key",
    "key_fingerprint",
    "trust_level",
    "paired_via",
    "paired_at",
    "sas_code",
];
pub(crate) const PAIR_REJECT_JSON_FIELDS: &[&str] = &["pairing_id", "status"];
pub(crate) const WEB_JSON_FIELDS: &[&str] = &[
    "session_id",
    "mode",
    "state",
    "channel",
    "access_url",
    "qr_payload",
    "pairing_code",
    "paired_guest_id",
    "paired_guest_label",
    "preset_transfer_id",
    "max_transfers",
    "created_at",
    "expires_at",
    "closed_at",
];

#[tokio::main]
async fn main() -> ExitCode {
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let is_tty = io::stdout().is_terminal();
    let stdin_is_tty = io::stdin().is_terminal();

    let cli = match Cli::try_parse_args(std::env::args_os()) {
        Ok(parsed) => parsed,
        Err(err) => {
            let kind = err.kind();
            let _ = err.print();
            return match kind {
                ErrorKind::DisplayHelp
                | ErrorKind::DisplayVersion
                | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
                    CliExitCode::Success.to_process_exit_code()
                }
                _ => CliExitCode::UsageError.to_process_exit_code(),
            };
        }
    };

    run_cli(&cli, is_tty, stdin_is_tty, None, &mut stdout, &mut stderr)
        .await
        .to_process_exit_code()
}

/// Executes a parsed [`Cli`] command, writing primary data to `stdout` and
/// diagnostics/errors to `stderr`.
pub(crate) async fn run_cli<WOut: Write, WErr: Write>(
    cli: &Cli,
    is_tty: bool,
    stdin_is_tty: bool,
    data_dir_override: Option<&Path>,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Err(err) = cli.validate() {
        let _ = writeln!(stderr, "{err}");
        return CliExitCode::UsageError;
    }

    let explicit_ipc = match resolve_explicit_ipc(cli.global.ipc.as_deref()) {
        Ok(path) => path,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let layout = match resolve_data_dir(data_dir_override) {
        Ok(layout) => layout,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let non_interactive = is_non_interactive(cli, is_tty);

    match &cli.command {
        // Branch B: Probe-only / Daemon lifecycle (NEVER spawns cli_ephemeral).
        Command::Daemon { command } => {
            handle_daemon(
                cli,
                command,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                stdout,
                stderr,
            )
            .await
        }

        // Branch C: Normal Attach-First Commands.
        Command::Status(args) => {
            handle_status(
                cli,
                args,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
        Command::Config { command } => {
            handle_config(
                cli,
                command,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                stdout,
                stderr,
            )
            .await
        }
        Command::Send(args) => {
            live::handle_send(
                cli,
                args,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                stdin_is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
        Command::Receive(args) => {
            live::handle_receive(
                cli,
                args,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
        Command::Device(args) => {
            live::handle_device(
                cli,
                args,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
        Command::Web(args) => {
            live::handle_web(
                cli,
                args,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
    }
}

fn is_non_interactive(cli: &Cli, is_tty: bool) -> bool {
    if cli.global.non_interactive || !is_tty {
        return true;
    }
    std::env::var("OMNIDROP_PROMPT_DISABLED")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

pub(crate) fn epoch_json_value(raw: &str) -> Value {
    match raw.trim().parse::<u64>() {
        Ok(n) => Value::Number(n.into()),
        Err(_) => Value::String(raw.to_string()),
    }
}

fn runtime_info_json(info: &RuntimeInstanceInfo) -> Value {
    json!({
        "owner_kind": info.owner_kind,
        "pid": info.pid,
        "epoch": epoch_json_value(&info.epoch),
        "started_at": info.started_at,
        "attached_clients": info.attached_clients,
        "ipc_endpoint": info.ipc_endpoint,
    })
}

// -----------------------------------------------------------------------------
// Branch B: Daemon lifecycle (never spawns cli_ephemeral)
// -----------------------------------------------------------------------------

async fn handle_daemon<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &DaemonCommand,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    match command {
        DaemonCommand::Start(_) => {
            let json_out = match cli.parse_json_output(DAEMON_STATUS_JSON_FIELDS) {
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return CliExitCode::UsageError;
                }
                Ok(j) => j,
            };

            // `daemon start` NEVER attaches; acquire exclusive `runtime.lock` directly.
            let runtime = match HostedRuntime::start(layout.clone(), RuntimeOwnerKind::Daemon).await
            {
                Ok(rt) => rt,
                Err(err) => return emit_core_error(cli, &err, stderr),
            };

            let _ = runtime
                .dispatch_local(ControlRequest::new(
                    "daemon-discovery-start",
                    ControlMethod::DiscoveryStart,
                    None,
                ))
                .await;

            let info = runtime.runtime_info();
            if let Some(ref json_out) = json_out {
                let payload = runtime_info_json(&info);
                let code = write_json_object(&payload, json_out, stdout, stderr);
                if code != CliExitCode::Success {
                    let _ = runtime.shutdown_drain().await;
                    return code;
                }
            } else if is_tty {
                let _ = writeln!(
                    stdout,
                    "OmniDrop daemon ready (pid {}, epoch {}, ipc {})",
                    info.pid, info.epoch, info.ipc_endpoint
                );
            } else {
                let _ = writeln!(
                    stdout,
                    "owner_kind\t{}\npid\t{}\nepoch\t{}\nipc_endpoint\t{}",
                    info.owner_kind, info.pid, info.epoch, info.ipc_endpoint
                );
            }
            let _ = stdout.flush();

            tokio::select! {
                _ = runtime.wait_for_shutdown() => {}
                _ = wait_for_termination_signal() => {}
            }

            if let Err(err) = runtime.shutdown_drain().await {
                return emit_core_error(cli, &err, stderr);
            }
            CliExitCode::Success
        }

        DaemonCommand::Status(_) => {
            let json_out = match cli.parse_json_output(DAEMON_STATUS_JSON_FIELDS) {
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return CliExitCode::UsageError;
                }
                Ok(j) => j,
            };

            let client = match probe_hosted_ipc(layout, explicit_ipc).await {
                Ok(c) => c,
                Err(err) => return emit_core_error(cli, &err, stderr),
            };

            let info_res = call_ipc(&client, ControlMethod::RuntimeInfo, None).await;
            detach_and_close_ipc(client).await;

            let info: RuntimeInstanceInfo = match info_res.and_then(deserialize_value) {
                Ok(info) => info,
                Err(err) => return emit_core_error(cli, &err, stderr),
            };

            if let Some(ref json_out) = json_out {
                let payload = runtime_info_json(&info);
                return write_json_object(&payload, json_out, stdout, stderr);
            }

            if is_tty {
                let _ = writeln!(stdout, "OmniDrop Runtime Active");
                let _ = writeln!(stdout, "  Owner:    {}", info.owner_kind);
                let _ = writeln!(stdout, "  PID:      {}", info.pid);
                let _ = writeln!(stdout, "  Epoch:    {}", info.epoch);
                let _ = writeln!(stdout, "  Started:  {}", info.started_at);
                let _ = writeln!(stdout, "  Clients:  {}", info.attached_clients);
                let _ = writeln!(stdout, "  IPC:      {}", info.ipc_endpoint);
            } else {
                let _ = writeln!(stdout, "owner_kind\t{}", info.owner_kind);
                let _ = writeln!(stdout, "pid\t{}", info.pid);
                let _ = writeln!(stdout, "epoch\t{}", info.epoch);
                let _ = writeln!(stdout, "started_at\t{}", info.started_at);
                let _ = writeln!(stdout, "attached_clients\t{}", info.attached_clients);
                let _ = writeln!(stdout, "ipc_endpoint\t{}", info.ipc_endpoint);
            }
            CliExitCode::Success
        }

        DaemonCommand::Stop(args) => {
            let json_out = match cli.parse_json_output(DAEMON_STOP_JSON_FIELDS) {
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return CliExitCode::UsageError;
                }
                Ok(j) => j,
            };

            let client = match probe_hosted_ipc(layout, explicit_ipc).await {
                Ok(c) => c,
                Err(err) => return emit_core_error(cli, &err, stderr),
            };

            let info = client.runtime_info().clone();
            let socket_path = explicit_ipc
                .map(Path::to_path_buf)
                .unwrap_or_else(|| layout.ipc_socket_path());

            let shutdown_res = call_ipc(
                &client,
                ControlMethod::RuntimeShutdown,
                Some(json!({ "force": args.force })),
            )
            .await;

            detach_and_close_ipc(client).await;

            match shutdown_res {
                Ok(_) => {
                    for _ in 0..200 {
                        let desc_gone =
                            explicit_ipc.is_some() || !layout.ipc_descriptor_path().exists();
                        let sock_gone = !probe_local_ipc(&socket_path).await;
                        if desc_gone && sock_gone {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }

                    let payload = json!({
                        "shutting_down": true,
                        "owner_kind": info.owner_kind,
                        "pid": info.pid,
                        "epoch": epoch_json_value(&info.epoch),
                    });
                    if let Some(ref json_out) = json_out {
                        write_json_object(&payload, json_out, stdout, stderr)
                    } else if is_tty {
                        let _ = writeln!(
                            stdout,
                            "OmniDrop daemon stopped (pid {}, epoch {})",
                            info.pid, info.epoch
                        );
                        CliExitCode::Success
                    } else {
                        let _ = writeln!(stdout, "shutting_down\ttrue");
                        CliExitCode::Success
                    }
                }
                Err(mut err) => {
                    if err.code == ErrorCode::InvalidStateTransition
                        && info.owner_kind == RuntimeOwnerKind::Daemon
                        && !args.force
                        && !err.message.contains("--force")
                    {
                        err.message = format!(
                            "{}; pass `-f/--force` to abort active transfers/sessions and stop the daemon",
                            err.message
                        );
                    }
                    emit_core_error(cli, &err, stderr)
                }
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Branch C: Status (summary, --history, --cancel, --clear, --watch)
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn handle_status<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &StatusArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if args.watch {
        return handle_status_watch(cli, layout, explicit_ipc, stdout, stderr).await;
    }

    if args.history {
        return handle_status_history(cli, args, layout, explicit_ipc, is_tty, stdout, stderr)
            .await;
    }

    if let Some(ref transfer_id) = args.cancel {
        return handle_status_cancel(
            cli,
            transfer_id,
            layout,
            explicit_ipc,
            is_tty,
            stdout,
            stderr,
        )
        .await;
    }

    if let Some(ref transfer_id) = args.retry {
        return handle_status_retry(
            cli,
            transfer_id,
            args.include_completed,
            layout,
            explicit_ipc,
            is_tty,
            stdout,
            stderr,
        )
        .await;
    }

    if args.clear {
        return handle_status_clear(
            cli,
            args.force,
            layout,
            explicit_ipc,
            is_tty,
            non_interactive,
            stdout,
            stderr,
        )
        .await;
    }

    let json_out = match cli.parse_json_output(STATUS_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    struct StatusSnapshot {
        info: RuntimeInstanceInfo,
        identity: Value,
        adapters: Vec<ProtocolAdapterState>,
        online_devices: usize,
        active_list: Vec<Transfer>,
        active_web_sessions: usize,
    }

    let mode = runtime.mode_str();
    let result: CoreResult<StatusSnapshot> = async {
        let info: RuntimeInstanceInfo =
            deserialize_value(runtime.call(ControlMethod::RuntimeInfo, None).await?)?;
        let identity = runtime.call(ControlMethod::IdentityGet, None).await?;
        let adapters: Vec<ProtocolAdapterState> =
            deserialize_value(runtime.call(ControlMethod::AdapterList, None).await?)?;
        let devices = runtime
            .call(ControlMethod::DiscoveryListDevices, Some(json!({})))
            .await?;
        let online_devices = devices.as_array().map_or(0, Vec::len);

        let transfers_val = runtime
            .call(ControlMethod::TransferList, Some(json!({})))
            .await?;
        let active_list: Vec<Transfer> = transfers_val["transfers"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| serde_json::from_value::<Transfer>(v.clone()).ok())
                    .filter(|tr| !tr.state.is_terminal())
                    .collect()
            })
            .unwrap_or_default();

        let web_sessions = runtime
            .call(ControlMethod::WebSessionList, Some(json!({})))
            .await?;
        let active_web_sessions = web_sessions.as_array().map_or(0, Vec::len);

        Ok(StatusSnapshot {
            info,
            identity,
            adapters,
            online_devices,
            active_list,
            active_web_sessions,
        })
    }
    .await;

    let _ = runtime.finish().await;

    let StatusSnapshot {
        info,
        identity,
        adapters,
        online_devices,
        active_list,
        active_web_sessions,
    } = match result {
        Ok(data) => data,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let active_transfers = active_list.len();
    let device_id = identity["device_id"].as_str().unwrap_or("");
    let display_name = identity["display_name"].as_str().unwrap_or("");
    let device_kind = identity["device_kind"].as_str().unwrap_or("");
    let key_fingerprint = identity["key_fingerprint"].as_str().unwrap_or("");

    let payload = json!({
        "mode": mode,
        "owner_kind": info.owner_kind,
        "pid": info.pid,
        "epoch": epoch_json_value(&info.epoch),
        "started_at": info.started_at,
        "attached_clients": info.attached_clients,
        "ipc_endpoint": info.ipc_endpoint,
        "device_id": device_id,
        "display_name": display_name,
        "device_kind": device_kind,
        "key_fingerprint": key_fingerprint,
        "adapters": adapters,
        "online_devices": online_devices,
        "active_transfers": active_transfers,
        "active_web_sessions": active_web_sessions,
    });

    if let Some(ref json_out) = json_out {
        return write_json_object(&payload, json_out, stdout, stderr);
    }

    let enabled_adapters: Vec<&str> = adapters
        .iter()
        .filter(|a| a.enabled)
        .map(|a| a.protocol.as_str())
        .collect();
    let adapters_summary = if enabled_adapters.is_empty() {
        "none".to_string()
    } else {
        enabled_adapters.join(", ")
    };

    if is_tty {
        let _ = writeln!(stdout, "OmniDrop Status");
        let _ = writeln!(
            stdout,
            "  Runtime:   {mode} ({}, pid {}, epoch {})",
            info.owner_kind, info.pid, info.epoch
        );
        let _ = writeln!(
            stdout,
            "  Identity:  {display_name} ({device_kind}) [{key_fingerprint}]"
        );
        let _ = writeln!(
            stdout,
            "  Adapters:  {adapters_summary} ({}/{} enabled)",
            enabled_adapters.len(),
            adapters.len()
        );
        let _ = writeln!(stdout, "  Devices:   {online_devices} online");
        let _ = writeln!(stdout, "  Transfers: {active_transfers} active");
        let _ = writeln!(stdout, "  Web:       {active_web_sessions} active");
        if !active_list.is_empty() {
            let _ = writeln!(stdout);
            write_transfer_list(&active_list, true, stdout);
        }
    } else {
        let _ = writeln!(stdout, "mode\t{mode}");
        let _ = writeln!(stdout, "owner_kind\t{}", info.owner_kind);
        let _ = writeln!(stdout, "pid\t{}", info.pid);
        let _ = writeln!(stdout, "epoch\t{}", info.epoch);
        let _ = writeln!(stdout, "attached_clients\t{}", info.attached_clients);
        let _ = writeln!(stdout, "ipc_endpoint\t{}", info.ipc_endpoint);
        let _ = writeln!(stdout, "device_id\t{device_id}");
        let _ = writeln!(stdout, "display_name\t{display_name}");
        let _ = writeln!(stdout, "adapters\t{}", enabled_adapters.join(","));
        let _ = writeln!(stdout, "online_devices\t{online_devices}");
        let _ = writeln!(stdout, "active_transfers\t{active_transfers}");
        let _ = writeln!(stdout, "active_web_sessions\t{active_web_sessions}");
    }
    CliExitCode::Success
}

async fn handle_status_history<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &StatusArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let json_out = match cli.parse_json_output(TRANSFER_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let mut params = Map::new();
    if let Some(limit) = args.limit {
        params.insert("limit".into(), json!(limit));
    }

    let exit_code = match runtime
        .call(ControlMethod::TransferList, Some(Value::Object(params)))
        .await
    {
        Ok(val) => {
            let items = val["transfers"].as_array().cloned().unwrap_or_default();
            if let Some(ref json_out) = json_out {
                let mut enriched = Vec::with_capacity(items.len());
                for item in items {
                    if let Some(tid) = item["transfer_id"].as_str() {
                        match runtime
                            .call(
                                ControlMethod::TransferGet,
                                Some(json!({ "transfer_id": tid })),
                            )
                            .await
                        {
                            Ok(full) => enriched.push(full),
                            Err(_) => enriched.push(item),
                        }
                    } else {
                        enriched.push(item);
                    }
                }
                write_json_array(&enriched, json_out, stdout, stderr)
            } else {
                let transfers: Vec<Transfer> = items
                    .into_iter()
                    .filter_map(|v| serde_json::from_value(v).ok())
                    .collect();
                write_transfer_list(&transfers, is_tty, stdout);
                CliExitCode::Success
            }
        }
        Err(err) => emit_core_error(cli, &err, stderr),
    };

    let _ = runtime.finish().await;
    exit_code
}

async fn handle_status_cancel<WOut: Write, WErr: Write>(
    cli: &Cli,
    transfer_id: &str,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let json_out = match cli.parse_json_output(TRANSFER_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let exit_code = match runtime
        .call(
            ControlMethod::TransferCancel,
            Some(json!({ "transfer_id": transfer_id })),
        )
        .await
    {
        Ok(val) => {
            if let Some(ref json_out) = json_out {
                write_json_object(&val, json_out, stdout, stderr)
            } else if is_tty {
                let _ = writeln!(
                    stdout,
                    "Cancelled transfer {} ({})",
                    val["transfer_id"].as_str().unwrap_or(transfer_id),
                    val["state"].as_str().unwrap_or("cancelled")
                );
                CliExitCode::Success
            } else {
                let _ = writeln!(
                    stdout,
                    "{}\t{}",
                    val["transfer_id"].as_str().unwrap_or(transfer_id),
                    val["state"].as_str().unwrap_or("cancelled")
                );
                CliExitCode::Success
            }
        }
        Err(err) => emit_core_error(cli, &err, stderr),
    };

    let _ = runtime.finish().await;
    exit_code
}

#[allow(clippy::too_many_arguments)]
async fn handle_status_retry<WOut: Write, WErr: Write>(
    cli: &Cli,
    transfer_id: &str,
    include_completed: bool,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    _is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let json_out = match cli.parse_json_output(TRANSFER_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let params = json!({
        "transfer_id": transfer_id.trim(),
        "include_completed": include_completed,
        "detach_on_disconnect": runtime.is_attached(),
    });
    let exit_code = match runtime
        .call(ControlMethod::TransferRetry, Some(params))
        .await
    {
        Ok(val) => {
            if let Some(ref json_out) = json_out {
                write_json_object(&val, json_out, stdout, stderr)
            } else {
                let new_id = val["transfer_id"].as_str().unwrap_or(transfer_id);
                let state = val["state"].as_str().unwrap_or("offering");
                let count = val["item_count"].as_u64().unwrap_or(0);
                let _ = writeln!(
                    stdout,
                    "Retried transfer {transfer_id} -> {new_id} ({state}, {count} item(s))"
                );
                CliExitCode::Success
            }
        }
        Err(err) => emit_core_error(cli, &err, stderr),
    };

    let _ = runtime.finish().await;
    exit_code
}

#[allow(clippy::too_many_arguments)]
async fn handle_status_clear<WOut: Write, WErr: Write>(
    cli: &Cli,
    force: bool,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let json_out = match cli.parse_json_output(TRANSFER_CLEAR_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    if !force {
        if non_interactive {
            let err = CoreError::new(
                ErrorCode::InvalidArgument,
                "`status --clear` deletes completed transfer history (saved files are kept); pass `-f/--force` in non-interactive mode",
            );
            return emit_core_error(cli, &err, stderr);
        }
        if !live::prompt_simple_yes_no(
            "Clear completed transfer history (saved files are kept)? [y/N] ",
            stderr,
        )
        .await
        {
            return CliExitCode::Cancelled;
        }
    }

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let exit_code = match runtime
        .call(ControlMethod::TransferClearHistory, Some(json!({})))
        .await
    {
        Ok(val) => {
            if let Some(ref json_out) = json_out {
                write_json_object(&val, json_out, stdout, stderr)
            } else {
                let count = val["deleted_count"].as_u64().unwrap_or(0);
                if is_tty {
                    let _ = writeln!(stdout, "Cleared {count} completed transfer record(s).");
                } else {
                    let _ = writeln!(stdout, "deleted_count\t{count}");
                }
                CliExitCode::Success
            }
        }
        Err(err) => emit_core_error(cli, &err, stderr),
    };

    let _ = runtime.finish().await;
    exit_code
}

async fn handle_status_watch<WOut: Write, WErr: Write>(
    cli: &Cli,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let json_out = match cli.parse_json_output(EVENT_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    let mut runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if let Err(err) = runtime.subscribe_events(false).await {
        let _ = runtime.finish().await;
        return emit_core_error(cli, &err, stderr);
    }

    let exit_code = loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                break CliExitCode::Cancelled;
            }
            maybe_ev = runtime.recv_event() => {
                match maybe_ev {
                    Some(ev) => {
                        let is_shutdown = ev.event == EventKind::RuntimeError
                            && ev.payload["error_code"] == "RUNTIME_OWNER_SHUTTING_DOWN";
                        if let Some(ref json_out) = json_out {
                            let ev_val = json!({
                                "epoch": epoch_json_value(&ev.epoch),
                                "seq": ev.seq,
                                "timestamp": ev.timestamp,
                                "event": ev.event,
                                "payload": ev.payload,
                            });
                            let _ = write_ndjson_line(&ev_val, json_out, stdout, stderr);
                        } else {
                            let _ = writeln!(
                                stdout,
                                "{}\t{}\t{}\t{}",
                                ev.epoch, ev.seq, ev.timestamp, ev.event
                            );
                            let _ = stdout.flush();
                        }
                        if is_shutdown {
                            let _ = writeln!(stderr, "Local OmniDrop runtime host is shutting down.");
                            break CliExitCode::RuntimeError;
                        }
                    }
                    None => {
                        let _ = writeln!(stderr, "Local OmniDrop runtime IPC stream closed.");
                        break CliExitCode::RuntimeError;
                    }
                }
            }
        }
    };

    let _ = runtime.finish().await;
    exit_code
}

// -----------------------------------------------------------------------------
// Branch C: Config (identity, receive settings, and protocol controls)
// -----------------------------------------------------------------------------

async fn handle_config<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &ConfigCommand,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let json_out = match cli.parse_json_output(CONFIG_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let exit_code = match command {
        ConfigCommand::List(_) => match fetch_config_entries(&runtime).await {
            Ok(entries) => {
                if let Some(ref json_out) = json_out {
                    let items: Vec<Value> = entries
                        .iter()
                        .map(|(k, v)| json!({ "key": k, "value": v }))
                        .collect();
                    write_json_array(&items, json_out, stdout, stderr)
                } else if is_tty {
                    let _ = writeln!(stdout, "{:<28} VALUE", "KEY");
                    for (k, v) in &entries {
                        let _ = writeln!(stdout, "{k:<28} {}", format_config_scalar(v));
                    }
                    CliExitCode::Success
                } else {
                    for (k, v) in &entries {
                        let _ = writeln!(stdout, "{k}\t{}", format_config_scalar(v));
                    }
                    CliExitCode::Success
                }
            }
            Err(err) => emit_core_error(cli, &err, stderr),
        },

        ConfigCommand::Get(args) => {
            let canonical_key = normalize_config_key(&args.key);
            if is_write_only_pin_key(&canonical_key) {
                let err = CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "configuration key `{}` is write-only and cannot be read (check `pin_configured` instead)",
                        args.key
                    ),
                );
                let _ = runtime.finish().await;
                return emit_core_error(cli, &err, stderr);
            }

            match fetch_config_entries(&runtime).await {
                Ok(entries) => {
                    if let Some((_, value)) = entries.iter().find(|(k, _)| k == &canonical_key) {
                        if let Some(ref json_out) = json_out {
                            let obj = json!({ "key": canonical_key, "value": value });
                            write_json_object(&obj, json_out, stdout, stderr)
                        } else {
                            let _ = writeln!(stdout, "{}", format_config_scalar(value));
                            CliExitCode::Success
                        }
                    } else {
                        let err = CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!("unknown configuration key `{}`", args.key),
                        );
                        emit_core_error(cli, &err, stderr)
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }

        ConfigCommand::Set(args) => match execute_config_set(&runtime, args).await {
            Ok((key_out, value_out)) => {
                if let Some(ref json_out) = json_out {
                    let obj = json!({ "key": key_out, "value": value_out });
                    write_json_object(&obj, json_out, stdout, stderr)
                } else {
                    let _ = writeln!(stdout, "{key_out}\t{}", format_config_scalar(&value_out));
                    CliExitCode::Success
                }
            }
            Err(err) => emit_core_error(cli, &err, stderr),
        },
    };

    let _ = runtime.finish().await;
    exit_code
}

async fn fetch_config_entries(runtime: &CliRuntime) -> CoreResult<Vec<(String, Value)>> {
    let identity = runtime.call(ControlMethod::IdentityGet, None).await?;
    let settings: ReceiveSettings =
        deserialize_value(runtime.call(ControlMethod::SettingsGet, None).await?)?;
    let adapters: Vec<ProtocolAdapterState> =
        deserialize_value(runtime.call(ControlMethod::AdapterList, None).await?)?;

    // Build safe configuration list (never exposes private_key_ref, PINs, or hashes).
    let mut entries: Vec<(String, Value)> = vec![
        (
            "display_name".into(),
            Value::String(
                identity["display_name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            ),
        ),
        (
            "auto_accept_policy".into(),
            Value::String(settings.auto_accept_policy.as_str().into()),
        ),
        (
            "conflict_policy".into(),
            Value::String(settings.conflict_policy.as_str().into()),
        ),
        (
            "receive_directory".into(),
            Value::String(settings.receive_directory),
        ),
        ("discoverable".into(), Value::Bool(settings.discoverable)),
        (
            "allow_encrypted_relay".into(),
            Value::Bool(settings.allow_encrypted_relay),
        ),
        (
            "relay_endpoint".into(),
            settings
                .relay_endpoint
                .map(Value::String)
                .unwrap_or(Value::Null),
        ),
        (
            "allow_web_sessions".into(),
            Value::Bool(settings.allow_web_sessions),
        ),
        (
            "offer_timeout_seconds".into(),
            Value::Number(settings.offer_timeout_seconds.into()),
        ),
        (
            "max_auto_accept_bytes".into(),
            settings
                .max_auto_accept_bytes
                .map(|n| Value::Number(n.into()))
                .unwrap_or(Value::Null),
        ),
        (
            "keep_history_limit".into(),
            Value::Number(settings.keep_history_limit.into()),
        ),
        (
            "auto_save_media_to_gallery".into(),
            Value::Bool(settings.auto_save_media_to_gallery),
        ),
        (
            "auto_copy_trusted_clipboard_snapshot".into(),
            Value::Bool(settings.auto_copy_trusted_clipboard_snapshot),
        ),
    ];

    for cfg in &settings.protocol_configs {
        let p = cfg.protocol.as_str();
        let live_enabled = adapters
            .iter()
            .find(|a| a.protocol == cfg.protocol)
            .map(|a| a.enabled)
            .unwrap_or(cfg.enabled);
        entries.push((format!("{p}.enabled"), Value::Bool(live_enabled)));
        entries.push((format!("{p}.require_pin"), Value::Bool(cfg.require_pin)));
        entries.push((
            format!("{p}.pin_configured"),
            Value::Bool(cfg.pin_configured),
        ));
    }
    Ok(entries)
}

fn format_config_scalar(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Normalizes `<protocol>.<field>` and legacy `protocol.<protocol>.<field>`
/// into canonical `<protocol>.<field>`.
fn normalize_config_key(raw: &str) -> String {
    let key = raw.trim();
    let candidate = key.strip_prefix("protocol.").unwrap_or(key);
    if let Some((proto_part, field)) = candidate.split_once('.') {
        if let Some(proto) = parse_protocol_key(proto_part) {
            return format!("{}.{field}", proto.as_str());
        }
    }
    key.to_string()
}

pub(crate) fn parse_protocol_key(raw: &str) -> Option<ProtocolKind> {
    match raw {
        "omnidrop" => Some(ProtocolKind::Omnidrop),
        "localsend" => Some(ProtocolKind::Localsend),
        "quick_share" | "quick-share" => Some(ProtocolKind::QuickShare),
        "airdrop" => Some(ProtocolKind::Airdrop),
        _ => None,
    }
}

fn is_write_only_pin_key(canonical_key: &str) -> bool {
    canonical_key
        .split_once('.')
        .is_some_and(|(proto, field)| parse_protocol_key(proto).is_some() && field == "pin")
}

async fn execute_config_set(
    runtime: &CliRuntime,
    args: &crate::cli::ConfigSetArgs,
) -> CoreResult<(String, Value)> {
    let canonical = normalize_config_key(&args.key);

    if args.pin_stdin && !is_write_only_pin_key(&canonical) {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "`--pin-stdin` is only supported for protocol PIN keys (got `{}`)",
                args.key
            ),
        ));
    }

    match canonical.as_str() {
        "display_name" => {
            reject_unset(args)?;
            let val = require_config_value(args)?;
            let updated = runtime
                .call(
                    ControlMethod::IdentityUpdateDisplayName,
                    Some(json!({ "display_name": val })),
                )
                .await?;
            Ok(("display_name".into(), updated["display_name"].clone()))
        }
        "receive_directory" => {
            reject_unset(args)?;
            let raw = require_config_value(args)?;
            let canonical_dir = canonicalize_local_path(raw)?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "receive_directory": canonical_dir })),
                )
                .await?;
            Ok((
                "receive_directory".into(),
                updated["receive_directory"].clone(),
            ))
        }
        "auto_accept_policy" => {
            reject_unset(args)?;
            let policy = match require_config_value(args)?.trim() {
                "always_ask" | "always-ask" => AutoAcceptPolicy::AlwaysAsk,
                "trusted_only" | "trusted-only" => AutoAcceptPolicy::TrustedOnly,
                "never_receive" | "never-receive" => AutoAcceptPolicy::NeverReceive,
                other => {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!(
                            "invalid auto_accept_policy `{other}` (expected `always_ask`, `trusted_only`, or `never_receive`)"
                        ),
                    ));
                }
            };
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "auto_accept_policy": policy })),
                )
                .await?;
            Ok((
                "auto_accept_policy".into(),
                updated["auto_accept_policy"].clone(),
            ))
        }
        "conflict_policy" => {
            reject_unset(args)?;
            let policy = match require_config_value(args)?.trim() {
                "auto_rename" | "auto-rename" => ConflictPolicy::AutoRename,
                "overwrite" => ConflictPolicy::Overwrite,
                "skip" => ConflictPolicy::Skip,
                other => {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!(
                            "invalid conflict_policy `{other}` (expected `auto_rename`, `overwrite`, or `skip`)"
                        ),
                    ));
                }
            };
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "conflict_policy": policy })),
                )
                .await?;
            Ok(("conflict_policy".into(), updated["conflict_policy"].clone()))
        }
        "discoverable" => {
            reject_unset(args)?;
            let b = parse_bool_arg("discoverable", require_config_value(args)?)?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "discoverable": b })),
                )
                .await?;
            Ok(("discoverable".into(), updated["discoverable"].clone()))
        }
        "auto_save_media_to_gallery" => {
            reject_unset(args)?;
            let b = parse_bool_arg("auto_save_media_to_gallery", require_config_value(args)?)?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "auto_save_media_to_gallery": b })),
                )
                .await?;
            Ok((
                "auto_save_media_to_gallery".into(),
                updated["auto_save_media_to_gallery"].clone(),
            ))
        }
        "auto_copy_trusted_clipboard_snapshot" => {
            reject_unset(args)?;
            let b = parse_bool_arg(
                "auto_copy_trusted_clipboard_snapshot",
                require_config_value(args)?,
            )?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "auto_copy_trusted_clipboard_snapshot": b })),
                )
                .await?;
            Ok((
                "auto_copy_trusted_clipboard_snapshot".into(),
                updated["auto_copy_trusted_clipboard_snapshot"].clone(),
            ))
        }
        "allow_encrypted_relay" => {
            reject_unset(args)?;
            let b = parse_bool_arg("allow_encrypted_relay", require_config_value(args)?)?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "allow_encrypted_relay": b })),
                )
                .await?;
            Ok((
                "allow_encrypted_relay".into(),
                updated["allow_encrypted_relay"].clone(),
            ))
        }
        "relay_endpoint" => {
            let param = if args.unset {
                Value::Null
            } else {
                Value::String(require_config_value(args)?.to_string())
            };
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "relay_endpoint": param })),
                )
                .await?;
            Ok((
                "relay_endpoint".into(),
                updated
                    .get("relay_endpoint")
                    .cloned()
                    .unwrap_or(Value::Null),
            ))
        }
        "allow_web_sessions" => {
            reject_unset(args)?;
            let b = parse_bool_arg("allow_web_sessions", require_config_value(args)?)?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "allow_web_sessions": b })),
                )
                .await?;
            Ok((
                "allow_web_sessions".into(),
                updated["allow_web_sessions"].clone(),
            ))
        }
        "offer_timeout_seconds" => {
            reject_unset(args)?;
            let n = parse_u32_arg("offer_timeout_seconds", require_config_value(args)?)?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "offer_timeout_seconds": n })),
                )
                .await?;
            Ok((
                "offer_timeout_seconds".into(),
                updated["offer_timeout_seconds"].clone(),
            ))
        }
        "max_auto_accept_bytes" => {
            let param = if args.unset {
                Value::Null
            } else {
                let n = parse_u64_arg("max_auto_accept_bytes", require_config_value(args)?)?;
                Value::Number(n.into())
            };
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "max_auto_accept_bytes": param })),
                )
                .await?;
            Ok((
                "max_auto_accept_bytes".into(),
                updated
                    .get("max_auto_accept_bytes")
                    .cloned()
                    .unwrap_or(Value::Null),
            ))
        }
        "keep_history_limit" => {
            reject_unset(args)?;
            let n = parse_u32_arg("keep_history_limit", require_config_value(args)?)?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({ "keep_history_limit": n })),
                )
                .await?;
            Ok((
                "keep_history_limit".into(),
                updated["keep_history_limit"].clone(),
            ))
        }
        other => {
            if let Some((proto_str, field)) = other.split_once('.') {
                if let Some(protocol) = parse_protocol_key(proto_str) {
                    return execute_protocol_config_set(runtime, protocol, field, args).await;
                }
            }
            Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("unknown configuration key `{}`", args.key),
            ))
        }
    }
}

async fn execute_protocol_config_set(
    runtime: &CliRuntime,
    protocol: ProtocolKind,
    field: &str,
    args: &crate::cli::ConfigSetArgs,
) -> CoreResult<(String, Value)> {
    let p = protocol.as_str();
    match field {
        "enabled" => {
            reject_unset(args)?;
            let b = parse_bool_arg(&args.key, require_config_value(args)?)?;
            let updated = runtime
                .call(
                    ControlMethod::AdapterSetEnabled,
                    Some(json!({ "protocol": protocol, "enabled": b })),
                )
                .await?;
            let val = updated.get("enabled").cloned().unwrap_or(Value::Bool(b));
            Ok((format!("{p}.enabled"), val))
        }
        "require_pin" => {
            reject_unset(args)?;
            let b = parse_bool_arg(&args.key, require_config_value(args)?)?;
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({
                        "protocol_configs": [{ "protocol": protocol, "require_pin": b }]
                    })),
                )
                .await?;
            let val = find_proto_cfg_field(&updated, protocol, "require_pin");
            Ok((format!("{p}.require_pin"), val))
        }
        "pin" => {
            let pin_val = if args.unset {
                String::new()
            } else if args.pin_stdin {
                read_pin_from_stdin()?
            } else {
                let raw = require_config_value(args)?;
                if raw.trim().is_empty() {
                    return Err(CoreError::new(
                        ErrorCode::InvalidArgument,
                        "PIN value must not be empty (pass `--unset` to clear a configured PIN)",
                    ));
                }
                raw.to_string()
            };
            let updated = runtime
                .call(
                    ControlMethod::SettingsUpdate,
                    Some(json!({
                        "protocol_configs": [{ "protocol": protocol, "pin": pin_val }]
                    })),
                )
                .await?;
            // Never echo raw PIN; report only `pin_configured`.
            let configured = find_proto_cfg_field(&updated, protocol, "pin_configured");
            Ok((format!("{p}.pin_configured"), configured))
        }
        "pin_configured" => Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!("`{}` is read-only; set `{p}.pin` instead", args.key),
        )),
        _ => Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!("unknown configuration key `{}`", args.key),
        )),
    }
}

fn find_proto_cfg_field(settings: &Value, protocol: ProtocolKind, field: &str) -> Value {
    settings["protocol_configs"]
        .as_array()
        .and_then(|arr| arr.iter().find(|c| c["protocol"] == protocol.as_str()))
        .and_then(|c| c.get(field))
        .cloned()
        .unwrap_or(Value::Null)
}

fn reject_unset(args: &crate::cli::ConfigSetArgs) -> CoreResult<()> {
    if args.unset {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "`--unset` is not supported for configuration key `{}`",
                args.key
            ),
        ));
    }
    Ok(())
}

fn require_config_value(args: &crate::cli::ConfigSetArgs) -> CoreResult<&str> {
    args.value.as_deref().ok_or_else(|| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("missing `<value>` for configuration key `{}`", args.key),
        )
    })
}

fn parse_bool_arg(key: &str, raw: &str) -> CoreResult<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Ok(true),
        "false" | "0" | "no" => Ok(false),
        other => Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid boolean value `{other}` for `{key}` (expected `true` or `false`)"),
        )),
    }
}

fn parse_u32_arg(key: &str, raw: &str) -> CoreResult<u32> {
    raw.trim().parse::<u32>().map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid unsigned integer value `{raw}` for `{key}`"),
        )
    })
}

fn parse_u64_arg(key: &str, raw: &str) -> CoreResult<u64> {
    raw.trim().parse::<u64>().map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid unsigned integer value `{raw}` for `{key}`"),
        )
    })
}

pub(crate) fn read_pin_from_stdin() -> CoreResult<String> {
    let mut buf = Vec::new();
    io::stdin().read_to_end(&mut buf).map_err(|err| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!("failed to read PIN from stdin: {err}"),
        )
    })?;
    let text = String::from_utf8(buf).map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            "PIN read from stdin must be valid UTF-8",
        )
    })?;
    let pin = text.trim_end_matches(&['\r', '\n'][..]).to_string();
    if pin.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "PIN read from stdin must not be empty",
        ));
    }
    Ok(pin)
}

// -----------------------------------------------------------------------------
// Device Trust helper (`omnidrop device trust [device-id]`)
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_device_trust<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &DeviceTrustArgs,
    runtime: &CliRuntime,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let allowed_fields = if args.remove {
        TRUST_REMOVE_JSON_FIELDS
    } else {
        TRUST_JSON_FIELDS
    };
    let json_out = match cli.parse_json_output(allowed_fields) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    let Some(ref device_id) = args.device_id else {
        // List all trust records.
        let mut params = Map::new();
        if let Some(level) = args.level {
            let lvl: omnidrop_core::TrustLevel = level.into();
            params.insert("trust_level".into(), json!(lvl));
        }
        return match runtime
            .call(ControlMethod::TrustList, Some(Value::Object(params)))
            .await
            .and_then(deserialize_value::<Vec<TrustRecord>>)
        {
            Ok(records) => {
                if let Some(ref json_out) = json_out {
                    let items: Vec<Value> = records
                        .iter()
                        .filter_map(|r| serde_json::to_value(r).ok())
                        .collect();
                    write_json_array(&items, json_out, stdout, stderr)
                } else if is_tty {
                    if records.is_empty() {
                        let _ = writeln!(stdout, "No trust records.");
                    } else {
                        let _ = writeln!(
                            stdout,
                            "{:<36} {:<20} {:<10} FINGERPRINT",
                            "DEVICE_ID", "NAME", "LEVEL"
                        );
                        for r in &records {
                            let fp = r.key_fingerprint.as_deref().unwrap_or("-");
                            let _ = writeln!(
                                stdout,
                                "{:<36} {:<20} {:<10} {}",
                                r.device_id, r.display_name_snapshot, r.trust_level, fp
                            );
                        }
                    }
                    CliExitCode::Success
                } else {
                    for r in &records {
                        let fp = r.key_fingerprint.as_deref().unwrap_or("");
                        let _ = writeln!(
                            stdout,
                            "{}\t{}\t{}\t{}",
                            r.device_id, r.display_name_snapshot, r.trust_level, fp
                        );
                    }
                    CliExitCode::Success
                }
            }
            Err(err) => emit_core_error(cli, &err, stderr),
        };
    };

    if args.remove {
        return match runtime
            .call(
                ControlMethod::TrustRemove,
                Some(json!({ "device_id": device_id })),
            )
            .await
        {
            Ok(val) => {
                if let Some(ref json_out) = json_out {
                    write_json_object(&val, json_out, stdout, stderr)
                } else if is_tty {
                    let _ = writeln!(
                        stdout,
                        "Removed trust record for {}.",
                        val["device_id"].as_str().unwrap_or(device_id)
                    );
                    CliExitCode::Success
                } else {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}",
                        val["device_id"].as_str().unwrap_or(device_id),
                        val["removed"].as_bool().unwrap_or(false)
                    );
                    CliExitCode::Success
                }
            }
            Err(err) => emit_core_error(cli, &err, stderr),
        };
    }

    if args.reset_key_pinning && non_interactive && !args.yes {
        let err = CoreError::new(
            ErrorCode::InvalidArgument,
            "`device trust --reset-key-pinning` requires `-y/--yes` in non-interactive mode",
        );
        return emit_core_error(cli, &err, stderr);
    }

    let target_level = if args.block {
        omnidrop_core::TrustLevel::Blocked
    } else if args.untrust {
        omnidrop_core::TrustLevel::Untrusted
    } else {
        omnidrop_core::TrustLevel::Trusted
    };

    let mut params = json!({
        "device_id": device_id,
        "trust_level": target_level,
    });
    if args.reset_key_pinning {
        params["reset_key_pinning"] = json!(true);
        if let Some(ref pk) = args.expected_public_key {
            params["expected_public_key"] = json!(pk);
        }
    }

    match runtime
        .call(ControlMethod::TrustSetLevel, Some(params))
        .await
    {
        Ok(val) => {
            if let Some(ref json_out) = json_out {
                write_json_object(&val, json_out, stdout, stderr)
            } else if is_tty {
                let _ = writeln!(
                    stdout,
                    "Device {} is now {}.",
                    val["device_id"].as_str().unwrap_or(device_id),
                    val["trust_level"].as_str().unwrap_or("")
                );
                CliExitCode::Success
            } else {
                let _ = writeln!(
                    stdout,
                    "{}\t{}",
                    val["device_id"].as_str().unwrap_or(device_id),
                    val["trust_level"].as_str().unwrap_or("")
                );
                CliExitCode::Success
            }
        }
        Err(err) => emit_core_error(cli, &err, stderr),
    }
}

fn write_transfer_list<WOut: Write>(transfers: &[Transfer], is_tty: bool, stdout: &mut WOut) {
    if is_tty {
        if transfers.is_empty() {
            let _ = writeln!(stdout, "No transfers.");
            return;
        }
        let _ = writeln!(
            stdout,
            "{:<36} {:<9} {:<18} {:<11} {:<6} BYTES",
            "TRANSFER_ID", "DIR", "STATE", "PROTOCOL", "ITEMS"
        );
        for tr in transfers {
            let proto = tr.protocol.map(|p| p.as_str()).unwrap_or("-");
            let _ = writeln!(
                stdout,
                "{:<36} {:<9} {:<18} {:<11} {:<6} {}",
                tr.transfer_id, tr.direction, tr.state, proto, tr.item_count, tr.total_bytes
            );
        }
    } else {
        for tr in transfers {
            let proto = tr.protocol.map(|p| p.as_str()).unwrap_or("");
            let peer = tr.peer_display_name.as_deref().unwrap_or("");
            let err = tr.error_code.map(|e| e.as_str()).unwrap_or("");
            let _ = writeln!(
                stdout,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                tr.transfer_id,
                tr.direction,
                tr.state,
                proto,
                peer,
                tr.item_count,
                tr.total_bytes,
                err
            );
        }
    }
}

// -----------------------------------------------------------------------------
// Formatting & error helpers
// -----------------------------------------------------------------------------

fn deserialize_value<T: serde::de::DeserializeOwned>(value: Value) -> CoreResult<T> {
    serde_json::from_value(value).map_err(|err| {
        CoreError::new(
            ErrorCode::InternalError,
            format!("failed to decode control response payload: {err}"),
        )
    })
}

pub(crate) fn project_object(value: &Value, json_out: &JsonOutput) -> Value {
    let mut out = Map::new();
    if let Some(obj) = value.as_object() {
        match json_out {
            JsonOutput::Full(allowed) => {
                for field in allowed {
                    if let Some(val) = obj.get(field) {
                        out.insert(field.clone(), val.clone());
                    }
                }
            }
            JsonOutput::Fields(fields) => {
                for field in fields {
                    if let Some(val) = obj.get(field) {
                        out.insert(field.clone(), val.clone());
                    } else {
                        out.insert(field.clone(), Value::Null);
                    }
                }
            }
        }
    }
    Value::Object(out)
}

pub(crate) fn write_json_object<WOut: Write, WErr: Write>(
    value: &Value,
    json_out: &JsonOutput,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let projected = project_object(value, json_out);
    match serde_json::to_string_pretty(&projected) {
        Ok(text) => {
            let _ = writeln!(stdout, "{text}");
            CliExitCode::Success
        }
        Err(err) => {
            let _ = writeln!(stderr, "INTERNAL_ERROR: failed to serialize JSON: {err}");
            CliExitCode::RuntimeError
        }
    }
}

pub(crate) fn write_json_array<WOut: Write, WErr: Write>(
    items: &[Value],
    json_out: &JsonOutput,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let projected: Vec<Value> = items
        .iter()
        .map(|item| project_object(item, json_out))
        .collect();
    match serde_json::to_string_pretty(&projected) {
        Ok(text) => {
            let _ = writeln!(stdout, "{text}");
            CliExitCode::Success
        }
        Err(err) => {
            let _ = writeln!(stderr, "INTERNAL_ERROR: failed to serialize JSON: {err}");
            CliExitCode::RuntimeError
        }
    }
}

pub(crate) fn write_ndjson_line<WOut: Write, WErr: Write>(
    value: &Value,
    json_out: &JsonOutput,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> Result<(), CliExitCode> {
    let projected = project_object(value, json_out);
    match serde_json::to_string(&projected) {
        Ok(line) => {
            let _ = writeln!(stdout, "{line}");
            let _ = stdout.flush();
            Ok(())
        }
        Err(err) => {
            let _ = writeln!(stderr, "INTERNAL_ERROR: failed to serialize JSON: {err}");
            Err(CliExitCode::RuntimeError)
        }
    }
}

pub(crate) fn emit_core_error<WErr: Write>(
    cli: &Cli,
    err: &CoreError,
    stderr: &mut WErr,
) -> CliExitCode {
    let exit_code = CliExitCode::from(err);
    if cli.is_json_mode() {
        let body = json!({
            "error_code": err.code,
            "message": err.message,
            "retryable": err.recoverable,
            "details": err.details,
            "exit_code": exit_code.code(),
        });
        let _ = writeln!(stderr, "{body}");
    } else {
        let _ = writeln!(stderr, "error [{}]: {}", err.code, err.message);
    }
    exit_code
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    async fn exec_in(dir: &Path, argv: &[&str], is_tty: bool) -> (CliExitCode, String, String) {
        let cli = Cli::try_parse_args(argv).expect("cli parse should succeed");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_cli(&cli, is_tty, true, Some(dir), &mut out, &mut err).await;
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[tokio::test]
    async fn config_set_protocol_enabled_disables_localsend_and_rejects_omnidrop() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "set", "localsend.enabled", "false"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert_eq!(out.trim(), "localsend.enabled\tfalse");

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "get", "localsend.enabled"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert_eq!(out.trim(), "false");

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "set", "omnidrop.enabled", "false"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("INVALID_ARGUMENT"));
    }

    #[tokio::test]
    async fn status_command_supports_plain_json_and_field_projection_without_leaking_secrets() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) = exec_in(&data_dir, &["omnidrop", "status"], true).await;
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        assert!(out.contains("cli_ephemeral"));
        assert!(out.contains("omnidrop"));
        assert!(!out.contains("private_key_ref"));

        // Plain `--json` returns full JSON object without requiring field list!
        let (code, out, err) = exec_in(&data_dir, &["omnidrop", "status", "--json"], false).await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        let full: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(full["mode"], "standalone");
        assert_eq!(full["owner_kind"], "cli_ephemeral");
        assert!(full["adapters"].is_array());
        assert!(full.get("private_key_ref").is_none());

        // Optional `--json=a,b` projects only requested fields.
        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "status", "--json=mode,owner_kind,epoch"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        let proj: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(proj["mode"], "standalone");
        assert_eq!(proj["owner_kind"], "cli_ephemeral");
        assert_eq!(proj["epoch"], 3);
        assert!(proj.get("adapters").is_none());
    }

    #[tokio::test]
    async fn flag_validation_errors_return_usage_error_exit_code() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) =
            exec_in(&data_dir, &["omnidrop", "send", "-", "--pin-stdin"], false).await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("--pin-stdin"));

        let (code, out, err) = exec_in(&data_dir, &["omnidrop", "status", "-L", "5"], false).await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("--history"));
    }

    #[tokio::test]
    async fn detach_in_ephemeral_mode_returns_runtime_detach_unsupported() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "send", "./a.txt", "--detach"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("RUNTIME_DETACH_UNSUPPORTED"));
    }

    #[tokio::test]
    async fn invalid_tcp_ipc_endpoint_is_rejected_with_usage_error() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "--ipc", "tcp://127.0.0.1:9000", "status"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("INVALID_ARGUMENT"));
    }

    #[tokio::test]
    async fn explicit_unreachable_ipc_fails_without_spawning_standalone() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        #[cfg(windows)]
        let bogus_sock = format!(r"\\.\pipe\omnidrop-ipc-nonexistent-{}", std::process::id());
        #[cfg(not(windows))]
        let bogus_sock = tmp
            .path()
            .join("nonexistent.sock")
            .to_string_lossy()
            .into_owned();

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "--ipc", bogus_sock.as_str(), "status"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::RuntimeError);
        assert!(out.is_empty());
        assert!(err.contains("RUNTIME_IPC_UNAVAILABLE"));
        assert!(!data_dir.join("db.sqlite3").exists());
    }

    #[tokio::test]
    async fn config_set_persists_and_isolates_write_only_pin() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let recv_dir = tmp.path().join("recv");
        std::fs::create_dir_all(&recv_dir).unwrap();

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "set", "localsend.pin", "948271"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert!(!out.contains("948271"));
        assert!(!err.contains("948271"));
        assert!(out.contains("localsend.pin_configured\ttrue"));

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "set", "localsend.require_pin", "true"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert!(out.contains("localsend.require_pin\ttrue"));

        let (code, _out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "get", "localsend.pin"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(err.contains("INVALID_ARGUMENT"));

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "get", "localsend.pin_configured"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert_eq!(out.trim(), "true");

        let (code, out, err) = exec_in(&data_dir, &["omnidrop", "config", "list"], false).await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert!(!out.contains("948271"));
        assert!(out.contains("localsend.pin_configured\ttrue"));

        let (code, out, err) = exec_in(
            &data_dir,
            &[
                "omnidrop",
                "config",
                "set",
                "receive_directory",
                recv_dir.to_str().unwrap(),
            ],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert!(out.contains("receive_directory\t"));
    }
}
