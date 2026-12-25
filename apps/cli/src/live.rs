//! Live event-driven CLI workflows for `device`, `send`, `receive`, and `web`.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dazzdrop_core::{
    ChannelKind, ConflictPolicy, CoreError, CoreResult, ErrorCode, ItemKind, ProtocolKind,
    RuntimeOwnerKind, TransferState, WebSessionMode,
};
use dazzdrop_protocol::{ControlMethod, EventEnvelope, EventKind};
use dazzdrop_storage::DataDirLayout;
use serde_json::{json, Value};

use crate::cli::{
    Cli, DeviceArgs, DeviceCommand, DeviceListArgs, DevicePairArgs, DeviceProbeArgs, JsonOutput,
    ReceiveArgs, SendArgs, WebArgs, WebCommand, WebCreateArgs, WebPeerArgs,
};
use crate::exit_code::CliExitCode;
use crate::session::{
    canonicalize_local_path, canonicalize_source_path_no_symlink, wait_for_termination_signal,
    CliRuntime,
};
use crate::{
    emit_core_error, epoch_json_value, handle_device_trust, parse_protocol_key,
    read_pin_from_stdin, write_json_array, write_json_object, write_ndjson_line,
    DEVICE_JSON_FIELDS, EVENT_JSON_FIELDS, PAIR_CONFIRM_JSON_FIELDS, PAIR_CREATE_JSON_FIELDS,
    PAIR_JOIN_JSON_FIELDS, PAIR_REJECT_JSON_FIELDS, TRANSFER_JSON_FIELDS, WEB_JSON_FIELDS,
};

/// Maximum duration to wait for a `RuntimeSnapshot` immediately after
/// `events.subscribe` before continuing to live events.
const SNAPSHOT_WAIT_TIMEOUT: Duration = Duration::from_secs(3);

// -----------------------------------------------------------------------------
// Device commands (`device` [default: list], `list`/`ls`, `pair`, `trust`, `probe`)
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_device<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &DeviceArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    match &args.command {
        None => {
            handle_device_list(
                cli,
                &args.list,
                layout,
                explicit_ipc,
                is_tty,
                stdout,
                stderr,
            )
            .await
        }
        Some(DeviceCommand::List(list_args)) => {
            handle_device_list(cli, list_args, layout, explicit_ipc, is_tty, stdout, stderr).await
        }
        Some(DeviceCommand::Pair(pair_args)) => {
            handle_device_pair(
                cli,
                pair_args,
                layout,
                explicit_ipc,
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
        Some(DeviceCommand::Trust(trust_args)) => {
            let runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await
            {
                Ok(rt) => rt,
                Err(err) => return emit_core_error(cli, &err, stderr),
            };
            let code = handle_device_trust(
                cli,
                trust_args,
                &runtime,
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await;
            let _ = runtime.finish().await;
            code
        }
        Some(DeviceCommand::Probe(probe_args)) => {
            handle_device_probe(
                cli,
                probe_args,
                layout,
                explicit_ipc,
                is_tty,
                stdout,
                stderr,
            )
            .await
        }
    }
}

async fn handle_device_list<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &DeviceListArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let allowed_fields = if args.watch {
        EVENT_JSON_FIELDS
    } else {
        DEVICE_JSON_FIELDS
    };
    let json_out = match cli.parse_json_output(allowed_fields) {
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

    if !runtime.is_attached() {
        let _ = runtime.call(ControlMethod::DiscoveryStart, None).await;
        if let Some(secs) = args.wait {
            if secs > 0 {
                tokio::time::sleep(Duration::from_secs(secs)).await;
            }
        }
    }
    if args.refresh {
        let _ = runtime.call(ControlMethod::DiscoveryRefresh, None).await;
    }

    let exit_code = if args.watch {
        handle_device_watch(
            cli,
            &mut runtime,
            args.protocol,
            json_out.as_ref(),
            stdout,
            stderr,
        )
        .await
    } else {
        match runtime
            .call(
                ControlMethod::DiscoveryListDevices,
                Some(json!({ "include_offline_trusted": args.all })),
            )
            .await
        {
            Ok(val) => {
                let mut devices: Vec<Value> = val
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(enrich_device_json)
                    .collect();
                if let Some(proto_arg) = args.protocol {
                    let proto: ProtocolKind = proto_arg.into();
                    let proto_str = proto.as_str();
                    devices.retain(|d| {
                        d["supported_protocols"]
                            .as_array()
                            .is_some_and(|arr| arr.iter().any(|p| p == proto_str))
                    });
                }
                if let Some(limit) = args.limit {
                    devices.truncate(limit as usize);
                }

                if let Some(ref json_out) = json_out {
                    write_json_array(&devices, json_out, stdout, stderr)
                } else {
                    write_device_list(&devices, is_tty, stdout);
                    CliExitCode::Success
                }
            }
            Err(err) => emit_core_error(cli, &err, stderr),
        }
    };

    let _ = runtime.finish().await;
    exit_code
}

async fn handle_device_probe<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &DeviceProbeArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let json_out = match cli.parse_json_output(DEVICE_JSON_FIELDS) {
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

    let requested_protocol = args.protocol.map(ProtocolKind::from);
    let exit_code = match validate_probe_endpoint(&args.endpoint, requested_protocol) {
        Ok(effective_protocol) => {
            let mut params = json!({ "endpoint": args.endpoint.trim() });
            if let Some(proto) = effective_protocol {
                params["protocol"] = json!(proto);
            }
            if let Some(ref expected) = args.expected_device_id {
                params["expected_device_id"] = json!(expected);
            }
            match runtime
                .call(ControlMethod::DiscoveryProbeEndpoint, Some(params))
                .await
            {
                Ok(val) => {
                    let enriched = enrich_device_json(val);
                    if let Some(ref json_out) = json_out {
                        write_json_object(&enriched, json_out, stdout, stderr)
                    } else {
                        write_single_device(&enriched, is_tty, stdout);
                        CliExitCode::Success
                    }
                }
                Err(err) => {
                    emit_key_mismatch_details_if_any(&err, stderr);
                    emit_core_error(cli, &err, stderr)
                }
            }
        }
        Err(err) => emit_core_error(cli, &err, stderr),
    };

    let _ = runtime.finish().await;
    exit_code
}

async fn handle_device_watch<WOut: Write, WErr: Write>(
    cli: &Cli,
    runtime: &mut CliRuntime,
    protocol_filter: Option<crate::cli::ProtocolArg>,
    json_out: Option<&JsonOutput>,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Err(err) = runtime.subscribe_events(false).await {
        return emit_core_error(cli, &err, stderr);
    }

    let proto_str = protocol_filter.map(|p| ProtocolKind::from(p).as_str());

    loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                return CliExitCode::Cancelled;
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    let _ = writeln!(stderr, "Local DazzDrop runtime IPC stream closed.");
                    return CliExitCode::RuntimeError;
                };
                if is_owner_shutting_down(&ev) {
                    let _ = writeln!(stderr, "Local DazzDrop runtime host is shutting down.");
                    return CliExitCode::RuntimeError;
                }
                if !matches!(
                    ev.event,
                    EventKind::DeviceDiscovered | EventKind::DeviceUpdated | EventKind::DeviceLost
                ) {
                    continue;
                }
                if let Some(expected_proto) = proto_str {
                    if ev.event != EventKind::DeviceLost {
                        let matches_proto = ev.payload["device"]["supported_protocols"]
                            .as_array()
                            .is_some_and(|arr| arr.iter().any(|p| p == expected_proto));
                        if !matches_proto {
                            continue;
                        }
                    }
                }
                if let Some(json_out) = json_out {
                    let ev_val = json!({
                        "epoch": epoch_json_value(&ev.epoch),
                        "seq": ev.seq,
                        "timestamp": ev.timestamp,
                        "event": ev.event,
                        "payload": ev.payload,
                    });
                    let _ = write_ndjson_line(&ev_val, json_out, stdout, stderr);
                } else if ev.event == EventKind::DeviceLost {
                    let _ = writeln!(
                        stdout,
                        "lost\t{}\t{}",
                        ev.payload["device_id"].as_str().unwrap_or(""),
                        ev.payload["reason"].as_str().unwrap_or(""),
                    );
                    let _ = stdout.flush();
                } else {
                    let dev = enrich_device_json(ev.payload["device"].clone());
                    let _ = writeln!(
                        stdout,
                        "{}\t{}\t{}\t{}\t{}\t{}",
                        ev.event,
                        dev["device_id"].as_str().unwrap_or(""),
                        dev["display_name"].as_str().unwrap_or(""),
                        format_supported_protocols(&dev),
                        dev["trust_level"].as_str().unwrap_or(""),
                        dev["address_hint"].as_str().unwrap_or(""),
                    );
                    let _ = stdout.flush();
                }
            }
        }
    }
}

/// Adds a convenience top-level `"address_hint"` string (or null) derived from
/// the preferred/dazzdrop endpoint.
pub(crate) fn enrich_device_json(mut val: Value) -> Value {
    if let Value::Object(ref mut map) = val {
        if !map.contains_key("address_hint") {
            let preferred = map
                .get("preferred_protocol")
                .and_then(Value::as_str)
                .map(str::to_string);
            let addr = map
                .get("endpoints")
                .and_then(Value::as_array)
                .and_then(|eps| {
                    preferred
                        .as_deref()
                        .and_then(|pref| {
                            eps.iter()
                                .find(|e| e["protocol"].as_str() == Some(pref))
                                .and_then(|e| e["address_hint"].as_str())
                        })
                        .or_else(|| eps.iter().find_map(|e| e["address_hint"].as_str()))
                })
                .map(|s| Value::String(s.to_string()))
                .unwrap_or(Value::Null);
            map.insert("address_hint".to_string(), addr);
        }
    }
    val
}

fn format_supported_protocols(dev: &Value) -> String {
    dev["supported_protocols"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(",")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dev["preferred_protocol"].as_str().unwrap_or("").to_string())
}

fn write_device_list<WOut: Write>(devices: &[Value], is_tty: bool, stdout: &mut WOut) {
    if is_tty {
        if devices.is_empty() {
            let _ = writeln!(stdout, "No devices discovered.");
            return;
        }
        let _ = writeln!(
            stdout,
            "{:<36} {:<20} {:<16} {:<10} ADDRESS",
            "DEVICE_ID", "NAME", "PROTOCOLS", "TRUST"
        );
        for d in devices {
            let mismatch = if d["key_mismatch"].as_bool().unwrap_or(false) {
                " [KEY_MISMATCH]"
            } else {
                ""
            };
            let _ = writeln!(
                stdout,
                "{:<36} {:<20} {:<16} {:<10} {}{}",
                d["device_id"].as_str().unwrap_or(""),
                d["display_name"].as_str().unwrap_or(""),
                format_supported_protocols(d),
                d["trust_level"].as_str().unwrap_or(""),
                d["address_hint"].as_str().unwrap_or("-"),
                mismatch
            );
        }
    } else {
        for d in devices {
            let _ = writeln!(
                stdout,
                "{}\t{}\t{}\t{}\t{}",
                d["device_id"].as_str().unwrap_or(""),
                d["display_name"].as_str().unwrap_or(""),
                format_supported_protocols(d),
                d["trust_level"].as_str().unwrap_or(""),
                d["address_hint"].as_str().unwrap_or("")
            );
        }
    }
}

fn write_single_device<WOut: Write>(d: &Value, is_tty: bool, stdout: &mut WOut) {
    if is_tty {
        let _ = writeln!(
            stdout,
            "Device {} ({})",
            d["display_name"].as_str().unwrap_or(""),
            d["device_id"].as_str().unwrap_or("")
        );
        let _ = writeln!(
            stdout,
            "  Protocols:   {} (preferred: {})",
            format_supported_protocols(d),
            d["preferred_protocol"].as_str().unwrap_or("-")
        );
        let _ = writeln!(
            stdout,
            "  Trust:       {}",
            d["trust_level"].as_str().unwrap_or("")
        );
        let _ = writeln!(
            stdout,
            "  Address:     {}",
            d["address_hint"].as_str().unwrap_or("-")
        );
        if let Some(fp) = d["key_fingerprint"].as_str().filter(|s| !s.is_empty()) {
            let _ = writeln!(stdout, "  Fingerprint: {fp}");
        }
    } else {
        let _ = writeln!(
            stdout,
            "{}\t{}\t{}\t{}\t{}",
            d["device_id"].as_str().unwrap_or(""),
            d["display_name"].as_str().unwrap_or(""),
            format_supported_protocols(d),
            d["trust_level"].as_str().unwrap_or(""),
            d["address_hint"].as_str().unwrap_or("")
        );
    }
}

