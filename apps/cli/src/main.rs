//! `omnidrop` command-line client entrypoint (`specs/clients/cli.md`).

mod cli;
mod exit_code;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::Parser;
use omnidrop_core::{
    ChannelCapabilities, ChannelKind, CoreError, ErrorCode, ProtocolAdapterState, ProtocolKind,
    RuntimeOwnerKind,
};
use omnidrop_engine::RuntimeEngine;
use omnidrop_protocol::PROTOCOL_VERSION;
use omnidrop_transport::validate_local_ipc_endpoint;
use serde_json::{json, Map, Value};

use crate::cli::{
    AdapterCommand, Cli, Command, ConfigCommand, DaemonCommand, DeviceCommand, PairCommand,
    ReceiveArgs, SendArgs, ShellArg, StatusArgs, TransferCommand, TrustCommand, WebCommand,
};
use crate::exit_code::CliExitCode;

const VERSION_JSON_FIELDS: &[&str] = &["cli_version", "engine_version", "protocol_version"];
const ADAPTER_JSON_FIELDS: &[&str] = &[
    "protocol",
    "enabled",
    "status",
    "direction_support",
    "status_reason_code",
    "capabilities",
];
const STATUS_JSON_FIELDS: &[&str] = &[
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
const CONFIG_JSON_FIELDS: &[&str] = &["key", "value"];

#[tokio::main]
async fn main() -> ExitCode {
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let is_tty = io::stdout().is_terminal();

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

    run_cli(&cli, is_tty, &mut stdout, &mut stderr).to_process_exit_code()
}

/// Executes a parsed [`Cli`] command, writing primary data to `stdout` and
/// diagnostics/errors to `stderr` per `specs/clients/cli.md` §5.2.
pub(crate) fn run_cli<WOut: Write, WErr: Write>(
    cli: &Cli,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Err(err) = cli.validate() {
        let _ = writeln!(stderr, "{err}");
        return CliExitCode::UsageError;
    }

    if let Some(ipc) = cli.global.ipc.as_deref() {
        if let Err(err) = validate_local_ipc_endpoint(ipc) {
            return emit_core_error(cli, &err, stderr);
        }
    }

    match &cli.command {
        Command::Version => handle_version(cli, stdout, stderr),
        Command::Completion(args) => handle_completion(args.shell, stdout),
        Command::Status(args) => handle_status(cli, args, is_tty, stdout, stderr),
        Command::Adapter { command } => handle_adapter(cli, command, is_tty, stdout, stderr),
        Command::Config { command } => handle_config(cli, command, is_tty, stdout, stderr),
        Command::Send(args)
        | Command::Transfer {
            command: TransferCommand::Send(args),
        } => handle_send_stub(cli, args, stderr),
        Command::Receive(args)
        | Command::Transfer {
            command: TransferCommand::Receive(args),
        } => handle_receive_stub(cli, args, stderr),
        Command::Transfer { command } => handle_transfer_stub(cli, command, stderr),
        Command::Device { command } => handle_device_stub(cli, command, stderr),
        Command::Web { command } => handle_web_stub(cli, command, stderr),
        Command::Pair { command } => handle_pair_stub(cli, command, stderr),
        Command::Trust { command } => handle_trust_stub(cli, command, stderr),
        Command::Daemon { command } => handle_daemon_stub(cli, command, stderr),
    }
}

fn handle_version<WOut: Write, WErr: Write>(
    cli: &Cli,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let payload = json!({
        "cli_version": env!("CARGO_PKG_VERSION"),
        "engine_version": omnidrop_engine::version(),
        "protocol_version": PROTOCOL_VERSION,
    });

    match cli.parse_json_fields(VERSION_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            CliExitCode::UsageError
        }
        Ok(Some(fields)) => write_projected_json_object(&payload, &fields, stdout, stderr),
        Ok(None) => {
            let _ = writeln!(
                stdout,
                "omnidrop {} (engine {}, protocol v{})",
                env!("CARGO_PKG_VERSION"),
                omnidrop_engine::version(),
                PROTOCOL_VERSION
            );
            CliExitCode::Success
        }
    }
}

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

