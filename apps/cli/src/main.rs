//! `omnidrop` command-line client entrypoint (`specs/clients/cli.md`).

mod cli;
mod exit_code;
mod live;
mod session;

use std::io::{self, IsTerminal, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use clap::error::ErrorKind;
use clap::Parser;
use omnidrop_core::{
    AutoAcceptPolicy, ChannelCapabilities, ChannelKind, ConflictPolicy, CoreError, CoreResult,
    ErrorCode, ItemKind, ProtocolAdapterState, ProtocolKind, ReceiveSettings, RuntimeInstanceInfo,
    RuntimeOwnerKind, Transfer, TransferState, TrustRecord, WebSessionMode,
};
use omnidrop_engine::HostedRuntime;
use omnidrop_protocol::{ControlMethod, ControlRequest, EventKind, PROTOCOL_VERSION};
use omnidrop_storage::DataDirLayout;
use omnidrop_transport::probe_local_ipc;
use serde_json::{json, Map, Value};

use crate::cli::{
    AdapterCommand, Cli, Command, ConfigCommand, DaemonCommand, ShellArg, StatusArgs,
    TransferCommand, TrustCommand, WebCommand,
};
use crate::exit_code::CliExitCode;
use crate::session::{
    call_ipc, canonicalize_local_path, detach_and_close_ipc, probe_hosted_ipc, resolve_data_dir,
    resolve_explicit_ipc, wait_for_termination_signal, CliRuntime,
};

const VERSION_JSON_FIELDS: &[&str] = &[
    "cli_version",
    "engine_version",
    "protocol_version",
    "owner_kind",
    "epoch",
    "pid",
    "ipc_endpoint",
];
const DAEMON_STATUS_JSON_FIELDS: &[&str] = &[
    "owner_kind",
    "pid",
    "epoch",
    "started_at",
    "attached_clients",
    "ipc_endpoint",
];
const DAEMON_STOP_JSON_FIELDS: &[&str] = &["shutting_down", "owner_kind", "pid", "epoch"];
const ADAPTER_JSON_FIELDS: &[&str] = &[
    "protocol",
    "enabled",
    "status",
    "direction_support",
    "status_reason_code",
    "capabilities",
];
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
const TRUST_JSON_FIELDS: &[&str] = &[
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
const TRUST_REMOVE_JSON_FIELDS: &[&str] = &["device_id", "removed"];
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
const WEB_JSON_FIELDS: &[&str] = &[
    "session_id",
    "mode",
    "state",
    "channel",
    "access_url",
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

    let cli = match Cli::try_parse() {
        Ok(parsed) => parsed,
        Err(err) => {
            let kind = err.kind();
            let _ = err.print();
            return match kind {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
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

struct CliContext<'a> {
    cli: &'a Cli,
    layout: &'a DataDirLayout,
    explicit_ipc: Option<&'a Path>,
    is_tty: bool,
    non_interactive: bool,
}

/// Executes a parsed [`Cli`] command, writing primary data to `stdout` and
/// diagnostics/errors to `stderr` per `specs/clients/cli.md` §5.2.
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

    // Branch A (Pure local static): zero IPC, zero lock, zero db.sqlite3.
    if let Command::Completion(args) = &cli.command {
        return handle_completion(args.shell, stdout);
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
    let ctx = CliContext {
        cli,
        layout: &layout,
        explicit_ipc: explicit_ipc.as_deref(),
        is_tty,
        non_interactive,
    };

    match &cli.command {
        Command::Completion(_) => unreachable!("handled in Branch A"),

        // Branch B (Probe-only / Daemon lifecycle — NEVER spawns cli_ephemeral).
        Command::Version => {
            handle_version(cli, &layout, explicit_ipc.as_deref(), stdout, stderr).await
        }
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

        // Branch C (Normal Attach-First Commands).
        Command::Status(args) => {
            handle_status(
                cli,
                args,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                stdout,
                stderr,
            )
            .await
        }
        Command::Adapter { command } => {
            handle_adapter(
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
        Command::Trust { command } => handle_trust(&ctx, command, stdout, stderr).await,
        Command::Transfer { command } => match command {
            TransferCommand::Send(args) => {
                live::handle_send(
                    cli,
                    args,
                    &layout,
                    explicit_ipc.as_deref(),
                    is_tty,
                    stdin_is_tty,
                    stdout,
                    stderr,
                )
                .await
            }
            TransferCommand::Receive(args) => {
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
            other => handle_transfer(&ctx, other, stdout, stderr).await,
        },
        Command::Send(args) => {
            live::handle_send(
                cli,
                args,
                &layout,
                explicit_ipc.as_deref(),
                is_tty,
                stdin_is_tty,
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
        Command::Device { command } => {
            live::handle_device(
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
        Command::Web { command } => {
            handle_web(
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
        Command::Pair { command } => {
            live::handle_pair(
                cli,
                command,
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
// Branch A: Pure local static commands
// -----------------------------------------------------------------------------

fn handle_completion<WOut: Write>(shell: ShellArg, stdout: &mut WOut) -> CliExitCode {
    let shell_name = match shell {
        ShellArg::Bash => "bash",
        ShellArg::Zsh => "zsh",
        ShellArg::Fish => "fish",
        ShellArg::Powershell => "powershell",
        ShellArg::Elvish => "elvish",
    };
    let _ = writeln!(
        stdout,
        "# omnidrop static completion placeholder for {shell_name}"
    );
    let _ = writeln!(
        stdout,
        "# Subcommands: send receive transfer device web pair trust adapter status daemon config completion version help"
    );
    CliExitCode::Success
}

// -----------------------------------------------------------------------------
// Branch B: Probe-only & Daemon lifecycle (never spawns cli_ephemeral)
// -----------------------------------------------------------------------------

async fn handle_version<WOut: Write, WErr: Write>(
    cli: &Cli,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let fields = match cli.parse_json_fields(VERSION_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
    };

    // Optional live IPC probe — never fails and never spawns cli_ephemeral.
    let live_info: Option<RuntimeInstanceInfo> =
        if let Ok(client) = probe_hosted_ipc(layout, explicit_ipc).await {
            let info = call_ipc(&client, ControlMethod::RuntimeInfo, None)
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<RuntimeInstanceInfo>(v).ok())
                .unwrap_or_else(|| client.runtime_info().clone());
            detach_and_close_ipc(client).await;
            Some(info)
        } else {
            None
        };

    let payload = match &live_info {
        Some(info) => json!({
            "cli_version": env!("CARGO_PKG_VERSION"),
            "engine_version": omnidrop_engine::version(),
            "protocol_version": PROTOCOL_VERSION,
            "owner_kind": info.owner_kind,
            "epoch": epoch_json_value(&info.epoch),
            "pid": info.pid,
            "ipc_endpoint": info.ipc_endpoint,
        }),
        None => json!({
            "cli_version": env!("CARGO_PKG_VERSION"),
            "engine_version": omnidrop_engine::version(),
            "protocol_version": PROTOCOL_VERSION,
            "owner_kind": Value::Null,
            "epoch": Value::Null,
            "pid": Value::Null,
            "ipc_endpoint": Value::Null,
        }),
    };

    if let Some(fields) = fields {
        return write_projected_json_object(&payload, &fields, stdout, stderr);
    }

    match live_info {
        Some(info) => {
            let _ = writeln!(
                stdout,
                "omnidrop {} (engine {}, protocol v{}; runtime {} epoch {})",
                env!("CARGO_PKG_VERSION"),
                omnidrop_engine::version(),
                PROTOCOL_VERSION,
                info.owner_kind,
                info.epoch
            );
        }
        None => {
            let _ = writeln!(
                stdout,
                "omnidrop {} (engine {}, protocol v{})",
                env!("CARGO_PKG_VERSION"),
                omnidrop_engine::version(),
                PROTOCOL_VERSION
            );
        }
    }
    CliExitCode::Success
}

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
        DaemonCommand::Start(_args) => {
            let fields = match cli.parse_json_fields(DAEMON_STATUS_JSON_FIELDS) {
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return CliExitCode::UsageError;
                }
                Ok(fields) => fields,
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
            if let Some(fields) = fields {
                let payload = runtime_info_json(&info);
                let code = write_projected_json_object(&payload, &fields, stdout, stderr);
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

        DaemonCommand::Status => {
            let fields = match cli.parse_json_fields(DAEMON_STATUS_JSON_FIELDS) {
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return CliExitCode::UsageError;
                }
                Ok(fields) => fields,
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

            if let Some(fields) = fields {
                let payload = runtime_info_json(&info);
                return write_projected_json_object(&payload, &fields, stdout, stderr);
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
            let fields = match cli.parse_json_fields(DAEMON_STOP_JSON_FIELDS) {
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    return CliExitCode::UsageError;
                }
                Ok(fields) => fields,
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
                    // Wait briefly for the daemon process to finish `shutdown_drain()`
                    // and unlink its IPC descriptor/socket so immediate follow-up
                    // `daemon status` or `daemon start` calls observe clean state.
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
                    if let Some(fields) = fields {
                        write_projected_json_object(&payload, &fields, stdout, stderr)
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
                            "{}; pass `--force` (`-f`) to abort active transfers/sessions and stop the daemon",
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
// Branch C: Normal Attach-First Commands
// -----------------------------------------------------------------------------

async fn handle_status<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &StatusArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if args.watch {
        return handle_status_watch(cli, layout, explicit_ipc, stdout, stderr).await;
    }

    let fields = match cli.parse_json_fields(STATUS_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
    };

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let mode = runtime.mode_str();
    let result: CoreResult<(
        RuntimeInstanceInfo,
        Value,
        Vec<ProtocolAdapterState>,
        usize,
        usize,
        usize,
    )> = async {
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
        let active_transfers = transfers_val["transfers"].as_array().map_or(0, |arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<Transfer>(v.clone()).ok())
                .filter(|tr| !tr.state.is_terminal())
                .count()
        });

        let web_sessions = runtime
            .call(ControlMethod::WebSessionList, Some(json!({})))
            .await?;
        let active_web_sessions = web_sessions.as_array().map_or(0, Vec::len);

        Ok((
            info,
            identity,
            adapters,
            online_devices,
            active_transfers,
            active_web_sessions,
        ))
    }
    .await;

    let _ = runtime.finish().await;

    let (info, identity, adapters, online_devices, active_transfers, active_web_sessions) =
        match result {
            Ok(data) => data,
            Err(err) => return emit_core_error(cli, &err, stderr),
        };

    // Never expose `private_key_ref` or secrets (`specs/clients/cli.md` §5.3).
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

    if let Some(fields) = fields {
        return write_projected_json_object(&payload, &fields, stdout, stderr);
    }

    if is_tty {
        let _ = writeln!(stdout, "OmniDrop Runtime Status");
        let _ = writeln!(stdout, "  Mode:      {mode}");
        let _ = writeln!(
            stdout,
            "  Runtime:   {} (pid {}, epoch {}, attached {})",
            info.owner_kind, info.pid, info.epoch, info.attached_clients
        );
        let _ = writeln!(stdout, "  IPC:       {}", info.ipc_endpoint);
        let _ = writeln!(
            stdout,
            "  Identity:  {display_name} ({device_kind}) [{key_fingerprint}]"
        );
        let _ = writeln!(stdout, "  Adapters:  {} registered", adapters.len());
        let _ = writeln!(stdout, "  Devices:   {online_devices} online");
        let _ = writeln!(stdout, "  Transfers: {active_transfers} active");
        let _ = writeln!(stdout, "  Web:       {active_web_sessions} active");
    } else {
        let _ = writeln!(stdout, "mode\t{mode}");
        let _ = writeln!(stdout, "owner_kind\t{}", info.owner_kind);
        let _ = writeln!(stdout, "pid\t{}", info.pid);
        let _ = writeln!(stdout, "epoch\t{}", info.epoch);
        let _ = writeln!(stdout, "attached_clients\t{}", info.attached_clients);
        let _ = writeln!(stdout, "ipc_endpoint\t{}", info.ipc_endpoint);
        let _ = writeln!(stdout, "device_id\t{device_id}");
        let _ = writeln!(stdout, "display_name\t{display_name}");
        let _ = writeln!(stdout, "adapters\t{}", adapters.len());
        let _ = writeln!(stdout, "online_devices\t{online_devices}");
        let _ = writeln!(stdout, "active_transfers\t{active_transfers}");
        let _ = writeln!(stdout, "active_web_sessions\t{active_web_sessions}");
    }
    CliExitCode::Success
}

async fn handle_status_watch<WOut: Write, WErr: Write>(
    cli: &Cli,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let fields = match cli.parse_json_fields(EVENT_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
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
                        if let Some(ref fields) = fields {
                            let ev_val = json!({
                                "epoch": epoch_json_value(&ev.epoch),
                                "seq": ev.seq,
                                "timestamp": ev.timestamp,
                                "event": ev.event,
                                "payload": ev.payload,
                            });
                            let projected = project_object(&ev_val, fields);
                            if let Ok(line) = serde_json::to_string(&projected) {
                                let _ = writeln!(stdout, "{line}");
                                let _ = stdout.flush();
                            }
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

async fn handle_adapter<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &AdapterCommand,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let fields = match cli.parse_json_fields(ADAPTER_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
    };

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let exit_code = match command {
        AdapterCommand::List(args) => {
            let adapters_res = runtime
                .call(ControlMethod::AdapterList, None)
                .await
                .and_then(deserialize_value::<Vec<ProtocolAdapterState>>);

            let channels_res = if args.verbose && fields.is_none() && is_tty {
                runtime
                    .call(ControlMethod::TransportGetCapabilities, None)
                    .await
                    .and_then(deserialize_value::<Vec<ChannelCapabilities>>)
                    .ok()
            } else {
                None
            };

            match adapters_res {
                Ok(adapters) => {
                    if let Some(fields) = fields {
                        let items: Vec<Value> = adapters
                            .iter()
                            .filter_map(|a| serde_json::to_value(a).ok())
                            .collect();
                        write_projected_json_array(&items, &fields, stdout, stderr)
                    } else {
                        write_adapter_list(
                            &adapters,
                            channels_res.as_deref(),
                            args.verbose,
                            is_tty,
                            stdout,
                        );
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        AdapterCommand::Enable(args) => {
            let protocol: ProtocolKind = args.protocol.into();
            match runtime
                .call(
                    ControlMethod::AdapterSetEnabled,
                    Some(json!({ "protocol": protocol, "enabled": true })),
                )
                .await
            {
                Ok(val) => emit_adapter_toggle_result(&val, fields.as_deref(), stdout, stderr),
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        AdapterCommand::Disable(args) => {
            let protocol: ProtocolKind = args.protocol.into();
            if protocol != ProtocolKind::Omnidrop && !args.force {
                if let Ok(list_val) = runtime
                    .call(ControlMethod::TransferList, Some(json!({})))
                    .await
                {
                    let inflight_count = list_val["transfers"].as_array().map_or(0, |arr| {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value::<Transfer>(v.clone()).ok())
                            .filter(|tr| {
                                tr.protocol == Some(protocol)
                                    && matches!(
                                        tr.state,
                                        TransferState::Offering
                                            | TransferState::WaitingAcceptance
                                            | TransferState::Transferring
                                            | TransferState::Verifying
                                    )
                            })
                            .count()
                    });
                    if inflight_count > 0 {
                        let err = CoreError::new(
                            ErrorCode::InvalidArgument,
                            format!(
                                "protocol '{protocol}' has {inflight_count} in-flight transfer(s); pass `--force` (`-f`) to cancel them and disable the adapter"
                            ),
                        );
                        let _ = runtime.finish().await;
                        return emit_core_error(cli, &err, stderr);
                    }
                }
            }

            match runtime
                .call(
                    ControlMethod::AdapterSetEnabled,
                    Some(json!({ "protocol": protocol, "enabled": false })),
                )
                .await
            {
                Ok(val) => emit_adapter_toggle_result(&val, fields.as_deref(), stdout, stderr),
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
    };

    let _ = runtime.finish().await;
    exit_code
}

fn emit_adapter_toggle_result<WOut: Write, WErr: Write>(
    val: &Value,
    fields: Option<&[String]>,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Some(fields) = fields {
        return write_projected_json_object(val, fields, stdout, stderr);
    }
    let protocol = val["protocol"].as_str().unwrap_or("");
    let enabled = val["enabled"].as_bool().unwrap_or(false);
    let status = val["status"].as_str().unwrap_or("");
    let _ = writeln!(stdout, "{protocol}\t{enabled}\t{status}");
    CliExitCode::Success
}

fn write_adapter_list<WOut: Write>(
    adapters: &[ProtocolAdapterState],
    channels: Option<&[ChannelCapabilities]>,
    verbose: bool,
    is_tty: bool,
    stdout: &mut WOut,
) {
    if is_tty {
        let _ = writeln!(
            stdout,
            "{:<13} {:<8} {:<12} {:<17} REASON",
            "PROTOCOL", "ENABLED", "STATUS", "DIRECTION"
        );
        for adapter in adapters {
            let reason = adapter
                .status_reason_code
                .map(|c| c.as_str())
                .unwrap_or("-");
            let _ = writeln!(
                stdout,
                "{:<13} {:<8} {:<12} {:<17} {}",
                adapter.protocol.as_str(),
                adapter.enabled,
                adapter.status.as_str(),
                adapter.direction_support.as_str(),
                reason
            );
        }
        if verbose {
            let _ = writeln!(stdout, "\nTRANSPORT CHANNELS");
            let fallback: Vec<ChannelCapabilities> = ChannelKind::ALL
                .into_iter()
                .map(ChannelCapabilities::for_channel)
                .collect();
            for cap in channels.unwrap_or(&fallback) {
                let _ = writeln!(
                    stdout,
                    "  {:<17} discovery={} e2e={} browser={}",
                    cap.channel.as_str(),
                    cap.discovery_mechanism,
                    cap.e2e_encrypted,
                    cap.clientless_browser
                );
            }
        }
    } else {
        // Non-TTY stream discipline: headerless TSV (`specs/clients/cli.md` §5.1).
        for adapter in adapters {
            let reason = adapter.status_reason_code.map(|c| c.as_str()).unwrap_or("");
            let _ = writeln!(
                stdout,
                "{}\t{}\t{}\t{}\t{}",
                adapter.protocol.as_str(),
                adapter.enabled,
                adapter.status.as_str(),
                adapter.direction_support.as_str(),
                reason
            );
        }
    }
}

async fn handle_config<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &ConfigCommand,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let fields = match cli.parse_json_fields(CONFIG_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
    };

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let exit_code = match command {
        ConfigCommand::List => match fetch_config_entries(&runtime).await {
            Ok(entries) => {
                if let Some(fields) = fields {
                    let items: Vec<Value> = entries
                        .iter()
                        .map(|(k, v)| json!({ "key": k, "value": v }))
                        .collect();
                    write_projected_json_array(&items, &fields, stdout, stderr)
                } else if is_tty {
                    let _ = writeln!(stdout, "{:<34} VALUE", "KEY");
                    for (k, v) in &entries {
                        let _ = writeln!(stdout, "{k:<34} {}", format_config_scalar(v));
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
                        if let Some(fields) = fields {
                            let obj = json!({ "key": args.key, "value": value });
                            write_projected_json_object(&obj, &fields, stdout, stderr)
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
                if let Some(fields) = fields {
                    let obj = json!({ "key": key_out, "value": value_out });
                    write_projected_json_object(&obj, &fields, stdout, stderr)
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

    // Build safe configuration map (never exposes private_key_ref, PINs, or hashes).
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
    ];

    for cfg in &settings.protocol_configs {
        let p = cfg.protocol.as_str();
        entries.push((format!("protocol.{p}.enabled"), Value::Bool(cfg.enabled)));
        entries.push((
            format!("protocol.{p}.require_pin"),
            Value::Bool(cfg.require_pin),
        ));
        entries.push((
            format!("protocol.{p}.pin_configured"),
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

/// Normalizes shorthand `<protocol>.<field>` (e.g. `localsend.require_pin`,
/// `localsend.pin`, `localsend.pin_configured`) into canonical
/// `protocol.<protocol>.<field>`.
fn normalize_config_key(raw: &str) -> String {
    let key = raw.trim();
    if let Some((proto_part, rest)) = key.split_once('.') {
        if let Some(proto) = parse_protocol_key(proto_part) {
            return format!("protocol.{}.{rest}", proto.as_str());
        }
    }
    if let Some(rest) = key.strip_prefix("protocol.") {
        if let Some((proto_part, field)) = rest.split_once('.') {
            if let Some(proto) = parse_protocol_key(proto_part) {
                return format!("protocol.{}.{field}", proto.as_str());
            }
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
        .strip_prefix("protocol.")
        .and_then(|rest| rest.split_once('.'))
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
            if let Some(rest) = other.strip_prefix("protocol.") {
                if let Some((proto_str, field)) = rest.split_once('.') {
                    if let Some(protocol) = parse_protocol_key(proto_str) {
                        return execute_protocol_config_set(runtime, protocol, field, args).await;
                    }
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
                    ControlMethod::SettingsUpdate,
                    Some(json!({
                        "protocol_configs": [{ "protocol": protocol, "enabled": b }]
                    })),
                )
                .await?;
            let val = find_proto_cfg_field(&updated, protocol, "enabled");
            Ok((format!("protocol.{p}.enabled"), val))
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
            Ok((format!("protocol.{p}.require_pin"), val))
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
            Ok((format!("protocol.{p}.pin_configured"), configured))
        }
        "pin_configured" => Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "`{}` is read-only; set `protocol.{p}.pin` (or `{p}.pin`) instead",
                args.key
            ),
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
// Trust commands
// -----------------------------------------------------------------------------

async fn handle_trust<WOut: Write, WErr: Write>(
    ctx: &CliContext<'_>,
    command: &TrustCommand,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let cli = ctx.cli;
    let layout = ctx.layout;
    let explicit_ipc = ctx.explicit_ipc;
    let is_tty = ctx.is_tty;
    let non_interactive = ctx.non_interactive;
    let allowed_fields = match command {
        TrustCommand::Remove(_) => TRUST_REMOVE_JSON_FIELDS,
        TrustCommand::List(_) | TrustCommand::Set(_) => TRUST_JSON_FIELDS,
    };
    let fields = match cli.parse_json_fields(allowed_fields) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
    };

    if let TrustCommand::Set(args) = command {
        if args.reset_key_pinning && non_interactive && !args.yes {
            let err = CoreError::new(
                ErrorCode::InvalidArgument,
                "`trust set --reset-key-pinning` requires `-y/--yes` in non-interactive mode",
            );
            return emit_core_error(cli, &err, stderr);
        }
    }
    if let TrustCommand::Remove(args) = command {
        if non_interactive && !args.yes {
            let err = CoreError::new(
                ErrorCode::InvalidArgument,
                "`trust remove` requires `-y/--yes` in non-interactive mode",
            );
            return emit_core_error(cli, &err, stderr);
        }
    }

    let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let exit_code = match command {
        TrustCommand::List(args) => {
            let mut params = Map::new();
            if let Some(level) = args.level {
                let lvl: omnidrop_core::TrustLevel = level.into();
                params.insert("trust_level".into(), json!(lvl));
            }
            match runtime
                .call(ControlMethod::TrustList, Some(Value::Object(params)))
                .await
                .and_then(deserialize_value::<Vec<TrustRecord>>)
            {
                Ok(records) => {
                    if let Some(fields) = fields {
                        let items: Vec<Value> = records
                            .iter()
                            .filter_map(|r| serde_json::to_value(r).ok())
                            .collect();
                        write_projected_json_array(&items, &fields, stdout, stderr)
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
            }
        }
        TrustCommand::Set(args) => {
            let level: omnidrop_core::TrustLevel = args.level.into();
            let mut params = json!({
                "device_id": args.device_id,
                "trust_level": level,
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
                    if let Some(fields) = fields {
                        write_projected_json_object(&val, &fields, stdout, stderr)
                    } else {
                        let _ = writeln!(
                            stdout,
                            "{}\t{}",
                            val["device_id"].as_str().unwrap_or(""),
                            val["trust_level"].as_str().unwrap_or("")
                        );
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        TrustCommand::Remove(args) => {
            match runtime
                .call(
                    ControlMethod::TrustRemove,
                    Some(json!({ "device_id": args.device_id })),
                )
                .await
            {
                Ok(val) => {
                    if let Some(fields) = fields {
                        write_projected_json_object(&val, &fields, stdout, stderr)
                    } else {
                        let _ = writeln!(
                            stdout,
                            "{}\t{}",
                            val["device_id"].as_str().unwrap_or(""),
                            val["removed"].as_bool().unwrap_or(false)
                        );
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
    };

    let _ = runtime.finish().await;
    exit_code
}

// -----------------------------------------------------------------------------
// Transfer commands: list, view, cancel, clear, send, receive
// -----------------------------------------------------------------------------

async fn handle_transfer<WOut: Write, WErr: Write>(
    ctx: &CliContext<'_>,
    command: &TransferCommand,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let cli = ctx.cli;
    let layout = ctx.layout;
    let explicit_ipc = ctx.explicit_ipc;
    let is_tty = ctx.is_tty;
    let non_interactive = ctx.non_interactive;
    let allowed_fields = match command {
        TransferCommand::Clear(_) => TRANSFER_CLEAR_JSON_FIELDS,
        _ => TRANSFER_JSON_FIELDS,
    };
    let fields = match cli.parse_json_fields(allowed_fields) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
    };

    if let TransferCommand::Clear(args) = command {
        if non_interactive && !args.yes && !args.force {
            let err = CoreError::new(
                ErrorCode::InvalidArgument,
                "`transfer clear` deletes terminal transfer history records (saved files on disk are kept); pass `-y/--yes` or `-f/--force` in non-interactive mode",
            );
            return emit_core_error(cli, &err, stderr);
        }
    }

    let mut runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let exit_code = match command {
        TransferCommand::List(args) => {
            let mut params = Map::new();
            if let Some(dir) = args.direction {
                let d: omnidrop_core::TransferDirection = dir.into();
                params.insert("direction".into(), json!(d));
            }
            if args.active {
                let active_states = [
                    TransferState::Draft,
                    TransferState::Offering,
                    TransferState::WaitingAcceptance,
                    TransferState::Transferring,
                    TransferState::Verifying,
                ];
                let states: Vec<TransferState> = if args.state.is_empty() {
                    active_states.to_vec()
                } else {
                    args.state
                        .iter()
                        .copied()
                        .map(TransferState::from)
                        .filter(|s| !s.is_terminal())
                        .collect()
                };
                params.insert("states".into(), json!(states));
            } else if !args.state.is_empty() {
                let states: Vec<TransferState> = args
                    .state
                    .iter()
                    .copied()
                    .map(TransferState::from)
                    .collect();
                params.insert("states".into(), json!(states));
            }
            if let Some(limit) = args.limit {
                params.insert("limit".into(), json!(limit));
            }
            if let Some(ref cursor) = args.cursor {
                params.insert("cursor".into(), json!(cursor));
            }

            match runtime
                .call(ControlMethod::TransferList, Some(Value::Object(params)))
                .await
            {
                Ok(val) => {
                    let items = val["transfers"].as_array().cloned().unwrap_or_default();
                    if let Some(fields) = fields {
                        write_projected_json_array(&items, &fields, stdout, stderr)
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
            }
        }

        TransferCommand::View(args) => {
            if args.watch {
                live::handle_transfer_view_watch(
                    cli,
                    &mut runtime,
                    &args.transfer_id,
                    fields.as_deref(),
                    is_tty,
                    stdout,
                    stderr,
                )
                .await
            } else {
                match runtime
                    .call(
                        ControlMethod::TransferGet,
                        Some(json!({ "transfer_id": args.transfer_id })),
                    )
                    .await
                {
                    Ok(val) => {
                        if let Some(fields) = fields {
                            write_projected_json_object(&val, &fields, stdout, stderr)
                        } else if is_tty {
                            let _ = writeln!(
                                stdout,
                                "Transfer {} ({})",
                                val["transfer_id"].as_str().unwrap_or(""),
                                val["state"].as_str().unwrap_or("")
                            );
                            let _ = writeln!(
                                stdout,
                                "  Direction: {}",
                                val["direction"].as_str().unwrap_or("")
                            );
                            let _ = writeln!(
                                stdout,
                                "  Protocol:  {}",
                                val["protocol"].as_str().unwrap_or("-")
                            );
                            let _ = writeln!(
                                stdout,
                                "  Items:     {} ({} bytes)",
                                val["item_count"].as_u64().unwrap_or(0),
                                val["total_bytes"].as_u64().unwrap_or(0)
                            );
                            CliExitCode::Success
                        } else {
                            let _ = writeln!(
                                stdout,
                                "{}\t{}\t{}\t{}\t{}",
                                val["transfer_id"].as_str().unwrap_or(""),
                                val["direction"].as_str().unwrap_or(""),
                                val["state"].as_str().unwrap_or(""),
                                val["item_count"].as_u64().unwrap_or(0),
                                val["total_bytes"].as_u64().unwrap_or(0),
                            );
                            CliExitCode::Success
                        }
                    }
                    Err(err) => emit_core_error(cli, &err, stderr),
                }
            }
        }

        TransferCommand::Cancel(args) => {
            match runtime
                .call(
                    ControlMethod::TransferCancel,
                    Some(json!({ "transfer_id": args.transfer_id })),
                )
                .await
            {
                Ok(val) => {
                    if let Some(fields) = fields {
                        write_projected_json_object(&val, &fields, stdout, stderr)
                    } else {
                        let _ = writeln!(
                            stdout,
                            "{}\t{}",
                            val["transfer_id"].as_str().unwrap_or(""),
                            val["state"].as_str().unwrap_or("")
                        );
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }

        TransferCommand::Clear(args) => {
            let res = if let Some(ref tid) = args.transfer_id {
                runtime
                    .call(
                        ControlMethod::TransferDeleteHistory,
                        Some(json!({ "transfer_id": tid })),
                    )
                    .await
            } else {
                let mut params = Map::new();
                if let Some(before) = args.before {
                    params.insert("before_timestamp".into(), json!(before));
                }
                runtime
                    .call(
                        ControlMethod::TransferClearHistory,
                        Some(Value::Object(params)),
                    )
                    .await
            };

            match res {
                Ok(val) => {
                    if let Some(fields) = fields {
                        write_projected_json_object(&val, &fields, stdout, stderr)
                    } else if let Some(count) = val["deleted_count"].as_u64() {
                        let _ = writeln!(stdout, "deleted_count\t{count}");
                        CliExitCode::Success
                    } else {
                        let _ = writeln!(
                            stdout,
                            "{}\t{}",
                            val["transfer_id"].as_str().unwrap_or(""),
                            val["deleted"].as_bool().unwrap_or(false)
                        );
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }

        TransferCommand::Send(_) | TransferCommand::Receive(_) => {
            unreachable!("routed directly to handle_send / handle_receive")
        }
    };

    let _ = runtime.finish().await;
    exit_code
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
// Web commands
// -----------------------------------------------------------------------------

async fn handle_web<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &WebCommand,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let fields = match cli.parse_json_fields(WEB_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
    };

    let claims_incoming_ui = match command {
        WebCommand::Create(args) => {
            let mode = effective_web_mode(args);
            !args.detach
                && matches!(
                    mode,
                    WebSessionMode::ReceiveFromWeb | WebSessionMode::Bidirectional
                )
        }
        _ => false,
    };

    let runtime =
        match CliRuntime::connect_attach_first(layout, explicit_ipc, claims_incoming_ui).await {
            Ok(rt) => rt,
            Err(err) => return emit_core_error(cli, &err, stderr),
        };

    let exit_code = match command {
        WebCommand::List(args) => {
            match runtime
                .call(
                    ControlMethod::WebSessionList,
                    Some(json!({ "include_closed": args.include_closed })),
                )
                .await
            {
                Ok(val) => {
                    let sessions = val.as_array().cloned().unwrap_or_default();
                    if let Some(fields) = fields {
                        write_projected_json_array(&sessions, &fields, stdout, stderr)
                    } else if is_tty {
                        if sessions.is_empty() {
                            let _ = writeln!(stdout, "No active web sessions.");
                        } else {
                            let _ = writeln!(
                                stdout,
                                "{:<36} {:<16} {:<10} CHANNEL",
                                "SESSION_ID", "MODE", "STATE"
                            );
                            for s in &sessions {
                                let _ = writeln!(
                                    stdout,
                                    "{:<36} {:<16} {:<10} {}",
                                    s["session_id"].as_str().unwrap_or(""),
                                    s["mode"].as_str().unwrap_or(""),
                                    s["state"].as_str().unwrap_or(""),
                                    s["channel"].as_str().unwrap_or("")
                                );
                            }
                        }
                        CliExitCode::Success
                    } else {
                        for s in &sessions {
                            let _ = writeln!(
                                stdout,
                                "{}\t{}\t{}\t{}",
                                s["session_id"].as_str().unwrap_or(""),
                                s["mode"].as_str().unwrap_or(""),
                                s["state"].as_str().unwrap_or(""),
                                s["channel"].as_str().unwrap_or("")
                            );
                        }
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        WebCommand::Create(args) => {
            if args.detach && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
                let err = CoreError::new(
                    ErrorCode::RuntimeDetachUnsupported,
                    "`web create --detach` requires attaching to a persistent `desktop` or `daemon` host",
                );
                emit_core_error(cli, &err, stderr)
            } else {
                let mode = effective_web_mode(args);
                let items_res: CoreResult<Vec<Value>> = (|| {
                    let mut items = Vec::new();
                    for p in &args.paths {
                        let canon = canonicalize_local_path(p)?;
                        let meta = std::fs::metadata(&canon).map_err(|err| {
                            CoreError::new(
                                ErrorCode::StorageItemNotFound,
                                format!("source path '{canon}' is not readable: {err}"),
                            )
                        })?;
                        let kind = if meta.is_dir() {
                            ItemKind::Directory
                        } else {
                            ItemKind::File
                        };
                        items.push(json!({ "kind": kind, "source_path": canon }));
                    }
                    if let Some(ref text) = args.text {
                        items.push(json!({ "kind": ItemKind::Text, "inline_text": text }));
                    }
                    if let Some(ref link) = args.link {
                        items.push(json!({ "kind": ItemKind::Link, "inline_text": link }));
                    }
                    Ok(items)
                })();

                match items_res {
                    Ok(items) => {
                        let mut params = json!({
                            "mode": mode,
                            "detach_on_disconnect": args.detach,
                        });
                        if !items.is_empty() {
                            params["items"] = Value::Array(items);
                        }
                        if let Some(ch) = args.channel {
                            let channel: ChannelKind = ch.into();
                            params["preferred_channel"] = json!(channel);
                        }
                        if let Some(max_t) = args.max_transfers {
                            params["max_transfers"] = json!(max_t);
                        }
                        if let Some(ttl) = args.ttl {
                            params["ttl_seconds"] = json!(ttl);
                        }
                        match runtime
                            .call(ControlMethod::WebSessionCreate, Some(params))
                            .await
                        {
                            Ok(val) => {
                                if let Some(fields) = fields {
                                    write_projected_json_object(&val, &fields, stdout, stderr)
                                } else {
                                    let _ = writeln!(
                                        stdout,
                                        "{}\t{}",
                                        val["session_id"].as_str().unwrap_or(""),
                                        val["access_url"].as_str().unwrap_or("")
                                    );
                                    CliExitCode::Success
                                }
                            }
                            Err(err) => emit_core_error(cli, &err, stderr),
                        }
                    }
                    Err(err) => emit_core_error(cli, &err, stderr),
                }
            }
        }
        WebCommand::Approve(args) => {
            match runtime
                .call(
                    ControlMethod::WebSessionApprovePeer,
                    Some(json!({
                        "session_id": args.session_id,
                        "pending_peer_id": args.pending_peer_id,
                    })),
                )
                .await
            {
                Ok(val) => {
                    if let Some(fields) = fields {
                        write_projected_json_object(&val, &fields, stdout, stderr)
                    } else {
                        let _ = writeln!(stdout, "{val}");
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        WebCommand::Reject(args) => {
            match runtime
                .call(
                    ControlMethod::WebSessionRejectPeer,
                    Some(json!({
                        "session_id": args.session_id,
                        "pending_peer_id": args.pending_peer_id,
                    })),
                )
                .await
            {
                Ok(val) => {
                    if let Some(fields) = fields {
                        write_projected_json_object(&val, &fields, stdout, stderr)
                    } else {
                        let _ = writeln!(stdout, "{val}");
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        WebCommand::Close(args) => {
            match runtime
                .call(
                    ControlMethod::WebSessionClose,
                    Some(json!({ "session_id": args.session_id })),
                )
                .await
            {
                Ok(val) => {
                    if let Some(fields) = fields {
                        write_projected_json_object(&val, &fields, stdout, stderr)
                    } else {
                        let _ = writeln!(stdout, "{val}");
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
    };

    let _ = runtime.finish().await;
    exit_code
}

fn effective_web_mode(args: &crate::cli::WebCreateArgs) -> WebSessionMode {
    if let Some(mode) = args.mode {
        return mode.into();
    }
    if !args.paths.is_empty() || args.text.is_some() || args.link.is_some() {
        WebSessionMode::SendToWeb
    } else {
        WebSessionMode::Bidirectional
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

pub(crate) fn project_object(value: &Value, fields: &[String]) -> Value {
    let mut out = Map::new();
    if let Some(obj) = value.as_object() {
        for field in fields {
            if let Some(val) = obj.get(field) {
                out.insert(field.clone(), val.clone());
            } else {
                out.insert(field.clone(), Value::Null);
            }
        }
    }
    Value::Object(out)
}

pub(crate) fn write_projected_json_object<WOut: Write, WErr: Write>(
    value: &Value,
    fields: &[String],
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let projected = project_object(value, fields);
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

pub(crate) fn write_projected_json_array<WOut: Write, WErr: Write>(
    items: &[Value],
    fields: &[String],
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let projected: Vec<Value> = items
        .iter()
        .map(|item| project_object(item, fields))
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

pub(crate) fn emit_core_error<WErr: Write>(
    cli: &Cli,
    err: &CoreError,
    stderr: &mut WErr,
) -> CliExitCode {
    let exit_code = CliExitCode::from(err);
    if cli.global.json.is_some() {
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
        let cli = Cli::try_parse_from(argv).expect("cli parse should succeed");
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
    async fn version_command_prints_versions_without_creating_db_or_lock() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) = exec_in(&data_dir, &["omnidrop", "version"], false).await;
        assert_eq!(code, CliExitCode::Success);
        assert!(out.contains("omnidrop "));
        assert!(out.contains(&format!("protocol v{PROTOCOL_VERSION}")));
        assert!(err.is_empty());
        assert!(!data_dir.join("db.sqlite3").exists());
        assert!(!data_dir.join("runtime.lock").exists());

        let (code, out, err) = exec_in(
            &data_dir,
            &[
                "omnidrop",
                "version",
                "--json",
                "cli_version,protocol_version",
            ],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["cli_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(parsed["protocol_version"], PROTOCOL_VERSION);
        assert!(parsed.get("engine_version").is_none());
    }

    #[tokio::test]
    async fn adapter_list_uses_hosted_runtime_and_honors_stream_discipline() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) = exec_in(&data_dir, &["omnidrop", "adapter", "list"], false).await;
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].starts_with("omnidrop\ttrue\tavailable\t"));

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "adapter", "list", "--json", "protocol,enabled"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 4);
        assert_eq!(parsed[0]["protocol"], "omnidrop");
        assert_eq!(parsed[0]["enabled"], true);
    }

    #[tokio::test]
    async fn adapter_disable_omnidrop_returns_usage_error() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "adapter", "disable", "omnidrop"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("INVALID_ARGUMENT"));
    }

    #[tokio::test]
    async fn status_command_returns_typed_json_without_leaking_private_key_ref() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) = exec_in(&data_dir, &["omnidrop", "status"], true).await;
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        assert!(out.contains("cli_ephemeral"));
        assert!(!out.contains("private_key_ref"));

        let (code, out, err) = exec_in(
            &data_dir,
            &[
                "omnidrop",
                "status",
                "--json",
                "mode,owner_kind,epoch,pid,attached_clients",
            ],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["mode"], "standalone");
        assert_eq!(parsed["owner_kind"], "cli_ephemeral");
        assert_eq!(parsed["epoch"], 2);
        assert!(parsed["pid"].is_u64());
        assert!(parsed["attached_clients"].is_u64());
    }

    #[tokio::test]
    async fn flag_validation_errors_return_usage_error_exit_code() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("data");

        let (code, out, err) =
            exec_in(&data_dir, &["omnidrop", "status", "-q", ".epoch"], false).await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("--jq"));

        let (code, out, err) = exec_in(
            &data_dir,
            &[
                "omnidrop",
                "status",
                "--json",
                "epoch",
                "-q",
                ".epoch",
                "-t",
                "{{.epoch}}",
            ],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("--template"));

        let (code, out, err) =
            exec_in(&data_dir, &["omnidrop", "send", "-", "--pin-stdin"], false).await;
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("--pin-stdin"));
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
        let bogus_sock = tmp.path().join("nonexistent.sock");

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "--ipc", bogus_sock.to_str().unwrap(), "status"],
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

        // Set localsend PIN and require_pin using shorthand keys.
        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "set", "localsend.pin", "948271"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert!(!out.contains("948271"));
        assert!(!err.contains("948271"));
        assert!(out.contains("protocol.localsend.pin_configured\ttrue"));

        let (code, out, err) = exec_in(
            &data_dir,
            &["omnidrop", "config", "set", "localsend.require_pin", "true"],
            false,
        )
        .await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert!(out.contains("protocol.localsend.require_pin\ttrue"));

        // Reading localsend.pin is rejected (write-only); pin_configured is readable.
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

        // config list must never echo the raw PIN.
        let (code, out, err) = exec_in(&data_dir, &["omnidrop", "config", "list"], false).await;
        assert_eq!(code, CliExitCode::Success, "stderr={err}");
        assert!(!out.contains("948271"));
        assert!(out.contains("protocol.localsend.pin_configured\ttrue"));

        // Set receive_directory.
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