pub(crate) fn looks_like_http_endpoint(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn validate_probe_endpoint(
    raw: &str,
    protocol: Option<ProtocolKind>,
) -> CoreResult<Option<ProtocolKind>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "endpoint must not be empty",
        ));
    }

    if looks_like_http_endpoint(trimmed) {
        if let Some(proto @ (ProtocolKind::Dazzdrop | ProtocolKind::QuickShare)) = protocol {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("{proto} probe expects `host:port`, not an HTTP(S) URL"),
            ));
        }
        let authority = trimmed
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or(""))
            .unwrap_or("");
        if authority.is_empty() || authority.chars().any(char::is_whitespace) {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid HTTP(S) endpoint `{raw}`"),
            ));
        }
        return Ok(Some(protocol.unwrap_or(ProtocolKind::Localsend)));
    }

    if let Some(rest) = trimmed.strip_prefix('#') {
        if let Some(proto) = protocol {
            if proto != ProtocolKind::Dazzdrop {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("{proto} probe does not support `#<last-octet>` shorthand"),
                ));
            }
        }
        let octet_str = rest.split_once(':').map(|(o, _)| o).unwrap_or(rest).trim();
        if octet_str.parse::<u8>().is_err() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid IPv4 last octet `{raw}` (expected `#0`..`#255`)"),
            ));
        }
        if let Some((_, p)) = rest.split_once(':') {
            let parsed_port = p.trim().parse::<u16>().map_err(|_| {
                CoreError::new(
                    ErrorCode::InvalidArgument,
                    format!("invalid port in shorthand endpoint `{raw}`"),
                )
            })?;
            if parsed_port == 0 {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "endpoint port must be in 1..=65535",
                ));
            }
        }
        return Ok(Some(ProtocolKind::Dazzdrop));
    }

    parse_host_port(trimmed)?;
    Ok(protocol)
}

pub(crate) fn parse_host_port(raw: &str) -> CoreResult<(String, u16)> {
    let trimmed = raw.trim();
    if trimmed.contains("://") {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid endpoint `{raw}` (expected `host:port` without URI scheme)"),
        ));
    }
    let (host, port_str) = if let Some(rest) = trimmed.strip_prefix('[') {
        let (h, after) = rest.split_once("]:").ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid endpoint `{raw}` (expected `host:port` or `[ipv6]:port`)"),
            )
        })?;
        (h, after)
    } else {
        trimmed.rsplit_once(':').ok_or_else(|| {
            CoreError::new(
                ErrorCode::InvalidArgument,
                format!("invalid endpoint `{raw}` (expected `host:port`)"),
            )
        })?
    };

    if host.trim().is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid endpoint `{raw}`: host must not be empty"),
        ));
    }
    let port = port_str.parse::<u16>().map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid port `{port_str}` in endpoint `{raw}`"),
        )
    })?;
    if port == 0 {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "port must be greater than zero",
        ));
    }
    Ok((host.to_string(), port))
}

fn looks_like_host_port(raw: &str) -> bool {
    let Ok((host, _port)) = parse_host_port(raw) else {
        return false;
    };
    !matches!(
        host.to_ascii_lowercase().as_str(),
        "dazzdrop" | "localsend" | "quick_share" | "airdrop" | "web_guest"
    )
}

// -----------------------------------------------------------------------------
// Device Pair (`dazzdrop device pair [qr-or-code]`)
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn handle_device_pair<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &DevicePairArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let allowed_fields = if args.confirm.is_some() {
        PAIR_CONFIRM_JSON_FIELDS
    } else if args.reject.is_some() {
        PAIR_REJECT_JSON_FIELDS
    } else if args.target.is_some() {
        PAIR_JOIN_JSON_FIELDS
    } else {
        PAIR_CREATE_JSON_FIELDS
    };
    let json_out = match cli.parse_json_output(allowed_fields) {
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

    let exit_code = if let Some(ref pairing_id) = args.confirm {
        let mut params = json!({ "pairing_id": pairing_id });
        if let Some(ref fp) = args.fingerprint {
            params["expected_key_fingerprint"] = json!(fp);
        }
        match runtime
            .call(ControlMethod::PairingConfirm, Some(params))
            .await
        {
            Ok(val) => {
                if let Some(ref json_out) = json_out {
                    write_json_object(&val, json_out, stdout, stderr)
                } else {
                    write_pair_confirm_output(&val, is_tty, stdout);
                    CliExitCode::Success
                }
            }
            Err(err) => emit_core_error(cli, &err, stderr),
        }
    } else if let Some(ref pairing_id) = args.reject {
        let mut params = json!({ "pairing_id": pairing_id });
        if let Some(ref reason) = args.reason {
            params["reason"] = json!(reason);
        }
        match runtime
            .call(ControlMethod::PairingReject, Some(params))
            .await
        {
            Ok(val) => {
                if let Some(ref json_out) = json_out {
                    write_json_object(&val, json_out, stdout, stderr)
                } else if is_tty {
                    let _ = writeln!(
                        stdout,
                        "Pairing {} rejected.",
                        val["pairing_id"].as_str().unwrap_or(pairing_id)
                    );
                    CliExitCode::Success
                } else {
                    let _ = writeln!(
                        stdout,
                        "{}\t{}",
                        val["pairing_id"].as_str().unwrap_or(pairing_id),
                        val["status"].as_str().unwrap_or("rejected")
                    );
                    CliExitCode::Success
                }
            }
            Err(err) => emit_core_error(cli, &err, stderr),
        }
    } else if let Some(ref target) = args.target {
        handle_pair_join(
            cli,
            target,
            args,
            &mut runtime,
            json_out.as_ref(),
            is_tty,
            non_interactive,
            stdout,
            stderr,
        )
        .await
    } else {
        handle_pair_create(
            cli,
            args,
            &mut runtime,
            json_out.as_ref(),
            is_tty,
            non_interactive,
            stdout,
            stderr,
        )
        .await
    };

    let _ = runtime.finish().await;
    exit_code
}

#[allow(clippy::too_many_arguments)]
async fn handle_pair_create<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &DevicePairArgs,
    runtime: &mut CliRuntime,
    json_out: Option<&JsonOutput>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if args.no_wait && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let err = CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "`device pair --no-wait` requires attaching to a persistent `desktop` or `daemon` host",
        );
        return emit_core_error(cli, &err, stderr);
    }

    let wait_foreground = !args.no_wait && (args.yes || !non_interactive);
    if wait_foreground {
        if let Err(err) = runtime.subscribe_events(false).await {
            return emit_core_error(cli, &err, stderr);
        }
    }

    let mut params = json!({ "allow_relay": args.allow_relay });
    if let Some(ttl) = args.ttl {
        params["ttl_seconds"] = json!(ttl);
    }

    let inv = match runtime
        .call(ControlMethod::PairingCreateInvitation, Some(params))
        .await
    {
        Ok(val) => val,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let pairing_id = inv["pairing_id"].as_str().unwrap_or("").to_string();

    if !wait_foreground {
        if let Some(json_out) = json_out {
            return write_json_object(&inv, json_out, stdout, stderr);
        }
        write_pair_invitation(&inv, is_tty, stdout);
        return CliExitCode::Success;
    }

    // Foreground mode: emit invitation immediately and flush so callers/users can share it.
    if let Some(json_out) = json_out {
        if let Err(code) = write_ndjson_line(&inv, json_out, stdout, stderr) {
            return code;
        }
    } else {
        write_pair_invitation(&inv, is_tty, stdout);
        let _ = stdout.flush();
    }

    if !cli.global.quiet {
        let _ = writeln!(
            stderr,
            "Waiting for peer to join pairing {pairing_id} (Ctrl+C to cancel)..."
        );
        let _ = stderr.flush();
    }

    // Wait for `pairing.requested` matching `pairing_id`.
    let req_payload = loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                let _ = runtime
                    .call(
                        ControlMethod::PairingReject,
                        Some(json!({ "pairing_id": pairing_id })),
                    )
                    .await;
                return CliExitCode::Cancelled;
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    let err = CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local DazzDrop runtime IPC stream closed while waiting for pairing request",
                    );
                    return emit_core_error(cli, &err, stderr);
                };
                if is_owner_shutting_down(&ev) {
                    let err = CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local DazzDrop runtime host is shutting down",
                    );
                    return emit_core_error(cli, &err, stderr);
                }
                match ev.event {
                    EventKind::PairingRequested
                        if ev.payload["pairing_id"].as_str() == Some(pairing_id.as_str()) =>
                    {
                        break ev.payload;
                    }
                    EventKind::PairingFailed
                        if ev.payload["pairing_id"].as_str() == Some(pairing_id.as_str()) =>
                    {
                        let code = parse_error_code_from_value(&ev.payload["error_code"])
                            .unwrap_or(ErrorCode::PairingVerificationFailed);
                        let err = CoreError::new(code, format!("pairing failed: {code}"));
                        return emit_core_error(cli, &err, stderr);
                    }
                    _ => {}
                }
            }
        }
    };

    let peer_name = req_payload["peer_display_name"]
        .as_str()
        .unwrap_or("Unknown Peer");
    let peer_id = req_payload["peer_device_id"].as_str().unwrap_or("");
    let sas_code = req_payload["sas_code"].as_str().unwrap_or("");
    let key_fp = req_payload["key_fingerprint"]
        .as_str()
        .or_else(|| req_payload["peer_key_fingerprint"].as_str())
        .unwrap_or("");

    let _ = writeln!(
        stderr,
        "Incoming pairing request from {peer_name} ({peer_id})"
    );
    let _ = writeln!(stderr, "  SAS Code:    {sas_code}");
    let _ = writeln!(stderr, "  Fingerprint: {key_fp}");
    let _ = stderr.flush();

    let approved = if args.yes {
        true
    } else {
        match prompt_yes_no_with_pairing_events(
            runtime,
            &pairing_id,
            "Confirm SAS code matches peer? [y/N] ",
            stderr,
        )
        .await
        {
            PromptOutcome::Accepted => true,
            PromptOutcome::Rejected => false,
            PromptOutcome::Interrupted => {
                let _ = runtime
                    .call(
                        ControlMethod::PairingReject,
                        Some(json!({ "pairing_id": pairing_id })),
                    )
                    .await;
                return CliExitCode::Cancelled;
            }
            PromptOutcome::RemoteFailed(err) => {
                return emit_core_error(cli, &err, stderr);
            }
        }
    };

    if !approved {
        let _ = runtime
            .call(
                ControlMethod::PairingReject,
                Some(json!({ "pairing_id": pairing_id })),
            )
            .await;
        return CliExitCode::Cancelled;
    }

    let mut confirm_params = json!({ "pairing_id": pairing_id });
    if !key_fp.is_empty() {
        confirm_params["expected_key_fingerprint"] = json!(key_fp);
    }

    let confirm_res = match runtime
        .call(ControlMethod::PairingConfirm, Some(confirm_params))
        .await
    {
        Ok(v) => v,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if confirm_res.get("trust_level").is_some() {
        if let Some(json_out) = json_out {
            let mut done = inv.clone();
            if let Value::Object(ref mut m) = done {
                m.insert("device_id".into(), confirm_res["device_id"].clone());
                m.insert("trust_record".into(), confirm_res.clone());
            }
            let _ = write_ndjson_line(&done, json_out, stdout, stderr);
        } else if !cli.global.quiet {
            let _ = writeln!(stderr, "Pairing completed with {peer_name} ({peer_id}).");
        }
        return CliExitCode::Success;
    }

    match wait_for_pairing_terminal(runtime, &pairing_id).await {
        Ok(completed) => {
            if let Some(json_out) = json_out {
                let mut done = inv;
                if let Value::Object(ref mut m) = done {
                    m.insert("device_id".into(), completed["device_id"].clone());
                    m.insert("trust_record".into(), completed["trust_record"].clone());
                }
                let _ = write_ndjson_line(&done, json_out, stdout, stderr);
            } else if !cli.global.quiet {
                let _ = writeln!(stderr, "Pairing completed with {peer_name} ({peer_id}).");
            }
            CliExitCode::Success
        }
        Err(err) => {
            if err.code == ErrorCode::TransferCancelledLocal {
                let _ = runtime
                    .call(
                        ControlMethod::PairingReject,
                        Some(json!({ "pairing_id": pairing_id })),
                    )
                    .await;
                return CliExitCode::Cancelled;
            }
            emit_core_error(cli, &err, stderr)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_pair_join<WOut: Write, WErr: Write>(
    cli: &Cli,
    raw_target: &str,
    args: &DevicePairArgs,
    runtime: &mut CliRuntime,
    json_out: Option<&JsonOutput>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if args.no_wait && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let err = CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "`device pair <target> --no-wait` requires attaching to a persistent `desktop` or `daemon` host",
        );
        return emit_core_error(cli, &err, stderr);
    }

    if !args.no_wait && non_interactive && !args.yes {
        let err = CoreError::new(
            ErrorCode::InvalidArgument,
            "`device pair <target>` requires `-y/--yes` or `--no-wait` in non-interactive mode",
        );
        return emit_core_error(cli, &err, stderr);
    }

    if !args.no_wait {
        if let Err(err) = runtime.subscribe_events(false).await {
            return emit_core_error(cli, &err, stderr);
        }
    }

    let target = raw_target.trim();
    let params = if target.starts_with("dazzdrop://") {
        json!({ "qr_payload": target })
    } else if !target.is_empty() && target.chars().all(|c| c.is_ascii_digit() || c == '-') {
        json!({ "pairing_code": target })
    } else {
        json!({ "peer_device_id": target })
    };

    let join_val = match runtime.call(ControlMethod::PairingJoin, Some(params)).await {
        Ok(v) => v,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    let pairing_id = join_val["pairing_id"].as_str().unwrap_or("").to_string();
    let peer_name = join_val["peer_display_name"]
        .as_str()
        .unwrap_or("Unknown Peer");
    let peer_id = join_val["peer_device_id"].as_str().unwrap_or("");
    let sas_code = join_val["sas_code"].as_str().unwrap_or("");
    let key_fp = join_val["key_fingerprint"]
        .as_str()
        .or_else(|| join_val["peer_key_fingerprint"].as_str())
        .unwrap_or("");

    if !cli.global.quiet {
        let _ = writeln!(stderr, "Pairing ID:  {pairing_id}");
        let _ = writeln!(stderr, "Peer:        {peer_name} ({peer_id})");
        let _ = writeln!(stderr, "SAS Code:    {sas_code}");
        let _ = writeln!(stderr, "Fingerprint: {key_fp}");
        let _ = stderr.flush();
    }

    if args.no_wait {
        if let Some(json_out) = json_out {
            return write_json_object(&join_val, json_out, stdout, stderr);
        }
        if is_tty {
            let _ = writeln!(stdout, "Pairing pending: {pairing_id}");
            let _ = writeln!(stdout, "  Peer:        {peer_name} ({peer_id})");
            let _ = writeln!(stdout, "  SAS Code:    {sas_code}");
            let _ = writeln!(stdout, "  Fingerprint: {key_fp}");
        } else {
            let _ = writeln!(stdout, "{pairing_id}\t{peer_id}\t{sas_code}\t{key_fp}");
        }
        return CliExitCode::Success;
    }

    let approved = if args.yes {
        true
    } else {
        match prompt_yes_no_with_pairing_events(
            runtime,
            &pairing_id,
            "Confirm SAS code matches peer? [y/N] ",
            stderr,
        )
        .await
        {
            PromptOutcome::Accepted => true,
            PromptOutcome::Rejected => false,
            PromptOutcome::Interrupted => {
                let _ = runtime
                    .call(
                        ControlMethod::PairingReject,
                        Some(json!({ "pairing_id": pairing_id })),
                    )
                    .await;
                return CliExitCode::Cancelled;
            }
            PromptOutcome::RemoteFailed(err) => {
                return emit_core_error(cli, &err, stderr);
            }
        }
    };

    if !approved {
        let _ = runtime
            .call(
                ControlMethod::PairingReject,
                Some(json!({ "pairing_id": pairing_id })),
            )
            .await;
        return CliExitCode::Cancelled;
    }

    let mut confirm_params = json!({ "pairing_id": pairing_id });
    if !key_fp.is_empty() {
        confirm_params["expected_key_fingerprint"] = json!(key_fp);
    }

    let confirm_res = match runtime
        .call(ControlMethod::PairingConfirm, Some(confirm_params))
        .await
    {
        Ok(v) => v,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if confirm_res.get("trust_level").is_some() {
        return emit_pair_join_completed(&join_val, &confirm_res, json_out, is_tty, stdout, stderr);
    }

    match wait_for_pairing_terminal(runtime, &pairing_id).await {
        Ok(completed) => emit_pair_join_completed(
            &join_val,
            &completed["trust_record"],
            json_out,
            is_tty,
            stdout,
            stderr,
        ),
        Err(err) => {
            if err.code == ErrorCode::TransferCancelledLocal {
                let _ = runtime
                    .call(
                        ControlMethod::PairingReject,
                        Some(json!({ "pairing_id": pairing_id })),
                    )
                    .await;
                return CliExitCode::Cancelled;
            }
            emit_core_error(cli, &err, stderr)
        }
    }
}

fn emit_pair_join_completed<WOut: Write, WErr: Write>(
    join_val: &Value,
    trust_record: &Value,
    json_out: Option<&JsonOutput>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Some(json_out) = json_out {
        let mut merged = join_val.clone();
        if let Value::Object(ref mut m) = merged {
            m.insert(
                "device_id".into(),
                trust_record
                    .get("device_id")
                    .cloned()
                    .unwrap_or_else(|| join_val["peer_device_id"].clone()),
            );
            m.insert("trust_record".into(), trust_record.clone());
        }
        return write_json_object(&merged, json_out, stdout, stderr);
    }
    let dev_id = trust_record["device_id"]
        .as_str()
        .or_else(|| join_val["peer_device_id"].as_str())
        .unwrap_or("");
    let name = trust_record["display_name_snapshot"]
        .as_str()
        .or_else(|| join_val["peer_display_name"].as_str())
        .unwrap_or("");
    let fp = trust_record["key_fingerprint"]
        .as_str()
        .or_else(|| join_val["key_fingerprint"].as_str())
        .unwrap_or("");
    if is_tty {
        let _ = writeln!(stdout, "Paired with {name} ({dev_id}) [{fp}]");
    } else {
        let _ = writeln!(stdout, "{dev_id}\ttrusted\t{fp}");
    }
    CliExitCode::Success
}

async fn wait_for_pairing_terminal(runtime: &CliRuntime, pairing_id: &str) -> CoreResult<Value> {
    loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                return Err(CoreError::new(
                    ErrorCode::TransferCancelledLocal,
                    "pairing cancelled locally",
                ));
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    return Err(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local DazzDrop runtime IPC stream closed while waiting for pairing completion",
                    ));
                };
                if is_owner_shutting_down(&ev) {
                    return Err(CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local DazzDrop runtime host is shutting down",
                    ));
                }
                match ev.event {
                    EventKind::PairingCompleted
                        if ev.payload["pairing_id"].as_str() == Some(pairing_id) =>
                    {
                        return Ok(ev.payload);
                    }
                    EventKind::PairingFailed
                        if ev.payload["pairing_id"].as_str() == Some(pairing_id) =>
                    {
                        let code = parse_error_code_from_value(&ev.payload["error_code"])
                            .unwrap_or(ErrorCode::PairingVerificationFailed);
                        return Err(CoreError::new(code, format!("pairing failed: {code}")));
                    }
                    _ => {}
                }
            }
        }
    }
}