fn handle_status<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &StatusArgs,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if args.watch {
        return emit_not_implemented(
            cli,
            "status --watch",
            "Live event streaming over local IPC is not wired yet.",
            stderr,
        );
    }

    let engine = RuntimeEngine::with_defaults(RuntimeOwnerKind::CliEphemeral);
    let info = engine.runtime_info();
    let identity = engine.identity();
    let adapters = engine.adapter_list();

    // Never expose `private_key_ref` or secrets (`specs/clients/cli.md` §5.3).
    let payload = json!({
        "owner_kind": info.owner_kind,
        "pid": info.pid,
        "epoch": info.epoch,
        "started_at": info.started_at,
        "attached_clients": info.attached_clients,
        "ipc_endpoint": info.ipc_endpoint,
        "device_id": identity.device_id,
        "display_name": identity.display_name,
        "device_kind": identity.device_kind,
        "key_fingerprint": identity.key_fingerprint,
        "adapters": adapters,
        "online_devices": 0,
        "active_transfers": 0,
        "active_web_sessions": 0,
    });

    match cli.parse_json_fields(STATUS_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            CliExitCode::UsageError
        }
        Ok(Some(fields)) => write_projected_json_object(&payload, &fields, stdout, stderr),
        Ok(None) => {
            if is_tty {
                let _ = writeln!(stdout, "OmniDrop Runtime Status");
                let _ = writeln!(
                    stdout,
                    "  Runtime:   {} (pid {}, epoch {}, attached {})",
                    info.owner_kind, info.pid, info.epoch, info.attached_clients
                );
                let _ = writeln!(stdout, "  IPC:       {}", info.ipc_endpoint);
                let _ = writeln!(
                    stdout,
                    "  Identity:  {} ({}) [{}]",
                    identity.display_name, identity.device_kind, identity.key_fingerprint
                );
                let _ = writeln!(stdout, "  Adapters:  {} registered", adapters.len());
                let _ = writeln!(stdout, "  Devices:   0 online");
                let _ = writeln!(stdout, "  Transfers: 0 active");
                let _ = writeln!(stdout, "  Web:       0 active");
            } else {
                let _ = writeln!(stdout, "owner_kind\t{}", info.owner_kind);
                let _ = writeln!(stdout, "pid\t{}", info.pid);
                let _ = writeln!(stdout, "epoch\t{}", info.epoch);
                let _ = writeln!(stdout, "attached_clients\t{}", info.attached_clients);
                let _ = writeln!(stdout, "ipc_endpoint\t{}", info.ipc_endpoint);
                let _ = writeln!(stdout, "device_id\t{}", identity.device_id);
                let _ = writeln!(stdout, "display_name\t{}", identity.display_name);
                let _ = writeln!(stdout, "adapters\t{}", adapters.len());
                let _ = writeln!(stdout, "online_devices\t0");
                let _ = writeln!(stdout, "active_transfers\t0");
                let _ = writeln!(stdout, "active_web_sessions\t0");
            }
            CliExitCode::Success
        }
    }
}

fn handle_adapter<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &AdapterCommand,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let mut engine = RuntimeEngine::with_defaults(RuntimeOwnerKind::CliEphemeral);

    match command {
        AdapterCommand::List(args) => {
            let adapters = engine.adapter_list();
            match cli.parse_json_fields(ADAPTER_JSON_FIELDS) {
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    CliExitCode::UsageError
                }
                Ok(Some(fields)) => {
                    let items: Vec<Value> = adapters
                        .iter()
                        .filter_map(|a| serde_json::to_value(a).ok())
                        .collect();
                    write_projected_json_array(&items, &fields, stdout, stderr)
                }
                Ok(None) => {
                    write_adapter_list(&adapters, args.verbose, is_tty, stdout);
                    CliExitCode::Success
                }
            }
        }
        AdapterCommand::Enable(args) => {
            let protocol: ProtocolKind = args.protocol.into();
            match engine.adapter_set_enabled(protocol, true) {
                Ok(state) => {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}",
                        state.protocol, state.enabled, state.status
                    );
                    if !cli.global.quiet {
                        let _ = writeln!(
                            stderr,
                            "Note: running in ephemeral mode; persistent config storage is not wired yet."
                        );
                    }
                    CliExitCode::Success
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        AdapterCommand::Disable(args) => {
            let protocol: ProtocolKind = args.protocol.into();
            match engine.adapter_set_enabled(protocol, false) {
                Ok(state) => {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}",
                        state.protocol, state.enabled, state.status
                    );
                    if !cli.global.quiet {
                        let _ = writeln!(
                            stderr,
                            "Note: running in ephemeral mode; persistent config storage is not wired yet."
                        );
                    }
                    CliExitCode::Success
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
    }
}

fn write_adapter_list<WOut: Write>(
    adapters: &[ProtocolAdapterState],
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
            for channel in ChannelKind::ALL {
                let cap = ChannelCapabilities::for_channel(channel);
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

fn handle_config<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &ConfigCommand,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let engine = RuntimeEngine::with_defaults(RuntimeOwnerKind::CliEphemeral);
    let identity = engine.identity();
    let settings = engine.settings();

    // Build safe configuration map (never exposes private_key_ref, PINs, or hashes).
    let mut entries: Vec<(String, String)> = vec![
        ("display_name".into(), identity.display_name.clone()),
        (
            "auto_accept_policy".into(),
            settings.auto_accept_policy.as_str().into(),
        ),
        (
            "conflict_policy".into(),
            settings.conflict_policy.as_str().into(),
        ),
        (
            "receive_directory".into(),
            settings.receive_directory.clone(),
        ),
        ("discoverable".into(), settings.discoverable.to_string()),
        (
            "allow_encrypted_relay".into(),
            settings.allow_encrypted_relay.to_string(),
        ),
        (
            "relay_endpoint".into(),
            settings.relay_endpoint.clone().unwrap_or_default(),
        ),
        (
            "allow_web_sessions".into(),
            settings.allow_web_sessions.to_string(),
        ),
        (
            "offer_timeout_seconds".into(),
            settings.offer_timeout_seconds.to_string(),
        ),
        (
            "keep_history_limit".into(),
            settings.keep_history_limit.to_string(),
        ),
    ];
    for cfg in &settings.protocol_configs {
        let p = cfg.protocol.as_str();
        entries.push((format!("protocol.{p}.enabled"), cfg.enabled.to_string()));
        entries.push((
            format!("protocol.{p}.require_pin"),
            cfg.require_pin.to_string(),
        ));
        entries.push((
            format!("protocol.{p}.pin_configured"),
            cfg.pin_configured.to_string(),
        ));
    }

    match command {
        ConfigCommand::List => match cli.parse_json_fields(CONFIG_JSON_FIELDS) {
            Err(err) => {
                let _ = writeln!(stderr, "{err}");
                CliExitCode::UsageError
            }
            Ok(Some(fields)) => {
                let items: Vec<Value> = entries
                    .iter()
                    .map(|(k, v)| json!({ "key": k, "value": v }))
                    .collect();
                write_projected_json_array(&items, &fields, stdout, stderr)
            }
            Ok(None) => {
                if is_tty {
                    let _ = writeln!(stdout, "{:<34} VALUE", "KEY");
                    for (k, v) in &entries {
                        let _ = writeln!(stdout, "{k:<34} {v}");
                    }
                } else {
                    for (k, v) in &entries {
                        let _ = writeln!(stdout, "{k}\t{v}");
                    }
                }
                CliExitCode::Success
            }
        },
        ConfigCommand::Get(args) => {
            if let Some((_, value)) = entries.iter().find(|(k, _)| k == &args.key) {
                match cli.parse_json_fields(CONFIG_JSON_FIELDS) {
                    Err(err) => {
                        let _ = writeln!(stderr, "{err}");
                        CliExitCode::UsageError
                    }
                    Ok(Some(fields)) => {
                        let obj = json!({ "key": args.key, "value": value });
                        write_projected_json_object(&obj, &fields, stdout, stderr)
                    }
                    Ok(None) => {
                        let _ = writeln!(stdout, "{value}");
                        CliExitCode::Success
                    }
                }
            } else {
                let err = CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("unknown configuration key `{}`", args.key),
                );
                emit_core_error(cli, &err, stderr)
            }
        }
        ConfigCommand::Set(_) => emit_not_implemented(
            cli,
            "config set",
            "Persistent settings mutation over SQLite/IPC is not wired yet.",
            stderr,
        ),
    }
}