fn write_pair_invitation<WOut: Write>(inv: &Value, is_tty: bool, stdout: &mut WOut) {
    let pairing_id = inv["pairing_id"].as_str().unwrap_or("");
    let pairing_code = inv["pairing_code"].as_str().unwrap_or("");
    let lan_hint = inv["lan_hint"].as_str().unwrap_or("");
    let qr_payload = inv["qr_payload"].as_str().unwrap_or("");
    let expires_at = inv["expires_at"].as_u64().unwrap_or(0);
    if is_tty {
        let _ = writeln!(stdout, "Pairing Invitation");
        let _ = writeln!(stdout, "  Pairing ID:   {pairing_id}");
        let _ = writeln!(stdout, "  Pairing Code: {pairing_code}");
        if !lan_hint.is_empty() {
            let _ = writeln!(stdout, "  LAN Hint:     {lan_hint}");
        }
        let _ = writeln!(stdout, "  QR Payload:   {qr_payload}");
        let _ = writeln!(stdout, "  Expires At:   {expires_at}");
    } else {
        let _ = writeln!(
            stdout,
            "{pairing_id}\t{pairing_code}\t{lan_hint}\t{qr_payload}\t{expires_at}"
        );
    }
}

fn write_pair_confirm_output<WOut: Write>(val: &Value, is_tty: bool, stdout: &mut WOut) {
    if let Some(level) = val["trust_level"].as_str() {
        let dev_id = val["device_id"].as_str().unwrap_or("");
        let fp = val["key_fingerprint"].as_str().unwrap_or("");
        if is_tty {
            let name = val["display_name_snapshot"].as_str().unwrap_or(dev_id);
            let _ = writeln!(stdout, "Paired with {name} ({dev_id}) [{level}] {fp}");
        } else {
            let _ = writeln!(stdout, "{dev_id}\t{level}\t{fp}");
        }
    } else {
        let pid = val["pairing_id"].as_str().unwrap_or("");
        let status = val["status"].as_str().unwrap_or("confirmed_waiting_peer");
        let dev_id = val["device_id"].as_str().unwrap_or("");
        if is_tty {
            let _ = writeln!(stdout, "Pairing {pid}: {status} (peer {dev_id})");
        } else {
            let _ = writeln!(stdout, "{pid}\t{status}\t{dev_id}");
        }
    }
}

// -----------------------------------------------------------------------------
// Live `send`
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_send<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &SendArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdin_is_tty: bool,
    non_interactive: bool,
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

    let mut runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, false).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if args.detach && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let _ = runtime.finish().await;
        let err = CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "`--detach` requires attaching to a persistent `desktop` or `daemon` host (start one with `dazzdrop daemon start`)",
        );
        return emit_core_error(cli, &err, stderr);
    }

    if runtime.is_attached() && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let _ = writeln!(
            stderr,
            "warning: attached to an ephemeral CLI runtime; if its primary command exits this transfer may be interrupted (start `dazzdrop daemon start` for concurrent workflows)"
        );
    }

    let (items, mut temp_guard) = match build_send_items(args, stdin_is_tty) {
        Ok(res) => res,
        Err(err) => {
            let _ = runtime.finish().await;
            return emit_core_error(cli, &err, stderr);
        }
    };
    if args.detach {
        // Detached transfer continues in daemon/desktop after CLI exits, so keep staged temp files.
        temp_guard.disarm();
    }

    let pin = if args.pin_stdin {
        match read_pin_from_stdin() {
            Ok(pin) => Some(pin),
            Err(err) => {
                let _ = runtime.finish().await;
                return emit_core_error(cli, &err, stderr);
            }
        }
    } else {
        args.pin.clone()
    };

    let protocol_override: Option<ProtocolKind> = match args.protocol {
        Some(p) => Some(p.into()),
        None => match std::env::var("DAZZDROP_PROTOCOL") {
            Ok(raw) if !raw.trim().is_empty() => match parse_protocol_key(raw.trim()) {
                Some(p) => Some(p),
                None => {
                    let _ = runtime.finish().await;
                    let err = CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!("invalid DAZZDROP_PROTOCOL `{}`", raw.trim()),
                    );
                    return emit_core_error(cli, &err, stderr);
                }
            },
            _ => None,
        },
    };

    let raw_target_device = args.device.clone().or_else(|| {
        std::env::var("DAZZDROP_DEVICE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    });

    let (resolved_target_device, effective_protocol) = match raw_target_device {
        Some(raw) => match resolve_send_target_device(&runtime, &raw, protocol_override).await {
            Ok((id, eff_proto)) => (Some(id), eff_proto),
            Err(err) => {
                emit_key_mismatch_details_if_any(&err, stderr);
                let _ = runtime.finish().await;
                return emit_core_error(cli, &err, stderr);
            }
        },
        None if args.web_session.is_some() => (None, protocol_override),
        None => {
            if non_interactive || !stdin_is_tty {
                let _ = runtime.finish().await;
                let err = CoreError::new(
                    ErrorCode::InvalidArgument,
                    "missing target device (pass `-d/--to <device>`)",
                );
                return emit_core_error(cli, &err, stderr);
            }
            match pick_device_interactive(&runtime, protocol_override, stderr).await {
                DevicePickerOutcome::Selected(device_id) => (Some(device_id), protocol_override),
                DevicePickerOutcome::Cancelled => {
                    let _ = runtime.finish().await;
                    return CliExitCode::Cancelled;
                }
                DevicePickerOutcome::Error(err) => {
                    let _ = runtime.finish().await;
                    return emit_core_error(cli, &err, stderr);
                }
            }
        }
    };

    // Subscribe to events BEFORE calling `transfer.create_and_send` in foreground mode
    // so fast completions / rejections / progress ticks can never be missed.
    if !args.detach {
        if let Err(err) = runtime.subscribe_events(false).await {
            let _ = runtime.finish().await;
            return emit_core_error(cli, &err, stderr);
        }
    }

    let target_json = json!({
        "peer_device_id": resolved_target_device,
        "web_session_id": args.web_session,
    });
    let mut params = json!({
        "target": target_json,
        "items": items,
        "detach_on_disconnect": args.detach,
    });
    if let Some(proto) = effective_protocol {
        params["protocol"] = json!(proto);
    }
    if let Some(ch) = args.channel {
        let channel: ChannelKind = ch.into();
        params["preferred_channel"] = json!(channel);
    }
    if let Some(ref pin_val) = pin {
        params["verification_pin"] = json!(pin_val);
    }

    let created = match runtime
        .call(ControlMethod::TransferCreateAndSend, Some(params))
        .await
    {
        Ok(val) => val,
        Err(err)
            if matches!(
                err.code,
                ErrorCode::AdapterPinRequired | ErrorCode::AdapterPinInvalid
            ) && !non_interactive
                && stdin_is_tty
                && !args.pin_stdin =>
        {
            match retry_send_with_interactive_pin(
                cli,
                &runtime,
                &target_json,
                &items,
                effective_protocol,
                args.channel.map(ChannelKind::from),
                args.detach,
                err,
                stderr,
            )
            .await
            {
                Ok(val) => val,
                Err(code) => {
                    let _ = runtime.finish().await;
                    return code;
                }
            }
        }
        Err(err) => {
            emit_key_mismatch_details_if_any(&err, stderr);
            let _ = runtime.finish().await;
            return emit_core_error(cli, &err, stderr);
        }
    };

    // `--detach` mode: hand off to persistent host and exit 0 immediately.
    if args.detach {
        let _ = runtime.finish().await;
        return emit_transfer_summary(&created, json_out.as_ref(), is_tty, false, stdout, stderr);
    }

    // If the transfer already reached a terminal state synchronously, emit immediately.
    let created_state = created["state"].as_str().unwrap_or("");
    if is_terminal_state_str(Some(created_state)) {
        let _ = runtime.finish().await;
        if created_state == "completed" {
            return emit_transfer_summary(
                &created,
                json_out.as_ref(),
                is_tty,
                false,
                stdout,
                stderr,
            );
        }
        let err_code = resolve_terminal_error_code(created_state, &created, &created);
        let msg = created["error_message"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("transfer ended in state '{created_state}' ({err_code})"));
        return emit_core_error(cli, &CoreError::new(err_code, msg), stderr);
    }

    // Foreground mode: follow live progress and state transitions until terminal state.
    let transfer_id = created["transfer_id"].as_str().unwrap_or("").to_string();
    let timeout_deadline = args
        .timeout
        .map(|secs| tokio::time::Instant::now() + Duration::from_secs(secs));

    let exit_code = track_transfer_until_terminal(
        cli,
        &runtime,
        &transfer_id,
        timeout_deadline,
        json_out.as_ref(),
        is_tty,
        false,
        false,
        None,
        stdout,
        stderr,
    )
    .await;

    let _ = runtime.finish().await;
    exit_code
}

enum DevicePickerOutcome {
    Selected(String),
    Cancelled,
    Error(CoreError),
}

async fn pick_device_interactive<WErr: Write>(
    runtime: &CliRuntime,
    protocol_filter: Option<ProtocolKind>,
    stderr: &mut WErr,
) -> DevicePickerOutcome {
    if !runtime.is_attached() {
        let _ = runtime.call(ControlMethod::DiscoveryStart, None).await;
        let _ = writeln!(stderr, "Scanning for nearby devices...");
        let _ = stderr.flush();
        tokio::select! {
            _ = wait_for_termination_signal() => return DevicePickerOutcome::Cancelled,
            _ = tokio::time::sleep(Duration::from_millis(1200)) => {}
        }
    }

    let val = match runtime
        .call(
            ControlMethod::DiscoveryListDevices,
            Some(json!({ "include_offline_trusted": false })),
        )
        .await
    {
        Ok(v) => v,
        Err(err) => return DevicePickerOutcome::Error(err),
    };

    let mut devices: Vec<Value> = val
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(enrich_device_json)
        .collect();

    if let Some(proto) = protocol_filter {
        let proto_str = proto.as_str();
        devices.retain(|d| {
            d["supported_protocols"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|p| p == proto_str))
        });
    }

    if devices.is_empty() {
        return DevicePickerOutcome::Error(CoreError::new(
            ErrorCode::PeerNotFound,
            "no nearby devices discovered; pass `-d/--to <host:port>` to target directly",
        ));
    }

    let _ = writeln!(stderr, "Select a target device:");
    for (idx, dev) in devices.iter().enumerate() {
        let name = dev["display_name"].as_str().unwrap_or("Unknown");
        let protos = format_supported_protocols(dev);
        let trust = dev["trust_level"].as_str().unwrap_or("untrusted");
        let _ = writeln!(stderr, "  {}) {}  [{}]  ({})", idx + 1, name, protos, trust);
    }

    loop {
        let _ = write!(
            stderr,
            "Enter number (1-{}, empty or Ctrl+C to cancel): ",
            devices.len()
        );
        let _ = stderr.flush();

        let line = tokio::select! {
            _ = wait_for_termination_signal() => return DevicePickerOutcome::Cancelled,
            res = tokio::task::spawn_blocking(read_pin_line_interactive) => res.ok().flatten(),
        };

        let Some(choice) = line else {
            return DevicePickerOutcome::Cancelled;
        };

        if let Ok(num) = choice.trim().parse::<usize>() {
            if num >= 1 && num <= devices.len() {
                if let Some(id) = devices[num - 1]["device_id"].as_str() {
                    return DevicePickerOutcome::Selected(id.to_string());
                }
            }
        }
        let _ = writeln!(stderr, "Invalid selection '{choice}'.");
    }
}

#[allow(clippy::too_many_arguments)]
async fn retry_send_with_interactive_pin<WErr: Write>(
    cli: &Cli,
    runtime: &CliRuntime,
    target_json: &Value,
    items: &[Value],
    protocol: Option<ProtocolKind>,
    preferred_channel: Option<ChannelKind>,
    detach: bool,
    initial_err: CoreError,
    stderr: &mut WErr,
) -> Result<Value, CliExitCode> {
    let mut draft_params = json!({
        "items": items,
        "detach_on_disconnect": detach,
    });
    if let Some(proto) = protocol {
        draft_params["target_protocol"] = json!(proto);
    }
    let draft = runtime
        .call(ControlMethod::TransferCreateDraft, Some(draft_params))
        .await
        .map_err(|err| emit_core_error(cli, &err, stderr))?;
    let draft_id = draft["transfer_id"].as_str().unwrap_or("").to_string();

    let mut last_err = initial_err;
    loop {
        let _ = writeln!(stderr, "error [{}]: {}", last_err.code, last_err.message);
        let _ = write!(stderr, "Enter receiver PIN (empty or Ctrl+C to cancel): ");
        let _ = stderr.flush();

        let pin_line = tokio::select! {
            _ = wait_for_termination_signal() => None,
            res = tokio::task::spawn_blocking(read_pin_line_interactive) => res.ok().flatten(),
        };

        let Some(entered_pin) = pin_line else {
            let _ = runtime
                .call(
                    ControlMethod::TransferCancel,
                    Some(json!({ "transfer_id": draft_id })),
                )
                .await;
            return Err(CliExitCode::Cancelled);
        };

        let mut submit_params = json!({
            "transfer_id": draft_id,
            "target": target_json,
            "verification_pin": entered_pin,
            "detach_on_disconnect": detach,
        });
        if let Some(proto) = protocol {
            submit_params["protocol"] = json!(proto);
        }
        if let Some(ch) = preferred_channel {
            submit_params["preferred_channel"] = json!(ch);
        }

        match runtime
            .call(ControlMethod::TransferSubmitDraft, Some(submit_params))
            .await
        {
            Ok(val) => return Ok(val),
            Err(err)
                if matches!(
                    err.code,
                    ErrorCode::AdapterPinRequired | ErrorCode::AdapterPinInvalid
                ) =>
            {
                last_err = err;
            }
            Err(err) => {
                let _ = runtime
                    .call(
                        ControlMethod::TransferCancel,
                        Some(json!({ "transfer_id": draft_id })),
                    )
                    .await;
                emit_key_mismatch_details_if_any(&err, stderr);
                return Err(emit_core_error(cli, &err, stderr));
            }
        }
    }
}

fn read_pin_line_interactive() -> Option<String> {
    let mut line = String::new();
    let stdin = io::stdin();
    let mut handle = stdin.lock();
    match handle.read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => {
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.trim().is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Err(_) => None,
    }
}

async fn resolve_send_target_device(
    runtime: &CliRuntime,
    raw: &str,
    protocol_override: Option<ProtocolKind>,
) -> CoreResult<(String, Option<ProtocolKind>)> {
    let trimmed = raw.trim();
    if looks_like_http_endpoint(trimmed) {
        if let Some(proto) = protocol_override {
            if !matches!(proto, ProtocolKind::Localsend | ProtocolKind::Airdrop) {
                return Err(CoreError::new(
                    ErrorCode::AdapterCapabilityUnsupported,
                    format!(
                        "HTTP(S) endpoint '{trimmed}' is only supported for protocols 'localsend' and 'airdrop' (got '{proto}')"
                    ),
                ));
            }
        }
        let target_protocol = protocol_override.unwrap_or(ProtocolKind::Localsend);
        let probed = runtime
            .call(
                ControlMethod::DiscoveryProbeEndpoint,
                Some(json!({
                    "endpoint": trimmed,
                    "protocol": target_protocol,
                })),
            )
            .await?;
        let device_id = probed["device_id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InternalError,
                    format!("probe of '{trimmed}' returned device without device_id"),
                )
            })?;
        return Ok((device_id.to_string(), Some(target_protocol)));
    }

    if looks_like_host_port(trimmed) {
        let mut params = json!({ "endpoint": trimmed });
        if let Some(proto) = protocol_override {
            params["protocol"] = json!(proto);
        }
        let probed = runtime
            .call(ControlMethod::DiscoveryProbeEndpoint, Some(params))
            .await?;
        let device_id = probed["device_id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::new(
                    ErrorCode::InternalError,
                    format!("probe of '{trimmed}' returned device without device_id"),
                )
            })?;
        return Ok((device_id.to_string(), protocol_override));
    }

    let devices_val = runtime
        .call(
            ControlMethod::DiscoveryListDevices,
            Some(json!({ "include_offline_trusted": true })),
        )
        .await?;
    let devices = devices_val.as_array().cloned().unwrap_or_default();

    // 1. Exact `device_id` match wins immediately.
    if devices
        .iter()
        .any(|d| d["device_id"].as_str() == Some(trimmed))
    {
        return Ok((trimmed.to_string(), protocol_override));
    }

    // 2. Exact `display_name` match (preferring online devices if unique).
    let exact_matches: Vec<&Value> = devices
        .iter()
        .filter(|d| d["display_name"].as_str() == Some(trimmed))
        .collect();
    if exact_matches.len() == 1 {
        if let Some(id) = exact_matches[0]["device_id"].as_str() {
            return Ok((id.to_string(), protocol_override));
        }
    } else if exact_matches.len() > 1 {
        let online_matches: Vec<&Value> = exact_matches
            .iter()
            .copied()
            .filter(|d| d["is_online"].as_bool().unwrap_or(false))
            .collect();
        if online_matches.len() == 1 {
            if let Some(id) = online_matches[0]["device_id"].as_str() {
                return Ok((id.to_string(), protocol_override));
            }
        }
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "multiple devices match display name '{trimmed}'; specify a device_id with `-d/--to`"
            ),
        ));
    }

    // 3. No local match — pass through so engine emits canonical `PEER_NOT_FOUND`.
    Ok((trimmed.to_string(), protocol_override))
}

struct TempSendFilesGuard {
    paths: Vec<PathBuf>,
}

impl TempSendFilesGuard {
    fn new() -> Self {
        Self { paths: Vec::new() }
    }

    fn push(&mut self, path: PathBuf) {
        self.paths.push(path);
    }

    fn disarm(&mut self) {
        self.paths.clear();
    }
}

impl Drop for TempSendFilesGuard {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = fs::remove_file(path);
        }
    }
}

fn build_send_items(
    args: &SendArgs,
    stdin_is_tty: bool,
) -> CoreResult<(Vec<Value>, TempSendFilesGuard)> {
    let mut items = Vec::new();
    let mut temp_guard = TempSendFilesGuard::new();
    let mut stdin_consumed = false;

    for raw_path in &args.paths {
        if raw_path == "-" {
            if stdin_consumed {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "stdin payload (`-`) may only be specified once",
                ));
            }
            stdin_consumed = true;
            let (item, temp_path) = read_payload_from_stdin(args.name.as_deref())?;
            if let Some(p) = temp_path {
                temp_guard.push(p);
            }
            items.push(item);
        } else {
            let (canon, is_dir) = canonicalize_source_path_no_symlink(raw_path)?;
            let kind = if is_dir {
                ItemKind::Directory
            } else {
                ItemKind::File
            };
            items.push(json!({
                "kind": kind,
                "source_path": canon,
            }));
        }
    }

    if let Some(ref text) = args.text {
        let content = if text == "-" {
            if stdin_consumed {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "stdin payload (`-`) may only be specified once",
                ));
            }
            stdin_consumed = true;
            read_utf8_payload_from_stdin()?
        } else {
            text.clone()
        };
        items.push(json!({
            "kind": ItemKind::Text,
            "inline_text": content,
        }));
    }

    if let Some(ref link) = args.link {
        let url = if link == "-" {
            if stdin_consumed {
                return Err(CoreError::new(
                    ErrorCode::InvalidArgument,
                    "stdin payload (`-`) may only be specified once",
                ));
            }
            read_utf8_payload_from_stdin()?
        } else {
            link.clone()
        };
        items.push(json!({
            "kind": ItemKind::Link,
            "inline_text": url,
        }));
    }

    if args.clipboard {
        let (clip_item, temp_path) = read_clipboard_payload()?;
        if let Some(p) = temp_path {
            temp_guard.push(p);
        }
        items.push(clip_item);
    }

    // Automatically read piped stdin (UTF-8 text or binary stream) when stdin is not a TTY
    // and no explicit path / `--text` / `--clipboard` payload was given.
    if items.is_empty() && !stdin_is_tty {
        if args.pin_stdin {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "`--pin-stdin` cannot be combined with reading payload from stdin",
            ));
        }
        let (item, temp_path) = read_payload_from_stdin(args.name.as_deref())?;
        if let Some(p) = temp_path {
            temp_guard.push(p);
        }
        items.push(item);
    }

    if items.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "no payload items specified (pass file/folder paths, `--text`, `--clipboard`, or pipe data to stdin)",
        ));
    }

    Ok((items, temp_guard))
}

fn write_temp_staged_file(prefix: &str, file_name: &str, bytes: &[u8]) -> CoreResult<PathBuf> {
    let safe_name = dazzdrop_core::sanitize_relative_path(file_name).map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            format!("invalid filename `{file_name}`"),
        )
    })?;
    if safe_name.contains('/') {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!("filename `{file_name}` must be a single path segment without `/`"),
        ));
    }
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "dazzdrop-{prefix}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).map_err(|err| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!("failed creating temporary staging dir: {err}"),
        )
    })?;
    let path = dir.join(&safe_name);
    fs::write(&path, bytes).map_err(|err| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!("failed writing temporary staged file: {err}"),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(path)
}