fn handle_send_stub<WErr: Write>(cli: &Cli, args: &SendArgs, stderr: &mut WErr) -> CliExitCode {
    if args.detach {
        let err = CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "`--detach` requires attaching to a persistent `desktop` or `daemon` host (start one with `omnidrop daemon start`)",
        );
        return emit_core_error(cli, &err, stderr);
    }
    emit_not_implemented(
        cli,
        "transfer send",
        "Transfer transport and discovery execution are not wired yet.",
        stderr,
    )
}

fn handle_receive_stub<WErr: Write>(
    cli: &Cli,
    _args: &ReceiveArgs,
    stderr: &mut WErr,
) -> CliExitCode {
    emit_not_implemented(
        cli,
        "transfer receive",
        "Incoming transfer listener and acceptance workflow are not wired yet.",
        stderr,
    )
}

fn handle_transfer_stub<WErr: Write>(
    cli: &Cli,
    command: &TransferCommand,
    stderr: &mut WErr,
) -> CliExitCode {
    let name = match command {
        TransferCommand::Send(_) => "transfer send",
        TransferCommand::Receive(_) => "transfer receive",
        TransferCommand::List(_) => "transfer list",
        TransferCommand::View(_) => "transfer view",
        TransferCommand::Cancel(_) => "transfer cancel",
        TransferCommand::Clear(_) => "transfer clear",
    };
    emit_not_implemented(
        cli,
        name,
        "Transfer runtime IPC and persistence are not wired yet.",
        stderr,
    )
}

fn handle_device_stub<WErr: Write>(
    cli: &Cli,
    command: &DeviceCommand,
    stderr: &mut WErr,
) -> CliExitCode {
    let name = match command {
        DeviceCommand::List(_) => "device list",
        DeviceCommand::Probe(_) => "device probe",
    };
    emit_not_implemented(
        cli,
        name,
        "Network discovery and direct endpoint probing are not wired yet.",
        stderr,
    )
}

fn handle_web_stub<WErr: Write>(cli: &Cli, command: &WebCommand, stderr: &mut WErr) -> CliExitCode {
    if let WebCommand::Create(args) = command {
        if args.detach {
            let err = CoreError::new(
                ErrorCode::RuntimeDetachUnsupported,
                "`web create --detach` requires attaching to a persistent `desktop` or `daemon` host",
            );
            return emit_core_error(cli, &err, stderr);
        }
    }
    let name = match command {
        WebCommand::Create(_) => "web create",
        WebCommand::Approve(_) => "web approve",
        WebCommand::Reject(_) => "web reject",
        WebCommand::Close(_) => "web close",
        WebCommand::List(_) => "web list",
    };
    emit_not_implemented(
        cli,
        name,
        "Clientless browser WebSession host is not wired yet.",
        stderr,
    )
}

fn handle_pair_stub<WErr: Write>(
    cli: &Cli,
    command: &PairCommand,
    stderr: &mut WErr,
) -> CliExitCode {
    if let PairCommand::Join(args) = command {
        if args.no_wait {
            let err = CoreError::new(
                ErrorCode::RuntimeDetachUnsupported,
                "`pair join --no-wait` requires attaching to a persistent `desktop` or `daemon` host",
            );
            return emit_core_error(cli, &err, stderr);
        }
    }
    let name = match command {
        PairCommand::Create(_) => "pair create",
        PairCommand::Join(_) => "pair join",
        PairCommand::Confirm(_) => "pair confirm",
        PairCommand::Reject(_) => "pair reject",
    };
    emit_not_implemented(
        cli,
        name,
        "Pairing handshake and SAS verification are not wired yet.",
        stderr,
    )
}

fn handle_trust_stub<WErr: Write>(
    cli: &Cli,
    command: &TrustCommand,
    stderr: &mut WErr,
) -> CliExitCode {
    let name = match command {
        TrustCommand::List(_) => "trust list",
        TrustCommand::Set(_) => "trust set",
        TrustCommand::Remove(_) => "trust remove",
    };
    emit_not_implemented(
        cli,
        name,
        "Persistent TrustRecord storage is not wired yet.",
        stderr,
    )
}