fn read_clipboard_payload() -> CoreResult<(Value, Option<PathBuf>)> {
    #[cfg(target_os = "macos")]
    {
        // 1. Check for UTF-8 text on the pasteboard first.
        if let Ok(output) = std::process::Command::new("pbpaste").output() {
            if output.status.success() && !output.stdout.is_empty() {
                if let Ok(text) = String::from_utf8(output.stdout) {
                    if !text.is_empty() {
                        let kind = if text.starts_with("http://") || text.starts_with("https://") {
                            ItemKind::Link
                        } else {
                            ItemKind::Text
                        };
                        return Ok((
                            json!({
                                "kind": kind,
                                "inline_text": text,
                                "is_clipboard_snapshot": true,
                            }),
                            None,
                        ));
                    }
                }
            }
        }

        // 2. Otherwise capture PNG bitmap image from macOS pasteboard (e.g. Cmd+Ctrl+Shift+4).
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let file_name = format!("clipboard-{now_secs}.png");
        let temp_path = write_temp_staged_file("clip", &file_name, &[])?;
        let script = format!(
            "try\n\
             set imgData to the clipboard as «class PNGf»\n\
             set fRef to open for access POSIX file \"{}\" with write permission\n\
             set eof fRef to 0\n\
             write imgData to fRef\n\
             close access fRef\n\
             on error errMsg\n\
             try\n\
             close access POSIX file \"{}\"\n\
             end try\n\
             error errMsg\n\
             end try",
            temp_path.display(),
            temp_path.display()
        );
        let status = std::process::Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output();
        if let Ok(out) = status {
            if out.status.success() {
                if let Ok(meta) = fs::metadata(&temp_path) {
                    if meta.len() > 0 {
                        let canon = temp_path
                            .canonicalize()
                            .unwrap_or_else(|_| temp_path.clone());
                        return Ok((
                            json!({
                                "kind": ItemKind::File,
                                "name": file_name,
                                "source_path": canon.display().to_string(),
                                "mime_type": "image/png",
                                "is_clipboard_snapshot": true,
                            }),
                            Some(temp_path),
                        ));
                    }
                }
            }
        }
        let _ = fs::remove_file(&temp_path);
        Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "clipboard does not contain sendable text, link, or PNG image",
        ))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(CoreError::new(
            ErrorCode::AdapterCapabilityUnsupported,
            "`--clipboard` snapshot capture is not available in headless CLI mode on this platform",
        ))
    }
}

fn read_payload_from_stdin(explicit_name: Option<&str>) -> CoreResult<(Value, Option<PathBuf>)> {
    let mut buf = Vec::new();
    io::stdin().read_to_end(&mut buf).map_err(|err| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!("failed to read payload from stdin: {err}"),
        )
    })?;
    if buf.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "stdin payload must not be empty",
        ));
    }

    if let Some(name) = explicit_name {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "`--name` must not be empty",
            ));
        }
        let path = write_temp_staged_file("stdin", trimmed, &buf)?;
        let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
        return Ok((
            json!({
                "kind": ItemKind::File,
                "name": trimmed,
                "source_path": canon.display().to_string(),
            }),
            Some(path),
        ));
    }

    match String::from_utf8(buf) {
        Ok(text) => Ok((
            json!({
                "kind": ItemKind::Text,
                "inline_text": text,
            }),
            None,
        )),
        Err(err) => {
            let bytes = err.into_bytes();
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let default_name = format!("stdin-{now_secs}.bin");
            let path = write_temp_staged_file("stdin", &default_name, &bytes)?;
            let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
            Ok((
                json!({
                    "kind": ItemKind::File,
                    "name": default_name,
                    "source_path": canon.display().to_string(),
                }),
                Some(path),
            ))
        }
    }
}

fn read_utf8_payload_from_stdin() -> CoreResult<String> {
    let mut buf = Vec::new();
    io::stdin().read_to_end(&mut buf).map_err(|err| {
        CoreError::new(
            ErrorCode::StorageIoError,
            format!("failed to read payload from stdin: {err}"),
        )
    })?;
    let text = String::from_utf8(buf).map_err(|_| {
        CoreError::new(
            ErrorCode::InvalidArgument,
            "stdin payload must be valid UTF-8 text or a link; pass file paths for binary data",
        )
    })?;
    if text.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "stdin payload must not be empty",
        ));
    }
    Ok(text)
}

// -----------------------------------------------------------------------------
// Live `receive`
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct QueuedOffer {
    transfer: Value,
    peer_device: Option<Value>,
    verification_code: Option<String>,
    auto_accepted: bool,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_receive<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &ReceiveArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    non_interactive: bool,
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

    let receive_dir_raw = args.dir.clone().or_else(|| {
        std::env::var("DAZZDROP_RECEIVE_DIR")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    });
    let canonical_receive_dir = match receive_dir_raw.as_deref() {
        Some(raw) => match canonicalize_local_path(raw) {
            Ok(dir) => Some(dir),
            Err(err) => return emit_core_error(cli, &err, stderr),
        },
        None => None,
    };

    if non_interactive && !args.yes {
        let err = CoreError::new(
            ErrorCode::InvalidArgument,
            "`receive` requires explicit `-y/--yes` in non-interactive mode (applies to this invocation only)",
        );
        return emit_core_error(cli, &err, stderr);
    }

    // `receive` always attaches with `claims_incoming_ui = true`.
    let mut runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, true).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if runtime.is_attached() && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let _ = writeln!(
            stderr,
            "warning: attached to an ephemeral CLI runtime; start `dazzdrop daemon start` for concurrent receive workflows"
        );
    }
    if !runtime.is_attached() {
        let _ = runtime.call(ControlMethod::DiscoveryStart, None).await;
    }

    if let Err(err) = runtime.subscribe_events(true).await {
        let _ = runtime.finish().await;
        return emit_core_error(cli, &err, stderr);
    }

    let mut pending_offers: VecDeque<QueuedOffer> = VecDeque::new();
    let mut seen_offer_ids: HashSet<String> = HashSet::new();

    if let Some(ref tid) = args.transfer_id {
        match runtime
            .call(
                ControlMethod::TransferGet,
                Some(json!({ "transfer_id": tid })),
            )
            .await
        {
            Ok(tr_val) => {
                if tr_val["state"].as_str() == Some("waiting_acceptance") {
                    seen_offer_ids.insert(tid.clone());
                    let verification_code = extract_verification_code(&tr_val, None);
                    pending_offers.push_back(QueuedOffer {
                        transfer: tr_val,
                        peer_device: None,
                        verification_code,
                        auto_accepted: false,
                    });
                } else {
                    let err = CoreError::new(
                        ErrorCode::InvalidStateTransition,
                        format!(
                            "transfer '{}' is in state '{}', not 'waiting_acceptance'",
                            tid,
                            tr_val["state"].as_str().unwrap_or("unknown")
                        ),
                    );
                    let _ = runtime.finish().await;
                    return emit_core_error(cli, &err, stderr);
                }
            }
            Err(err) => {
                let _ = runtime.finish().await;
                return emit_core_error(cli, &err, stderr);
            }
        }
    }

    // Consume initial `runtime.snapshot` to capture already-pending `waiting_acceptance` offers
    // without missing any newly arriving `transfer.offer_received` events.
    if let Ok(Some(first_ev)) =
        tokio::time::timeout(SNAPSHOT_WAIT_TIMEOUT, runtime.recv_event()).await
    {
        if first_ev.event == EventKind::RuntimeSnapshot {
            if let Some(active) = first_ev.payload["active_transfers"].as_array() {
                for tr in active {
                    if tr["direction"].as_str() == Some("incoming")
                        && tr["state"].as_str() == Some("waiting_acceptance")
                    {
                        if let Some(tid) = tr["transfer_id"].as_str() {
                            if seen_offer_ids.insert(tid.to_string()) {
                                let verification_code = extract_verification_code(tr, None);
                                pending_offers.push_back(QueuedOffer {
                                    transfer: tr.clone(),
                                    peer_device: None,
                                    verification_code,
                                    auto_accepted: false,
                                });
                            }
                        }
                    }
                }
            }
        } else if first_ev.event == EventKind::TransferOfferReceived {
            push_offer_event(&first_ev.payload, &mut pending_offers, &mut seen_offer_ids);
        }
    }

    let timeout_deadline = args
        .timeout
        .map(|secs| tokio::time::Instant::now() + Duration::from_secs(secs));

    if !cli.global.quiet && pending_offers.is_empty() {
        let _ = writeln!(
            stderr,
            "Waiting for incoming transfer offer (Ctrl+C to cancel)..."
        );
        let _ = stderr.flush();
    }

    let exit_code = loop {
        let offer = match pop_matching_offer(&mut pending_offers, args) {
            Some(found) => found,
            None => {
                let next_offer = wait_for_next_matching_offer(
                    cli,
                    &runtime,
                    args,
                    timeout_deadline,
                    &mut seen_offer_ids,
                    stderr,
                )
                .await;
                match next_offer {
                    Ok(found) => found,
                    Err(code) => break code,
                }
            }
        };

        let transfer_id = offer.transfer["transfer_id"]
            .as_str()
            .unwrap_or("")
            .to_string();

        if !offer.auto_accepted {
            let verification_code = offer
                .verification_code
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    offer.transfer["verification_code"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                });

            if let Some(expected_code) = verification_code {
                if let Some(given) = args.verify_code.as_deref() {
                    if given.trim() != expected_code {
                        let err = CoreError::new(
                            ErrorCode::PairingVerificationFailed,
                            "provided `--verify-code` does not match incoming offer verification_code",
                        );
                        break emit_core_error(cli, &err, stderr);
                    }
                } else if non_interactive && !args.yes {
                    let err = CoreError::new(
                        ErrorCode::InvalidArgument,
                        "incoming transfer requires `--verify-code <code>` or `-y/--yes` in non-interactive mode",
                    );
                    break emit_core_error(cli, &err, stderr);
                }
            }

            if !cli.global.quiet {
                let sender_name = offer.transfer["peer_display_name"]
                    .as_str()
                    .or_else(|| {
                        offer
                            .peer_device
                            .as_ref()
                            .and_then(|d| d["display_name"].as_str())
                    })
                    .unwrap_or("Unknown Peer");
                let sender_id = offer.transfer["peer_device_id"].as_str().unwrap_or("");
                let proto = offer.transfer["protocol"].as_str().unwrap_or("dazzdrop");
                let item_count = offer.transfer["item_count"].as_u64().unwrap_or(0);
                let total_bytes = offer.transfer["total_bytes"].as_u64().unwrap_or(0);
                let _ = writeln!(
                    stderr,
                    "Incoming transfer {transfer_id} from {sender_name} ({sender_id}) via {proto}: {item_count} item(s), {total_bytes} bytes"
                );
            }
            if let Some(code) = verification_code {
                if args.yes {
                    let _ = writeln!(
                        stderr,
                        "Verification code: {code} — accepting transfer (--yes)"
                    );
                } else {
                    let _ = writeln!(
                        stderr,
                        "Verification code: {code} — confirm it matches the sender"
                    );
                }
            }
            let _ = stderr.flush();

            let decision = if args.yes {
                OfferPromptDecision::Accept
            } else {
                prompt_accept_offer_with_events(
                    &runtime,
                    &transfer_id,
                    verification_code,
                    &mut pending_offers,
                    &mut seen_offer_ids,
                    stderr,
                )
                .await
            };

            match decision {
                OfferPromptDecision::Accept => {}
                OfferPromptDecision::Reject => {
                    let _ = runtime
                        .call(
                            ControlMethod::TransferReject,
                            Some(json!({ "transfer_id": transfer_id })),
                        )
                        .await;
                    if !args.watch {
                        break CliExitCode::Cancelled;
                    }
                    continue;
                }
                OfferPromptDecision::Interrupted => {
                    break CliExitCode::Cancelled;
                }
                OfferPromptDecision::AlreadyHandledExternally => {
                    if !args.watch {
                        break CliExitCode::Success;
                    }
                    continue;
                }
                OfferPromptDecision::RuntimeClosed(err) => {
                    break emit_core_error(cli, &err, stderr);
                }
            }

            // Single-invocation `transfer.accept` — NEVER mutates `ReceiveSettings`!
            let mut accept_params = json!({
                "transfer_id": transfer_id,
            });
            if let Some(ref dir) = canonical_receive_dir {
                accept_params["receive_directory"] = json!(dir);
            }
            if let Some(conflict) = args.conflict {
                let policy: ConflictPolicy = conflict.into();
                accept_params["conflict_policy"] = json!(policy);
            }
            if args.verify_code.is_some() || verification_code.is_some() {
                accept_params["verification_code_confirmed"] = json!(true);
            }
            if let Some(ref selected_ids) = args.select {
                accept_params["accepted_item_ids"] = json!(selected_ids);
            }

            if let Err(err) = runtime
                .call(ControlMethod::TransferAccept, Some(accept_params))
                .await
            {
                if matches!(
                    err.code,
                    ErrorCode::StaleOperationRejected | ErrorCode::InvalidStateTransition
                ) {
                    // Single-winner arbitration: silently dismiss when another client won.
                    if !args.watch {
                        break CliExitCode::Success;
                    }
                    continue;
                }
                break emit_core_error(cli, &err, stderr);
            }
        }

        let code = track_transfer_until_terminal(
            cli,
            &runtime,
            &transfer_id,
            timeout_deadline,
            json_out.as_ref(),
            is_tty,
            args.watch,
            args.fail_on_skip,
            Some((&mut pending_offers, &mut seen_offer_ids)),
            stdout,
            stderr,
        )
        .await;

        if !args.watch {
            break code;
        }
        if code == CliExitCode::Cancelled || code == CliExitCode::Timeout {
            break code;
        }
    };

    let _ = runtime.finish().await;
    exit_code
}