fn handle_daemon_stub<WErr: Write>(
    cli: &Cli,
    command: &DaemonCommand,
    stderr: &mut WErr,
) -> CliExitCode {
    match command {
        DaemonCommand::Status | DaemonCommand::Stop(_) => {
            let err = CoreError::new(
                ErrorCode::RuntimeIpcUnavailable,
                "no active local OmniDrop runtime IPC endpoint is running",
            );
            emit_core_error(cli, &err, stderr)
        }
        DaemonCommand::Start(_) => emit_not_implemented(
            cli,
            "daemon start",
            "Headless daemon IPC listener and exclusive runtime.lock host are not wired yet.",
            stderr,
        ),
    }
}

fn project_object(value: &Value, fields: &[String]) -> Value {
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

fn write_projected_json_object<WOut: Write, WErr: Write>(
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

fn write_projected_json_array<WOut: Write, WErr: Write>(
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

fn emit_core_error<WErr: Write>(cli: &Cli, err: &CoreError, stderr: &mut WErr) -> CliExitCode {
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

fn emit_not_implemented<WErr: Write>(
    cli: &Cli,
    command: &str,
    detail: &str,
    stderr: &mut WErr,
) -> CliExitCode {
    let err = CoreError::new(
        ErrorCode::InternalError,
        format!("`omnidrop {command}` is not yet implemented: {detail}"),
    );
    emit_core_error(cli, &err, stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec(argv: &[&str], is_tty: bool) -> (CliExitCode, String, String) {
        let cli = Cli::try_parse_from(argv).expect("cli parse should succeed");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_cli(&cli, is_tty, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn version_command_prints_versions_and_supports_json_projection() {
        let (code, out, err) = exec(&["omnidrop", "version"], false);
        assert_eq!(code, CliExitCode::Success);
        assert!(out.contains("omnidrop "));
        assert!(out.contains(&format!("protocol v{PROTOCOL_VERSION}")));
        assert!(err.is_empty());

        let (code, out, err) = exec(
            &[
                "omnidrop",
                "version",
                "--json",
                "cli_version,protocol_version",
            ],
            false,
        );
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["cli_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(parsed["protocol_version"], PROTOCOL_VERSION);
        assert!(parsed.get("engine_version").is_none());
    }

    #[test]
    fn adapter_list_uses_runtime_engine_and_honors_stream_discipline() {
        let (code, out, err) = exec(&["omnidrop", "adapter", "list"], false);
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].starts_with("omnidrop\ttrue\tavailable\t"));

        let (code, out, err) = exec(
            &["omnidrop", "adapter", "list", "--json", "protocol,enabled"],
            false,
        );
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), 4);
        assert_eq!(parsed[0]["protocol"], "omnidrop");
        assert_eq!(parsed[0]["enabled"], true);
    }

    #[test]
    fn adapter_disable_omnidrop_returns_usage_error() {
        let (code, out, err) = exec(&["omnidrop", "adapter", "disable", "omnidrop"], false);
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("INVALID_ARGUMENT"));
    }

    #[test]
    fn status_command_succeeds_without_leaking_private_key_ref() {
        let (code, out, err) = exec(&["omnidrop", "status"], true);
        assert_eq!(code, CliExitCode::Success);
        assert!(err.is_empty());
        assert!(out.contains("cli_ephemeral"));
        assert!(!out.contains("private_key_ref"));
    }

    #[test]
    fn flag_validation_errors_return_usage_error_exit_code() {
        let (code, out, err) = exec(&["omnidrop", "status", "-q", ".epoch"], false);
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("--jq"));

        let (code, out, err) = exec(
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
        );
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("--template"));

        let (code, out, err) = exec(&["omnidrop", "send", "-", "--pin-stdin"], false);
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("--pin-stdin"));
    }

    #[test]
    fn detach_in_ephemeral_mode_returns_runtime_detach_unsupported() {
        let (code, out, err) = exec(&["omnidrop", "send", "./a.txt", "--detach"], false);
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("RUNTIME_DETACH_UNSUPPORTED"));
    }

    #[test]
    fn invalid_tcp_ipc_endpoint_is_rejected_with_usage_error() {
        let (code, out, err) = exec(
            &["omnidrop", "--ipc", "tcp://127.0.0.1:9000", "status"],
            false,
        );
        assert_eq!(code, CliExitCode::UsageError);
        assert!(out.is_empty());
        assert!(err.contains("INVALID_ARGUMENT"));
    }
}