fn extract_verification_code(transfer: &Value, payload: Option<&Value>) -> Option<String> {
    transfer["verification_code"]
        .as_str()
        .or_else(|| payload.and_then(|p| p["verification_code"].as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn push_offer_event(
    payload: &Value,
    pending: &mut VecDeque<QueuedOffer>,
    seen: &mut HashSet<String>,
) {
    let transfer = &payload["transfer"];
    let Some(tid) = transfer["transfer_id"].as_str() else {
        return;
    };
    if seen.insert(tid.to_string()) {
        let verification_code = extract_verification_code(transfer, Some(payload));
        pending.push_back(QueuedOffer {
            transfer: transfer.clone(),
            peer_device: payload.get("peer_device").cloned(),
            verification_code,
            auto_accepted: payload["auto_accepted"].as_bool().unwrap_or(false),
        });
    }
}

fn offer_matches_filters(offer: &QueuedOffer, args: &ReceiveArgs) -> bool {
    if let Some(ref tid) = args.transfer_id {
        if offer.transfer["transfer_id"].as_str() != Some(tid.as_str()) {
            return false;
        }
    }
    if let Some(ref from) = args.from {
        let from_trimmed = from.trim();
        let peer_id_match = offer.transfer["peer_device_id"].as_str() == Some(from_trimmed)
            || offer
                .peer_device
                .as_ref()
                .and_then(|d| d["device_id"].as_str())
                == Some(from_trimmed);
        let peer_name_match = offer.transfer["peer_display_name"].as_str() == Some(from_trimmed)
            || offer
                .peer_device
                .as_ref()
                .and_then(|d| d["display_name"].as_str())
                == Some(from_trimmed);
        if !peer_id_match && !peer_name_match {
            return false;
        }
    }
    true
}

fn pop_matching_offer(
    pending: &mut VecDeque<QueuedOffer>,
    args: &ReceiveArgs,
) -> Option<QueuedOffer> {
    while let Some(offer) = pending.pop_front() {
        if offer_matches_filters(&offer, args) {
            return Some(offer);
        }
    }
    None
}

async fn wait_for_next_matching_offer<WErr: Write>(
    cli: &Cli,
    runtime: &CliRuntime,
    args: &ReceiveArgs,
    timeout_deadline: Option<tokio::time::Instant>,
    seen_offer_ids: &mut HashSet<String>,
    stderr: &mut WErr,
) -> Result<QueuedOffer, CliExitCode> {
    loop {
        let sleep_fut = async {
            if let Some(deadline) = timeout_deadline {
                tokio::time::sleep_until(deadline).await;
            } else {
                std::future::pending::<()>().await;
            }
        };

        tokio::select! {
            _ = wait_for_termination_signal() => {
                return Err(CliExitCode::Cancelled);
            }
            _ = sleep_fut => {
                let err = CoreError::new(
                    ErrorCode::TimeoutOfferExpired,
                    "no incoming transfer offer arrived before timeout",
                );
                return Err(emit_core_error(cli, &err, stderr));
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    let err = CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local DazzDrop runtime IPC stream closed while waiting for offers",
                    );
                    return Err(emit_core_error(cli, &err, stderr));
                };
                if is_owner_shutting_down(&ev) {
                    let err = CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local DazzDrop runtime host is shutting down",
                    );
                    return Err(emit_core_error(cli, &err, stderr));
                }
                if ev.event == EventKind::TransferOfferReceived {
                    let mut tmp = VecDeque::new();
                    push_offer_event(&ev.payload, &mut tmp, seen_offer_ids);
                    if let Some(offer) = pop_matching_offer(&mut tmp, args) {
                        return Ok(offer);
                    }
                }
            }
        }
    }
}

// -----------------------------------------------------------------------------
// Shared transfer progress / completion / cancellation tracker
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn track_transfer_until_terminal<WOut: Write, WErr: Write>(
    cli: &Cli,
    runtime: &CliRuntime,
    transfer_id: &str,
    timeout_deadline: Option<tokio::time::Instant>,
    json_out: Option<&JsonOutput>,
    is_tty: bool,
    ndjson_mode: bool,
    fail_on_skip: bool,
    mut queue_offers: Option<(&mut VecDeque<QueuedOffer>, &mut HashSet<String>)>,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    loop {
        let sleep_fut = async {
            if let Some(deadline) = timeout_deadline {
                tokio::time::sleep_until(deadline).await;
            } else {
                std::future::pending::<()>().await;
            }
        };

        tokio::select! {
            _ = wait_for_termination_signal() => {
                let _ = runtime
                    .call(
                        ControlMethod::TransferCancel,
                        Some(json!({ "transfer_id": transfer_id })),
                    )
                    .await;
                if !cli.global.quiet {
                    let _ = writeln!(stderr, "Cancelled transfer {transfer_id}.");
                }
                return CliExitCode::Cancelled;
            }
            _ = sleep_fut => {
                let _ = runtime
                    .call(
                        ControlMethod::TransferCancel,
                        Some(json!({ "transfer_id": transfer_id })),
                    )
                    .await;
                let err = CoreError::new(
                    ErrorCode::TimeoutTransferIdle,
                    format!("transfer '{transfer_id}' timed out"),
                );
                return emit_core_error(cli, &err, stderr);
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    let err = CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local DazzDrop runtime IPC stream closed during transfer",
                    );
                    return emit_core_error(cli, &err, stderr);
                };
                if is_owner_shutting_down(&ev) {
                    let err = CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local DazzDrop runtime host is shutting down",
                    );
                    return emit_core_error(cli, &err, stderr);
                }

                match ev.event {
                    EventKind::TransferOfferReceived => {
                        if let Some((ref mut pending, ref mut seen)) = queue_offers {
                            push_offer_event(&ev.payload, pending, seen);
                        }
                    }
                    EventKind::TrustKeyMismatch => {
                        if let (Some(pinned), Some(observed)) = (
                            ev.payload["pinned_fingerprint"].as_str(),
                            ev.payload["observed_fingerprint"].as_str(),
                        ) {
                            let _ = writeln!(
                                stderr,
                                "KEY MISMATCH: pinned={pinned} observed={observed}"
                            );
                        }
                    }
                    EventKind::TransferProgress
                        if ev.payload["transfer_id"].as_str() == Some(transfer_id) =>
                    {
                        if !cli.global.quiet {
                            write_progress_line(&ev.payload, stderr);
                        }
                    }
                    EventKind::TransferCompleted
                        if ev.payload["transfer_id"].as_str() == Some(transfer_id) =>
                    {
                        let final_tr = fetch_or_fallback_transfer(runtime, transfer_id, &ev.payload).await;
                        let code = emit_transfer_summary(
                            &final_tr,
                            json_out,
                            is_tty,
                            ndjson_mode,
                            stdout,
                            stderr,
                        );
                        if code != CliExitCode::Success {
                            return code;
                        }
                        if fail_on_skip && has_skipped_item(&final_tr) {
                            return CliExitCode::ConflictError;
                        }
                        return CliExitCode::Success;
                    }
                    EventKind::TransferStateChanged
                        if ev.payload["transfer_id"].as_str() == Some(transfer_id) =>
                    {
                        let state = ev.payload["state"].as_str().unwrap_or("");
                        if state == "waiting_acceptance" {
                            if ev.payload["direction"].as_str() != Some("incoming") {
                                if let Some(code) = ev.payload["verification_code"]
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                {
                                    let _ = writeln!(
                                        stderr,
                                        "Verification code: {code} — confirm on receiver"
                                    );
                                    let _ = stderr.flush();
                                }
                            }
                        } else if state == "completed" {
                            let final_tr =
                                fetch_or_fallback_transfer(runtime, transfer_id, &ev.payload).await;
                            let code = emit_transfer_summary(
                                &final_tr,
                                json_out,
                                is_tty,
                                ndjson_mode,
                                stdout,
                                stderr,
                            );
                            if code != CliExitCode::Success {
                                return code;
                            }
                            if fail_on_skip && has_skipped_item(&final_tr) {
                                return CliExitCode::ConflictError;
                            }
                            return CliExitCode::Success;
                        } else if is_terminal_state_str(Some(state)) {
                            let final_tr =
                                fetch_or_fallback_transfer(runtime, transfer_id, &ev.payload).await;
                            let err_code =
                                resolve_terminal_error_code(state, &ev.payload, &final_tr);
                            let msg = final_tr["error_message"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| {
                                    format!("transfer '{transfer_id}' ended in state '{state}' ({err_code})")
                                });
                            return emit_core_error(cli, &CoreError::new(err_code, msg), stderr);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

async fn fetch_or_fallback_transfer(
    runtime: &CliRuntime,
    transfer_id: &str,
    event_payload: &Value,
) -> Value {
    match runtime
        .call(
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": transfer_id })),
        )
        .await
    {
        Ok(val) => val,
        Err(_) => event_payload.clone(),
    }
}

fn has_skipped_item(transfer: &Value) -> bool {
    transfer["items"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|it| it["conflict_resolution"].as_str() == Some("skipped"))
    })
}

fn is_terminal_state_str(state: Option<&str>) -> bool {
    matches!(
        state,
        Some("completed" | "rejected" | "cancelled" | "failed" | "expired")
    )
}

fn resolve_terminal_error_code(state: &str, event_payload: &Value, transfer: &Value) -> ErrorCode {
    parse_error_code_from_value(&event_payload["error_code"])
        .or_else(|| parse_error_code_from_value(&transfer["error_code"]))
        .unwrap_or(match state {
            "rejected" => ErrorCode::TransferRejectedByUser,
            "cancelled" => ErrorCode::TransferCancelledLocal,
            "expired" => ErrorCode::TimeoutOfferExpired,
            _ => ErrorCode::InternalError,
        })
}

fn parse_error_code_from_value(val: &Value) -> Option<ErrorCode> {
    if val.is_null() {
        return None;
    }
    serde_json::from_value::<ErrorCode>(val.clone()).ok()
}

fn is_owner_shutting_down(ev: &EventEnvelope) -> bool {
    ev.event == EventKind::RuntimeError
        && ev.payload["error_code"].as_str() == Some("RUNTIME_OWNER_SHUTTING_DOWN")
}

fn emit_key_mismatch_details_if_any<WErr: Write>(err: &CoreError, stderr: &mut WErr) {
    if err.code != ErrorCode::TrustKeyMismatch {
        return;
    }
    if let Some(ref details) = err.details {
        let pinned = details["pinned_fingerprint"].as_str().unwrap_or("");
        let observed = details["observed_fingerprint"].as_str().unwrap_or("");
        if !pinned.is_empty() || !observed.is_empty() {
            let _ = writeln!(stderr, "Key pinning mismatch detected:");
            let _ = writeln!(stderr, "  pinned_fingerprint:   {pinned}");
            let _ = writeln!(stderr, "  observed_fingerprint: {observed}");
            if let Some(pk) = details["observed_public_key"].as_str() {
                let _ = writeln!(stderr, "  observed_public_key:  {pk}");
            }
        }
    }
}

fn write_progress_line<WErr: Write>(payload: &Value, stderr: &mut WErr) {
    let transferred = payload["transferred_bytes"].as_u64().unwrap_or(0);
    let total = payload["total_bytes"].as_u64().unwrap_or(0);
    let completed_items = payload["completed_items"].as_u64().unwrap_or(0);
    let total_items = payload["total_items"].as_u64().unwrap_or(0);
    let bps = payload["bytes_per_second"].as_u64().unwrap_or(0);
    let pct = transferred
        .saturating_mul(100)
        .checked_div(total)
        .map_or(100, |v| v.min(100));
    let _ = writeln!(
        stderr,
        "progress: {pct}% ({transferred}/{total} bytes, {completed_items}/{total_items} items, {bps} B/s)"
    );
    let _ = stderr.flush();
}

fn emit_transfer_summary<WOut: Write, WErr: Write>(
    val: &Value,
    json_out: Option<&JsonOutput>,
    is_tty: bool,
    ndjson_mode: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Some(json_out) = json_out {
        if ndjson_mode {
            return match write_ndjson_line(val, json_out, stdout, stderr) {
                Ok(()) => CliExitCode::Success,
                Err(code) => code,
            };
        }
        return write_json_object(val, json_out, stdout, stderr);
    }

    let tid = val["transfer_id"].as_str().unwrap_or("");
    let state = val["state"].as_str().unwrap_or("");
    if is_tty {
        let _ = writeln!(stdout, "Transfer {tid}: {state}");
        if let Some(items) = val["items"].as_array() {
            for item in items {
                if let Some(path) = item["final_path"].as_str() {
                    let res = item["conflict_resolution"].as_str().unwrap_or("none");
                    let _ = writeln!(stdout, "  {path} ({res})");
                } else if let Some(text) = item["inline_text"].as_str() {
                    let kind = item["kind"].as_str().unwrap_or("text");
                    let _ = writeln!(stdout, "  [{kind}] {text}");
                }
            }
        }
    } else {
        let _ = writeln!(stdout, "{tid}\t{state}");
        if val["direction"].as_str() == Some("incoming") {
            if let Some(items) = val["items"].as_array() {
                for item in items {
                    if let Some(path) = item["final_path"].as_str() {
                        let res = item["conflict_resolution"].as_str().unwrap_or("none");
                        let _ = writeln!(stdout, "{path}\t{res}");
                    } else if let Some(text) = item["inline_text"].as_str() {
                        let kind = item["kind"].as_str().unwrap_or("text");
                        let _ = writeln!(stdout, "{kind}\t{text}");
                    }
                }
            }
        }
    }
    let _ = stdout.flush();
    CliExitCode::Success
}

// -----------------------------------------------------------------------------
// Interactive confirmation prompts (non-blocking w.r.t. Ctrl+C and live events)
// -----------------------------------------------------------------------------

pub(crate) async fn prompt_simple_yes_no<WErr: Write>(prompt: &str, stderr: &mut WErr) -> bool {
    let _ = write!(stderr, "{prompt}");
    let _ = stderr.flush();
    tokio::select! {
        _ = wait_for_termination_signal() => false,
        res = tokio::task::spawn_blocking(read_confirmation_line) => matches!(res, Ok(Some(true))),
    }
}

enum PromptOutcome {
    Accepted,
    Rejected,
    Interrupted,
    RemoteFailed(CoreError),
}

async fn prompt_yes_no_with_pairing_events<WErr: Write>(
    runtime: &CliRuntime,
    pairing_id: &str,
    prompt: &str,
    stderr: &mut WErr,
) -> PromptOutcome {
    let _ = write!(stderr, "{prompt}");
    let _ = stderr.flush();

    let mut line_task = tokio::task::spawn_blocking(read_confirmation_line);

    loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                return PromptOutcome::Interrupted;
            }
            res = &mut line_task => {
                return match res {
                    Ok(Some(true)) => PromptOutcome::Accepted,
                    _ => PromptOutcome::Rejected,
                };
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    return PromptOutcome::RemoteFailed(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local DazzDrop runtime IPC stream closed",
                    ));
                };
                if is_owner_shutting_down(&ev) {
                    return PromptOutcome::RemoteFailed(CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local DazzDrop runtime host is shutting down",
                    ));
                }
                if ev.event == EventKind::PairingFailed
                    && ev.payload["pairing_id"].as_str() == Some(pairing_id)
                {
                    let code = parse_error_code_from_value(&ev.payload["error_code"])
                        .unwrap_or(ErrorCode::PairingVerificationFailed);
                    return PromptOutcome::RemoteFailed(CoreError::new(
                        code,
                        format!("pairing failed: {code}"),
                    ));
                }
            }
        }
    }
}

enum OfferPromptDecision {
    Accept,
    Reject,
    Interrupted,
    AlreadyHandledExternally,
    RuntimeClosed(CoreError),
}

async fn prompt_accept_offer_with_events<WErr: Write>(
    runtime: &CliRuntime,
    transfer_id: &str,
    verification_code: Option<&str>,
    pending_offers: &mut VecDeque<QueuedOffer>,
    seen_offer_ids: &mut HashSet<String>,
    stderr: &mut WErr,
) -> OfferPromptDecision {
    if let Some(code) = verification_code {
        let _ = write!(
            stderr,
            "Accept incoming transfer (Verification code: {code})? [y/N] "
        );
    } else {
        let _ = write!(stderr, "Accept incoming transfer? [y/N] ");
    }
    let _ = stderr.flush();

    let mut line_task = tokio::task::spawn_blocking(read_confirmation_line);

    loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                return OfferPromptDecision::Interrupted;
            }
            res = &mut line_task => {
                return match res {
                    Ok(Some(true)) => OfferPromptDecision::Accept,
                    _ => OfferPromptDecision::Reject,
                };
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    return OfferPromptDecision::RuntimeClosed(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local DazzDrop runtime IPC stream closed",
                    ));
                };
                if is_owner_shutting_down(&ev) {
                    return OfferPromptDecision::RuntimeClosed(CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local DazzDrop runtime host is shutting down",
                    ));
                }
                match ev.event {
                    EventKind::TransferOfferReceived => {
                        push_offer_event(&ev.payload, pending_offers, seen_offer_ids);
                    }
                    EventKind::TransferStateChanged
                        if ev.payload["transfer_id"].as_str() == Some(transfer_id) =>
                    {
                        let state = ev.payload["state"].as_str().unwrap_or("");
                        if state != "waiting_acceptance" {
                            return OfferPromptDecision::AlreadyHandledExternally;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn read_confirmation_line() -> Option<bool> {
    let mut line = String::new();
    let stdin = io::stdin();
    let mut handle = stdin.lock();
    match handle.read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => {
            let trimmed = line.trim().to_ascii_lowercase();
            Some(matches!(trimmed.as_str(), "y" | "yes"))
        }
        Err(_) => None,
    }
}

// -----------------------------------------------------------------------------
// Live `web` (`web [path...]` default create, `list`/`ls`, `approve`, `reject`, `close`)
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_web<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &WebArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let json_out = match cli.parse_json_output(WEB_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(j) => j,
    };

    let claims_incoming_ui = match &args.command {
        None => {
            let mode = effective_web_mode(&args.create);
            !args.create.detach
                && matches!(
                    mode,
                    WebSessionMode::ReceiveFromWeb | WebSessionMode::Bidirectional
                )
        }
        Some(_) => false,
    };

    let mut runtime =
        match CliRuntime::connect_attach_first(layout, explicit_ipc, claims_incoming_ui).await {
            Ok(rt) => rt,
            Err(err) => return emit_core_error(cli, &err, stderr),
        };

    let exit_code = match &args.command {
        None => {
            handle_web_create(
                cli,
                &args.create,
                &mut runtime,
                claims_incoming_ui,
                json_out.as_ref(),
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
        Some(WebCommand::List(list_args)) => {
            match runtime
                .call(
                    ControlMethod::WebSessionList,
                    Some(json!({ "include_closed": list_args.all })),
                )
                .await
            {
                Ok(val) => {
                    let sessions = val.as_array().cloned().unwrap_or_default();
                    if let Some(ref json_out) = json_out {
                        write_json_array(&sessions, json_out, stdout, stderr)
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
        Some(WebCommand::Approve(peer_args)) => {
            match resolve_web_peer_ids(&runtime, peer_args).await {
                Ok((session_id, pending_peer_id)) => {
                    match runtime
                        .call(
                            ControlMethod::WebSessionApprovePeer,
                            Some(json!({
                                "session_id": session_id,
                                "pending_peer_id": pending_peer_id,
                            })),
                        )
                        .await
                    {
                        Ok(val) => emit_web_session_mutation(
                            &val,
                            json_out.as_ref(),
                            is_tty,
                            stdout,
                            stderr,
                        ),
                        Err(err) => emit_core_error(cli, &err, stderr),
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        Some(WebCommand::Reject(peer_args)) => {
            match resolve_web_peer_ids(&runtime, peer_args).await {
                Ok((session_id, pending_peer_id)) => {
                    match runtime
                        .call(
                            ControlMethod::WebSessionRejectPeer,
                            Some(json!({
                                "session_id": session_id,
                                "pending_peer_id": pending_peer_id,
                            })),
                        )
                        .await
                    {
                        Ok(val) => emit_web_session_mutation(
                            &val,
                            json_out.as_ref(),
                            is_tty,
                            stdout,
                            stderr,
                        ),
                        Err(err) => emit_core_error(cli, &err, stderr),
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        Some(WebCommand::Close(close_args)) => {
            match runtime
                .call(
                    ControlMethod::WebSessionClose,
                    Some(json!({ "session_id": close_args.session_id })),
                )
                .await
            {
                Ok(val) => {
                    emit_web_session_mutation(&val, json_out.as_ref(), is_tty, stdout, stderr)
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
    };

    let _ = runtime.finish().await;
    exit_code
}

async fn resolve_web_peer_ids(
    runtime: &CliRuntime,
    args: &WebPeerArgs,
) -> CoreResult<(String, String)> {
    if let Some(ref peer_id) = args.second {
        return Ok((args.first.clone(), peer_id.clone()));
    }
    // Single-argument convenience: infer the unique active web session.
    let val = runtime
        .call(
            ControlMethod::WebSessionList,
            Some(json!({ "include_closed": false })),
        )
        .await?;
    let active: Vec<&str> = val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s["session_id"].as_str())
                .collect()
        })
        .unwrap_or_default();
    if active.len() == 1 {
        return Ok((active[0].to_string(), args.first.clone()));
    }
    Err(CoreError::new(
        ErrorCode::InvalidArgument,
        "specify both `<session-id>` and `<peer-id>` (e.g. `dazzdrop web approve <session-id> <peer-id>`)",
    ))
}

fn effective_web_mode(args: &WebCreateArgs) -> WebSessionMode {
    if args.receive_only {
        WebSessionMode::ReceiveFromWeb
    } else if !args.paths.is_empty() || args.text.is_some() || args.link.is_some() {
        WebSessionMode::SendToWeb
    } else {
        WebSessionMode::Bidirectional
    }
}

fn build_web_create_items(args: &WebCreateArgs) -> CoreResult<Vec<Value>> {
    let mut items = Vec::new();
    for raw_path in &args.paths {
        let (canon, is_dir) = canonicalize_source_path_no_symlink(raw_path)?;
        let kind = if is_dir {
            ItemKind::Directory
        } else {
            ItemKind::File
        };
        items.push(json!({
            "kind": kind,
            "source_path": canon,
        }));
    }
    if let Some(ref text) = args.text {
        items.push(json!({ "kind": ItemKind::Text, "inline_text": text }));
    }
    if let Some(ref link) = args.link {
        items.push(json!({ "kind": ItemKind::Link, "inline_text": link }));
    }
    Ok(items)
}

#[allow(clippy::too_many_arguments)]
async fn handle_web_create<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &WebCreateArgs,
    runtime: &mut CliRuntime,
    claims_incoming_ui: bool,
    json_out: Option<&JsonOutput>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if args.detach && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let err = CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "`web --detach` requires attaching to a persistent `desktop` or `daemon` host (start one with `dazzdrop daemon start`)",
        );
        return emit_core_error(cli, &err, stderr);
    }

    if !args.detach
        && runtime.is_attached()
        && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral
    {
        let _ = writeln!(
            stderr,
            "warning: attached to an ephemeral CLI runtime; if its primary command exits this web session will close (start `dazzdrop daemon start` for concurrent workflows)"
        );
    }

    let items = match build_web_create_items(args) {
        Ok(items) => items,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if !args.detach {
        if let Err(err) = runtime.subscribe_events(claims_incoming_ui).await {
            return emit_core_error(cli, &err, stderr);
        }
    }

    let mode = effective_web_mode(args);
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

    let created = match runtime
        .call(ControlMethod::WebSessionCreate, Some(params))
        .await
    {
        Ok(val) => val,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if args.detach {
        if let Some(json_out) = json_out {
            return write_json_object(&created, json_out, stdout, stderr);
        }
        write_web_session_created(&created, is_tty, stdout);
        let _ = stdout.flush();
        return CliExitCode::Success;
    }

    if let Some(json_out) = json_out {
        if let Err(code) = write_ndjson_line(&created, json_out, stdout, stderr) {
            return code;
        }
    } else {
        write_web_session_created(&created, is_tty, stdout);
        let _ = stdout.flush();
    }

    let session_id = created["session_id"].as_str().unwrap_or("").to_string();
    let mut tracked_transfers: HashSet<String> = HashSet::new();
    let mut handled_offers: HashSet<String> = HashSet::new();
    if let Some(preset_tid) = created["preset_transfer_id"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        tracked_transfers.insert(preset_tid.to_string());
    }

    if !cli.global.quiet {
        let _ = writeln!(
            stderr,
            "Waiting for browser guest on web session {session_id} (Ctrl+C to close)..."
        );
        let _ = stderr.flush();
    }

    loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                let _ = runtime
                    .call(
                        ControlMethod::WebSessionClose,
                        Some(json!({ "session_id": session_id })),
                    )
                    .await;
                if !cli.global.quiet {
                    let _ = writeln!(stderr, "Closed web session {session_id}.");
                    let _ = stderr.flush();
                }
                return CliExitCode::Cancelled;
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    let err = CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local DazzDrop runtime IPC stream closed during web session",
                    );
                    return emit_core_error(cli, &err, stderr);
                };
                if is_owner_shutting_down(&ev) {
                    let err = CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local DazzDrop runtime host is shutting down",
                    );
                    return emit_core_error(cli, &err, stderr);
                }

                match ev.event {
                    EventKind::WebSessionUpdated => {
                        let ev_sid = ev.payload["web_session"]["session_id"].as_str();
                        if ev_sid != Some(session_id.as_str()) {
                            continue;
                        }

                        if let Some(pending) = ev.payload.get("pending_peer").and_then(Value::as_object) {
                            let pending_peer_id = pending
                                .get("pending_peer_id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let guest_label = pending
                                .get("paired_guest_label")
                                .and_then(Value::as_str)
                                .unwrap_or("Web Guest");
                            if !pending_peer_id.is_empty() {
                                let _ = writeln!(
                                    stderr,
                                    "web_session.updated: pending guest {guest_label} ({pending_peer_id}) on session {session_id}"
                                );
                                let _ = stderr.flush();

                                if args.yes {
                                    match runtime
                                        .call(
                                            ControlMethod::WebSessionApprovePeer,
                                            Some(json!({
                                                "session_id": session_id,
                                                "pending_peer_id": pending_peer_id,
                                            })),
                                        )
                                        .await
                                    {
                                        Ok(_) => {
                                            if !cli.global.quiet {
                                                let _ = writeln!(
                                                    stderr,
                                                    "Approved web guest {guest_label} ({pending_peer_id})."
                                                );
                                                let _ = stderr.flush();
                                            }
                                        }
                                        Err(err) if err.code == ErrorCode::StaleOperationRejected => {}
                                        Err(err) => {
                                            let _ = writeln!(
                                                stderr,
                                                "error [{}]: {}",
                                                err.code, err.message
                                            );
                                            let _ = stderr.flush();
                                        }
                                    }
                                } else if !non_interactive {
                                    let prompt = format!(
                                        "Approve web guest {guest_label} ({pending_peer_id})? [y/N] "
                                    );
                                    match prompt_web_session_yes_no(
                                        runtime,
                                        &session_id,
                                        &prompt,
                                        stderr,
                                    )
                                    .await
                                    {
                                        WebPromptOutcome::Accept => {
                                            let _ = runtime
                                                .call(
                                                    ControlMethod::WebSessionApprovePeer,
                                                    Some(json!({
                                                        "session_id": session_id,
                                                        "pending_peer_id": pending_peer_id,
                                                    })),
                                                )
                                                .await;
                                        }
                                        WebPromptOutcome::Reject => {
                                            let _ = runtime
                                                .call(
                                                    ControlMethod::WebSessionRejectPeer,
                                                    Some(json!({
                                                        "session_id": session_id,
                                                        "pending_peer_id": pending_peer_id,
                                                    })),
                                                )
                                                .await;
                                        }
                                        WebPromptOutcome::Interrupted => {
                                            let _ = runtime
                                                .call(
                                                    ControlMethod::WebSessionClose,
                                                    Some(json!({ "session_id": session_id })),
                                                )
                                                .await;
                                            return CliExitCode::Cancelled;
                                        }
                                        WebPromptOutcome::SessionClosed => {
                                            return CliExitCode::Success;
                                        }
                                        WebPromptOutcome::SessionExpired => {
                                            let err = CoreError::new(
                                                ErrorCode::TimeoutWebSessionExpired,
                                                format!("web session '{session_id}' expired"),
                                            );
                                            return emit_core_error(cli, &err, stderr);
                                        }
                                        WebPromptOutcome::RuntimeClosed(err) => {
                                            return emit_core_error(cli, &err, stderr);
                                        }
                                    }
                                } else {
                                    let _ = writeln!(
                                        stderr,
                                        "Run `dazzdrop web approve {session_id} {pending_peer_id}` to approve (or pass `-y/--yes` to auto-approve)."
                                    );
                                    let _ = stderr.flush();
                                }
                            }
                            continue;
                        }

                        let state = ev.payload["web_session"]["state"].as_str().unwrap_or("");
                        if !cli.global.quiet {
                            let guest_suffix = ev.payload["web_session"]["paired_guest_label"]
                                .as_str()
                                .map(|label| format!(" guest={label}"))
                                .unwrap_or_default();
                            let _ = writeln!(
                                stderr,
                                "web_session.updated: session={session_id} state={state}{guest_suffix}"
                            );
                            let _ = stderr.flush();
                        }
                        if state == "expired" {
                            let err = CoreError::new(
                                ErrorCode::TimeoutWebSessionExpired,
                                format!("web session '{session_id}' expired"),
                            );
                            return emit_core_error(cli, &err, stderr);
                        }
                        if state == "closed" {
                            return CliExitCode::Success;
                        }
                    }
                    EventKind::TransferOfferReceived => {
                        let tr = &ev.payload["transfer"];
                        if tr["web_session_id"].as_str() != Some(session_id.as_str()) {
                            continue;
                        }
                        let tid = tr["transfer_id"].as_str().unwrap_or("").to_string();
                        if tid.is_empty() {
                            continue;
                        }
                        tracked_transfers.insert(tid.clone());

                        let sender_name = tr["peer_display_name"]
                            .as_str()
                            .unwrap_or("Web Guest");
                        let item_count = tr["item_count"].as_u64().unwrap_or(0);
                        let total_bytes = tr["total_bytes"].as_u64().unwrap_or(0);
                        let _ = writeln!(
                            stderr,
                            "transfer.offer_received: transfer={tid} from={sender_name} ({item_count} item(s), {total_bytes} bytes)"
                        );
                        let _ = stderr.flush();

                        if !handled_offers.insert(tid.clone()) {
                            continue;
                        }

                        if args.yes {
                            match runtime
                                .call(
                                    ControlMethod::TransferAccept,
                                    Some(json!({ "transfer_id": tid })),
                                )
                                .await
                            {
                                Ok(_) => {
                                    if !cli.global.quiet {
                                        let _ = writeln!(
                                            stderr,
                                            "Accepted incoming web transfer {tid}."
                                        );
                                        let _ = stderr.flush();
                                    }
                                }
                                Err(err)
                                    if matches!(
                                        err.code,
                                        ErrorCode::StaleOperationRejected
                                            | ErrorCode::InvalidStateTransition
                                    ) => {}
                                Err(err) => {
                                    let _ = writeln!(
                                        stderr,
                                        "error [{}]: {}",
                                        err.code, err.message
                                    );
                                    let _ = stderr.flush();
                                }
                            }
                        } else if !non_interactive {
                            let prompt = format!(
                                "Accept incoming web transfer {tid} from {sender_name}? [y/N] "
                            );
                            match prompt_web_session_yes_no(runtime, &session_id, &prompt, stderr)
                                .await
                            {
                                WebPromptOutcome::Accept => {
                                    let _ = runtime
                                        .call(
                                            ControlMethod::TransferAccept,
                                            Some(json!({ "transfer_id": tid })),
                                        )
                                        .await;
                                }
                                WebPromptOutcome::Reject => {
                                    let _ = runtime
                                        .call(
                                            ControlMethod::TransferReject,
                                            Some(json!({ "transfer_id": tid })),
                                        )
                                        .await;
                                }
                                WebPromptOutcome::Interrupted => {
                                    let _ = runtime
                                        .call(
                                            ControlMethod::WebSessionClose,
                                            Some(json!({ "session_id": session_id })),
                                        )
                                        .await;
                                    return CliExitCode::Cancelled;
                                }
                                WebPromptOutcome::SessionClosed => {
                                    return CliExitCode::Success;
                                }
                                WebPromptOutcome::SessionExpired => {
                                    let err = CoreError::new(
                                        ErrorCode::TimeoutWebSessionExpired,
                                        format!("web session '{session_id}' expired"),
                                    );
                                    return emit_core_error(cli, &err, stderr);
                                }
                                WebPromptOutcome::RuntimeClosed(err) => {
                                    return emit_core_error(cli, &err, stderr);
                                }
                            }
                        } else {
                            let _ = writeln!(
                                stderr,
                                "Run `dazzdrop receive -y` to accept incoming transfer {tid}."
                            );
                            let _ = stderr.flush();
                        }
                    }
                    EventKind::TransferProgress => {
                        let tid = ev.payload["transfer_id"].as_str().unwrap_or("");
                        if tracked_transfers.contains(tid) && !cli.global.quiet {
                            write_progress_line(&ev.payload, stderr);
                        }
                    }
                    EventKind::TransferStateChanged => {
                        let tid = ev.payload["transfer_id"].as_str().unwrap_or("");
                        let belongs = ev.payload["web_session_id"].as_str()
                            == Some(session_id.as_str())
                            || tracked_transfers.contains(tid);
                        if belongs && !tid.is_empty() {
                            tracked_transfers.insert(tid.to_string());
                            if !cli.global.quiet {
                                let state = ev.payload["state"].as_str().unwrap_or("");
                                let _ = writeln!(
                                    stderr,
                                    "transfer.state_changed: transfer={tid} state={state}"
                                );
                                let _ = stderr.flush();
                            }
                        }
                    }
                    EventKind::TransferCompleted => {
                        let tid = ev.payload["transfer_id"].as_str().unwrap_or("");
                        if tracked_transfers.contains(tid) && !cli.global.quiet {
                            let _ = writeln!(stderr, "transfer.completed: transfer={tid}");
                            let _ = stderr.flush();
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

enum WebPromptOutcome {
    Accept,
    Reject,
    Interrupted,
    SessionClosed,
    SessionExpired,
    RuntimeClosed(CoreError),
}

async fn prompt_web_session_yes_no<WErr: Write>(
    runtime: &CliRuntime,
    session_id: &str,
    prompt: &str,
    stderr: &mut WErr,
) -> WebPromptOutcome {
    let _ = write!(stderr, "{prompt}");
    let _ = stderr.flush();

    let mut line_task = tokio::task::spawn_blocking(read_confirmation_line);

    loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                return WebPromptOutcome::Interrupted;
            }
            res = &mut line_task => {
                return match res {
                    Ok(Some(true)) => WebPromptOutcome::Accept,
                    _ => WebPromptOutcome::Reject,
                };
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    return WebPromptOutcome::RuntimeClosed(CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local DazzDrop runtime IPC stream closed",
                    ));
                };
                if is_owner_shutting_down(&ev) {
                    return WebPromptOutcome::RuntimeClosed(CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local DazzDrop runtime host is shutting down",
                    ));
                }
                if ev.event == EventKind::WebSessionUpdated
                    && ev.payload["web_session"]["session_id"].as_str() == Some(session_id)
                {
                    match ev.payload["web_session"]["state"].as_str() {
                        Some("closed") => return WebPromptOutcome::SessionClosed,
                        Some("expired") => return WebPromptOutcome::SessionExpired,
                        _ => {}
                    }
                }
            }
        }
    }
}

fn write_web_session_created<WOut: Write>(val: &Value, is_tty: bool, stdout: &mut WOut) {
    let session_id = val["session_id"].as_str().unwrap_or("");
    let access_url = val["access_url"].as_str().unwrap_or("");
    let pairing_code = val["pairing_code"].as_str().unwrap_or("");
    let mode = val["mode"].as_str().unwrap_or("");
    let state = val["state"].as_str().unwrap_or("");
    let channel = val["channel"].as_str().unwrap_or("");
    let expires_at = val["expires_at"].as_u64().unwrap_or(0);

    if is_tty {
        let _ = writeln!(stdout, "Web Session {session_id}");
        let _ = writeln!(stdout, "  Mode:         {mode}");
        let _ = writeln!(stdout, "  State:        {state}");
        let _ = writeln!(stdout, "  Channel:      {channel}");
        let _ = writeln!(stdout, "  Access URL:   {access_url}");
        let _ = writeln!(stdout, "  Pairing Code: {pairing_code}");
        let _ = writeln!(stdout, "  Expires At:   {expires_at}");
        if let Some(preset) = val["preset_transfer_id"].as_str().filter(|s| !s.is_empty()) {
            let _ = writeln!(stdout, "  Preset:       {preset}");
        }
    } else {
        let _ = writeln!(
            stdout,
            "{session_id}\t{access_url}\t{pairing_code}\t{mode}\t{state}\t{expires_at}"
        );
    }
}

fn emit_web_session_mutation<WOut: Write, WErr: Write>(
    val: &Value,
    json_out: Option<&JsonOutput>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Some(json_out) = json_out {
        return write_json_object(val, json_out, stdout, stderr);
    }
    let session_id = val["session_id"].as_str().unwrap_or("");
    let mode = val["mode"].as_str().unwrap_or("");
    let state = val["state"].as_str().unwrap_or("");
    let channel = val["channel"].as_str().unwrap_or("");
    if is_tty {
        let _ = writeln!(stdout, "Web Session {session_id}: {state} ({mode})");
        if let Some(guest) = val["paired_guest_label"].as_str().filter(|s| !s.is_empty()) {
            let guest_id = val["paired_guest_id"].as_str().unwrap_or("");
            let _ = writeln!(stdout, "  Guest: {guest} ({guest_id})");
        }
    } else {
        let _ = writeln!(stdout, "{session_id}\t{mode}\t{state}\t{channel}");
    }
    CliExitCode::Success
}

#[allow(dead_code)]
fn _assert_terminal_matches(state: TransferState) -> bool {
    state.is_terminal()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_probe_endpoint_accepts_airdrop_https_http_and_host_port() {
        assert_eq!(
            validate_probe_endpoint("https://127.0.0.1:8770", Some(ProtocolKind::Airdrop)).unwrap(),
            Some(ProtocolKind::Airdrop)
        );
        assert_eq!(
            validate_probe_endpoint("http://127.0.0.1:8770", Some(ProtocolKind::Airdrop)).unwrap(),
            Some(ProtocolKind::Airdrop)
        );
        assert_eq!(
            validate_probe_endpoint("127.0.0.1:8770", Some(ProtocolKind::Airdrop)).unwrap(),
            Some(ProtocolKind::Airdrop)
        );
        assert_eq!(
            validate_probe_endpoint("[::1]:8770", Some(ProtocolKind::Airdrop)).unwrap(),
            Some(ProtocolKind::Airdrop)
        );
    }

    #[test]
    fn validate_probe_endpoint_preserves_other_protocol_rules() {
        assert_eq!(
            validate_probe_endpoint("https://127.0.0.1:53317", None).unwrap(),
            Some(ProtocolKind::Localsend)
        );
        assert_eq!(
            validate_probe_endpoint("https://127.0.0.1:53317", Some(ProtocolKind::Localsend))
                .unwrap(),
            Some(ProtocolKind::Localsend)
        );
        assert_eq!(
            validate_probe_endpoint("127.0.0.1:43210", None).unwrap(),
            None
        );
        assert_eq!(
            validate_probe_endpoint("127.0.0.1:54321", Some(ProtocolKind::QuickShare)).unwrap(),
            Some(ProtocolKind::QuickShare)
        );
        assert_eq!(
            validate_probe_endpoint("https://127.0.0.1:43210", Some(ProtocolKind::Dazzdrop))
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            validate_probe_endpoint("https://127.0.0.1:54321", Some(ProtocolKind::QuickShare))
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            validate_probe_endpoint("", Some(ProtocolKind::Airdrop))
                .unwrap_err()
                .code,
            ErrorCode::InvalidArgument
        );
    }
}
