//! Live event-driven CLI workflows for `device`, `pair`, `send`, `receive`,
//! and `transfer view --watch` (`specs/clients/cli.md` §§2.3, 4.4, 4.7, 4.8, 5, 6).

use std::collections::{HashSet, VecDeque};
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::time::Duration;

use omnidrop_core::{
    ChannelKind, ConflictPolicy, CoreError, CoreResult, ErrorCode, ItemKind, ProtocolKind,
    RuntimeOwnerKind, TransferState,
};
use omnidrop_protocol::{ControlMethod, EventEnvelope, EventKind};
use omnidrop_storage::DataDirLayout;
use serde_json::{json, Value};

use crate::cli::{
    Cli, DeviceCommand, PairCommand, PairCreateArgs, PairJoinArgs, ReceiveArgs, SendArgs,
};
use crate::exit_code::CliExitCode;
use crate::session::{
    canonicalize_local_path, canonicalize_source_path_no_symlink, wait_for_termination_signal,
    CliRuntime,
};
use crate::{
    emit_core_error, epoch_json_value, parse_protocol_key, project_object, read_pin_from_stdin,
    write_projected_json_array, write_projected_json_object, DEVICE_JSON_FIELDS, EVENT_JSON_FIELDS,
    PAIR_CONFIRM_JSON_FIELDS, PAIR_CREATE_JSON_FIELDS, PAIR_JOIN_JSON_FIELDS,
    PAIR_REJECT_JSON_FIELDS, TRANSFER_JSON_FIELDS,
};

/// Maximum duration to wait for a `RuntimeSnapshot` immediately after
/// `events.subscribe` before continuing to live events.
const SNAPSHOT_WAIT_TIMEOUT: Duration = Duration::from_secs(3);

// -----------------------------------------------------------------------------
// Device commands (`device list`, `device probe`)
// -----------------------------------------------------------------------------

pub(crate) async fn handle_device<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &DeviceCommand,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let allowed_fields = match command {
        DeviceCommand::List(args) if args.watch => EVENT_JSON_FIELDS,
        _ => DEVICE_JSON_FIELDS,
    };
    let fields = match cli.parse_json_fields(allowed_fields) {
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

    let exit_code = match command {
        DeviceCommand::List(args) => {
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

            if args.watch {
                handle_device_watch(
                    cli,
                    &mut runtime,
                    args.protocol,
                    fields.as_deref(),
                    stdout,
                    stderr,
                )
                .await
            } else {
                match runtime
                    .call(
                        ControlMethod::DiscoveryListDevices,
                        Some(json!({ "include_offline_trusted": args.include_offline_trusted })),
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

                        if let Some(fields) = fields {
                            write_projected_json_array(&devices, &fields, stdout, stderr)
                        } else {
                            write_device_list(&devices, is_tty, stdout);
                            CliExitCode::Success
                        }
                    }
                    Err(err) => emit_core_error(cli, &err, stderr),
                }
            }
        }
        DeviceCommand::Probe(args) => match parse_host_port(&args.endpoint) {
            Ok(_) => {
                let mut params = json!({ "endpoint": args.endpoint.trim() });
                if let Some(ref expected) = args.expected_device_id {
                    params["expected_device_id"] = json!(expected);
                }
                match runtime
                    .call(ControlMethod::DiscoveryProbeEndpoint, Some(params))
                    .await
                {
                    Ok(val) => {
                        let enriched = enrich_device_json(val);
                        if let Some(fields) = fields {
                            write_projected_json_object(&enriched, &fields, stdout, stderr)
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
        },
    };

    let _ = runtime.finish().await;
    exit_code
}

async fn handle_device_watch<WOut: Write, WErr: Write>(
    cli: &Cli,
    runtime: &mut CliRuntime,
    protocol_filter: Option<crate::cli::ProtocolArg>,
    fields: Option<&[String]>,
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
                    let _ = writeln!(stderr, "Local OmniDrop runtime IPC stream closed.");
                    return CliExitCode::RuntimeError;
                };
                if is_owner_shutting_down(&ev) {
                    let _ = writeln!(stderr, "Local OmniDrop runtime host is shutting down.");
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
                if let Some(fields) = fields {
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
/// the preferred/omnidrop endpoint so `--json ...,address_hint` and human/TSV
/// renderers share a single normalized representation.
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

pub(crate) fn parse_host_port(raw: &str) -> CoreResult<(String, u16)> {
    let trimmed = raw.trim();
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
        "omnidrop" | "localsend" | "quick_share" | "airdrop" | "web_guest"
    )
}

// -----------------------------------------------------------------------------
// Pair commands (`pair create | join | confirm | reject`)
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_pair<WOut: Write, WErr: Write>(
    cli: &Cli,
    command: &PairCommand,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let allowed_fields = match command {
        PairCommand::Create(_) => PAIR_CREATE_JSON_FIELDS,
        PairCommand::Join(_) => PAIR_JOIN_JSON_FIELDS,
        PairCommand::Confirm(_) => PAIR_CONFIRM_JSON_FIELDS,
        PairCommand::Reject(_) => PAIR_REJECT_JSON_FIELDS,
    };
    let fields = match cli.parse_json_fields(allowed_fields) {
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

    let exit_code = match command {
        PairCommand::Create(args) => {
            handle_pair_create(
                cli,
                args,
                &mut runtime,
                fields.as_deref(),
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
        PairCommand::Join(args) => {
            handle_pair_join(
                cli,
                args,
                &mut runtime,
                fields.as_deref(),
                is_tty,
                non_interactive,
                stdout,
                stderr,
            )
            .await
        }
        PairCommand::Confirm(args) => {
            let mut params = json!({ "pairing_id": args.pairing_id });
            if let Some(ref fp) = args.fingerprint {
                params["expected_key_fingerprint"] = json!(fp);
            }
            match runtime
                .call(ControlMethod::PairingConfirm, Some(params))
                .await
            {
                Ok(val) => {
                    if let Some(ref fields) = fields {
                        write_projected_json_object(&val, fields, stdout, stderr)
                    } else {
                        write_pair_confirm_output(&val, is_tty, stdout);
                        CliExitCode::Success
                    }
                }
                Err(err) => emit_core_error(cli, &err, stderr),
            }
        }
        PairCommand::Reject(args) => {
            let mut params = json!({ "pairing_id": args.pairing_id });
            if let Some(ref reason) = args.reason {
                params["reason"] = json!(reason);
            }
            match runtime
                .call(ControlMethod::PairingReject, Some(params))
                .await
            {
                Ok(val) => {
                    if let Some(ref fields) = fields {
                        write_projected_json_object(&val, fields, stdout, stderr)
                    } else if is_tty {
                        let _ = writeln!(
                            stdout,
                            "Pairing {} rejected.",
                            val["pairing_id"].as_str().unwrap_or("")
                        );
                        CliExitCode::Success
                    } else {
                        let _ = writeln!(
                            stdout,
                            "{}\t{}",
                            val["pairing_id"].as_str().unwrap_or(""),
                            val["status"].as_str().unwrap_or("rejected")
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

#[allow(clippy::too_many_arguments)]
async fn handle_pair_create<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &PairCreateArgs,
    runtime: &mut CliRuntime,
    fields: Option<&[String]>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if args.no_wait && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let err = CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "`pair create --no-wait` requires attaching to a persistent `desktop` or `daemon` host",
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
        if let Some(fields) = fields {
            return write_projected_json_object(&inv, fields, stdout, stderr);
        }
        write_pair_invitation(&inv, is_tty, stdout);
        return CliExitCode::Success;
    }

    // Foreground mode: emit invitation immediately and flush so callers/users can share it.
    if let Some(fields) = fields {
        if let Err(code) = write_projected_ndjson_line(&inv, fields, stdout, stderr) {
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
                        "local OmniDrop runtime IPC stream closed while waiting for pairing request",
                    );
                    return emit_core_error(cli, &err, stderr);
                };
                if is_owner_shutting_down(&ev) {
                    let err = CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local OmniDrop runtime host is shutting down",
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

    // If mutual confirmation already finalized, return immediately.
    if confirm_res.get("trust_level").is_some() {
        if let Some(fields) = fields {
            let mut done = inv.clone();
            if let Value::Object(ref mut m) = done {
                m.insert("device_id".into(), confirm_res["device_id"].clone());
                m.insert("trust_record".into(), confirm_res.clone());
            }
            let _ = write_projected_ndjson_line(&done, fields, stdout, stderr);
        } else if !cli.global.quiet {
            let _ = writeln!(stderr, "Pairing completed with {peer_name} ({peer_id}).");
        }
        return CliExitCode::Success;
    }

    // Otherwise wait for `pairing.completed` or `pairing.failed`.
    match wait_for_pairing_terminal(runtime, &pairing_id).await {
        Ok(completed) => {
            if let Some(fields) = fields {
                let mut done = inv;
                if let Value::Object(ref mut m) = done {
                    m.insert("device_id".into(), completed["device_id"].clone());
                    m.insert("trust_record".into(), completed["trust_record"].clone());
                }
                let _ = write_projected_ndjson_line(&done, fields, stdout, stderr);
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
    args: &PairJoinArgs,
    runtime: &mut CliRuntime,
    fields: Option<&[String]>,
    is_tty: bool,
    non_interactive: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if args.no_wait && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let err = CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "`pair join --no-wait` requires attaching to a persistent `desktop` or `daemon` host",
        );
        return emit_core_error(cli, &err, stderr);
    }

    if !args.no_wait && non_interactive && !args.yes {
        let err = CoreError::new(
            ErrorCode::InvalidArgument,
            "`pair join` requires `-y/--yes` or `--no-wait` in non-interactive mode",
        );
        return emit_core_error(cli, &err, stderr);
    }

    if !args.no_wait {
        if let Err(err) = runtime.subscribe_events(false).await {
            return emit_core_error(cli, &err, stderr);
        }
    }

    let target = args.target.trim();
    let params = if target.starts_with("omnidrop://") {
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
        if let Some(fields) = fields {
            return write_projected_json_object(&join_val, fields, stdout, stderr);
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
        return emit_pair_join_completed(&join_val, &confirm_res, fields, is_tty, stdout, stderr);
    }

    match wait_for_pairing_terminal(runtime, &pairing_id).await {
        Ok(completed) => emit_pair_join_completed(
            &join_val,
            &completed["trust_record"],
            fields,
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
    fields: Option<&[String]>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Some(fields) = fields {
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
        return write_projected_json_object(&merged, fields, stdout, stderr);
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
                        "local OmniDrop runtime IPC stream closed while waiting for pairing completion",
                    ));
                };
                if is_owner_shutting_down(&ev) {
                    return Err(CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local OmniDrop runtime host is shutting down",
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
// Live `send` / `transfer send`
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_send<WOut: Write, WErr: Write>(
    cli: &Cli,
    args: &SendArgs,
    layout: &DataDirLayout,
    explicit_ipc: Option<&Path>,
    is_tty: bool,
    stdin_is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    let fields = match cli.parse_json_fields(TRANSFER_JSON_FIELDS) {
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

    if args.detach && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let _ = runtime.finish().await;
        let err = CoreError::new(
            ErrorCode::RuntimeDetachUnsupported,
            "`--detach` requires attaching to a persistent `desktop` or `daemon` host (start one with `omnidrop daemon start`)",
        );
        return emit_core_error(cli, &err, stderr);
    }

    if runtime.is_attached() && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let _ = writeln!(
            stderr,
            "warning: attached to an ephemeral CLI runtime; if its primary command exits this transfer may be interrupted (start `omnidrop daemon start` for concurrent workflows)"
        );
    }

    let items = match build_send_items(args, stdin_is_tty) {
        Ok(items) => items,
        Err(err) => {
            let _ = runtime.finish().await;
            return emit_core_error(cli, &err, stderr);
        }
    };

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

    let raw_target_device = args.device.clone().or_else(|| {
        std::env::var("OMNIDROP_DEVICE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    });

    let protocol_override: Option<ProtocolKind> = match args.protocol {
        Some(p) => Some(p.into()),
        None => match std::env::var("OMNIDROP_PROTOCOL") {
            Ok(raw) if !raw.trim().is_empty() => match parse_protocol_key(raw.trim()) {
                Some(p) => Some(p),
                None => {
                    let _ = runtime.finish().await;
                    let err = CoreError::new(
                        ErrorCode::InvalidArgument,
                        format!("invalid OMNIDROP_PROTOCOL `{}`", raw.trim()),
                    );
                    return emit_core_error(cli, &err, stderr);
                }
            },
            _ => None,
        },
    };

    if raw_target_device.is_none() && args.web_session.is_none() {
        let _ = runtime.finish().await;
        let err = CoreError::new(
            ErrorCode::InvalidArgument,
            "missing target device or web session (pass `-d/--device <id_or_name>` or `--web-session <id>`)",
        );
        return emit_core_error(cli, &err, stderr);
    }

    let resolved_target_device = match raw_target_device {
        Some(raw) => match resolve_send_target_device(&runtime, &raw).await {
            Ok(id) => Some(id),
            Err(err) => {
                emit_key_mismatch_details_if_any(&err, stderr);
                let _ = runtime.finish().await;
                return emit_core_error(cli, &err, stderr);
            }
        },
        None => None,
    };

    // Subscribe to events BEFORE calling `transfer.create_and_send` in foreground mode
    // so fast completions / rejections / progress ticks can never be missed.
    if !args.detach {
        if let Err(err) = runtime.subscribe_events(false).await {
            let _ = runtime.finish().await;
            return emit_core_error(cli, &err, stderr);
        }
    }

    let mut params = json!({
        "target": {
            "peer_device_id": resolved_target_device,
            "web_session_id": args.web_session,
        },
        "items": items,
        "detach_on_disconnect": args.detach,
    });
    if let Some(proto) = protocol_override {
        params["protocol"] = json!(proto);
    }
    if let Some(ch) = args.channel {
        let channel: ChannelKind = ch.into();
        params["preferred_channel"] = json!(channel);
    }
    if let Some(pin) = pin {
        params["verification_pin"] = json!(pin);
    }

    let created = match runtime
        .call(ControlMethod::TransferCreateAndSend, Some(params))
        .await
    {
        Ok(val) => val,
        Err(err) => {
            emit_key_mismatch_details_if_any(&err, stderr);
            let _ = runtime.finish().await;
            return emit_core_error(cli, &err, stderr);
        }
    };

    // `--detach` mode: hand off to persistent host and exit 0 immediately.
    if args.detach {
        let _ = runtime.finish().await;
        return emit_transfer_summary(&created, fields.as_deref(), is_tty, false, stdout, stderr);
    }

    // If the transfer already reached a terminal state synchronously, emit immediately.
    let created_state = created["state"].as_str().unwrap_or("");
    if is_terminal_state_str(Some(created_state)) {
        let _ = runtime.finish().await;
        if created_state == "completed" {
            return emit_transfer_summary(
                &created,
                fields.as_deref(),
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
        fields.as_deref(),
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

async fn resolve_send_target_device(runtime: &CliRuntime, raw: &str) -> CoreResult<String> {
    let trimmed = raw.trim();
    if looks_like_host_port(trimmed) {
        let probed = runtime
            .call(
                ControlMethod::DiscoveryProbeEndpoint,
                Some(json!({ "endpoint": trimmed })),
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
        return Ok(device_id.to_string());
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
        return Ok(trimmed.to_string());
    }

    // 2. Exact `display_name` match (preferring online devices if unique).
    let exact_matches: Vec<&Value> = devices
        .iter()
        .filter(|d| d["display_name"].as_str() == Some(trimmed))
        .collect();
    if exact_matches.len() == 1 {
        if let Some(id) = exact_matches[0]["device_id"].as_str() {
            return Ok(id.to_string());
        }
    } else if exact_matches.len() > 1 {
        let online_matches: Vec<&Value> = exact_matches
            .iter()
            .copied()
            .filter(|d| d["is_online"].as_bool().unwrap_or(false))
            .collect();
        if online_matches.len() == 1 {
            if let Some(id) = online_matches[0]["device_id"].as_str() {
                return Ok(id.to_string());
            }
        }
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            format!(
                "multiple devices match display name '{trimmed}'; specify a device_id with `-d/--device`"
            ),
        ));
    }

    // 3. No local match — pass through so engine emits canonical `PEER_NOT_FOUND`.
    Ok(trimmed.to_string())
}

fn build_send_items(args: &SendArgs, stdin_is_tty: bool) -> CoreResult<Vec<Value>> {
    let mut items = Vec::new();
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
            let content = read_utf8_payload_from_stdin()?;
            items.push(json!({
                "kind": ItemKind::Text,
                "inline_text": content,
            }));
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
        return Err(CoreError::new(
            ErrorCode::AdapterCapabilityUnsupported,
            "`--clipboard` snapshot capture is not available in headless CLI mode",
        ));
    }

    // Support implicit piped UTF-8 stdin when no payload flags/paths were passed
    // and stdin is redirected (`specs/clients/cli.md` §2.3 item 3).
    if items.is_empty() && !stdin_is_tty {
        if args.pin_stdin {
            return Err(CoreError::new(
                ErrorCode::InvalidArgument,
                "`--pin-stdin` cannot be combined with reading payload from stdin",
            ));
        }
        let content = read_utf8_payload_from_stdin()?;
        items.push(json!({
            "kind": ItemKind::Text,
            "inline_text": content,
        }));
    }

    if items.is_empty() {
        return Err(CoreError::new(
            ErrorCode::InvalidArgument,
            "no payload items specified (pass file/directory paths, `--text`, `--link`, or `-` for stdin)",
        ));
    }

    Ok(items)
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
// Live `receive` / `transfer receive`
// -----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct QueuedOffer {
    transfer: Value,
    peer_device: Option<Value>,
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
    let fields = match cli.parse_json_fields(TRANSFER_JSON_FIELDS) {
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return CliExitCode::UsageError;
        }
        Ok(fields) => fields,
    };

    let receive_dir_raw = args.receive_dir.clone().or_else(|| {
        std::env::var("OMNIDROP_RECEIVE_DIR")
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

    // `receive` always attaches with `claims_incoming_ui = true` (`specs/clients/cli.md` §2.3).
    let mut runtime = match CliRuntime::connect_attach_first(layout, explicit_ipc, true).await {
        Ok(rt) => rt,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if runtime.is_attached() && runtime.owner_kind() == RuntimeOwnerKind::CliEphemeral {
        let _ = writeln!(
            stderr,
            "warning: attached to an ephemeral CLI runtime; start `omnidrop daemon start` for concurrent receive workflows"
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

    // If `--transfer-id` was explicitly specified, verify it exists right away.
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
                    pending_offers.push_back(QueuedOffer {
                        transfer: tr_val,
                        peer_device: None,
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
                                pending_offers.push_back(QueuedOffer {
                                    transfer: tr.clone(),
                                    peer_device: None,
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
        // 1. Acquire next matching offer from pending queue or live event stream.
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

        // 2. If not already auto-accepted by the runtime, verify & accept/reject.
        if !offer.auto_accepted {
            if let Some(expected_code) = offer.transfer["verification_code"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                match args.verify_code.as_deref() {
                    None if non_interactive => {
                        let err = CoreError::new(
                            ErrorCode::InvalidArgument,
                            "incoming transfer requires `--verify-code <code>` in non-interactive mode",
                        );
                        break emit_core_error(cli, &err, stderr);
                    }
                    Some(given) if given.trim() != expected_code => {
                        let err = CoreError::new(
                            ErrorCode::PairingVerificationFailed,
                            "provided `--verify-code` does not match incoming offer verification_code",
                        );
                        break emit_core_error(cli, &err, stderr);
                    }
                    _ => {}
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
                let proto = offer.transfer["protocol"].as_str().unwrap_or("omnidrop");
                let item_count = offer.transfer["item_count"].as_u64().unwrap_or(0);
                let total_bytes = offer.transfer["total_bytes"].as_u64().unwrap_or(0);
                let _ = writeln!(
                    stderr,
                    "Incoming transfer {transfer_id} from {sender_name} ({sender_id}) via {proto}: {item_count} item(s), {total_bytes} bytes"
                );
                if let Some(code) = offer.transfer["verification_code"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    let _ = writeln!(stderr, "  Verification code: {code}");
                }
                let _ = stderr.flush();
            }

            let decision = if args.yes {
                OfferPromptDecision::Accept
            } else {
                prompt_accept_offer_with_events(
                    &runtime,
                    &transfer_id,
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
                    if !cli.global.quiet {
                        let _ = writeln!(
                            stderr,
                            "Transfer {transfer_id} was already handled by another client."
                        );
                    }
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
            if args.verify_code.is_some()
                || offer.transfer["verification_code"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            {
                accept_params["verification_code_confirmed"] = json!(true);
            }

            if let Err(err) = runtime
                .call(ControlMethod::TransferAccept, Some(accept_params))
                .await
            {
                if matches!(
                    err.code,
                    ErrorCode::StaleOperationRejected | ErrorCode::InvalidStateTransition
                ) {
                    // Single-winner arbitration: another attached client already handled this offer.
                    if !cli.global.quiet {
                        let _ = writeln!(
                            stderr,
                            "Transfer {transfer_id} was already handled by another client."
                        );
                    }
                    if !args.watch {
                        break CliExitCode::Success;
                    }
                    continue;
                }
                break emit_core_error(cli, &err, stderr);
            }
        }

        // 3. Track the accepted transfer through progress ticks to completion.
        let code = track_transfer_until_terminal(
            cli,
            &runtime,
            &transfer_id,
            timeout_deadline,
            fields.as_deref(),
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
        // In `--watch` mode, Ctrl+C or runtime shutdown terminates the loop;
        // individual transfer failures keep watching for subsequent offers.
        if code == CliExitCode::Cancelled || code == CliExitCode::Timeout {
            break code;
        }
    };

    let _ = runtime.finish().await;
    exit_code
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
        pending.push_back(QueuedOffer {
            transfer: transfer.clone(),
            peer_device: payload.get("peer_device").cloned(),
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
                        "local OmniDrop runtime IPC stream closed while waiting for offers",
                    );
                    return Err(emit_core_error(cli, &err, stderr));
                };
                if is_owner_shutting_down(&ev) {
                    let err = CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local OmniDrop runtime host is shutting down",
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
// Live `transfer view --watch`
// -----------------------------------------------------------------------------

pub(crate) async fn handle_transfer_view_watch<WOut: Write, WErr: Write>(
    cli: &Cli,
    runtime: &mut CliRuntime,
    transfer_id: &str,
    fields: Option<&[String]>,
    is_tty: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Err(err) = runtime.subscribe_events(false).await {
        return emit_core_error(cli, &err, stderr);
    }

    let initial = match runtime
        .call(
            ControlMethod::TransferGet,
            Some(json!({ "transfer_id": transfer_id })),
        )
        .await
    {
        Ok(v) => v,
        Err(err) => return emit_core_error(cli, &err, stderr),
    };

    if is_terminal_state_str(initial["state"].as_str()) {
        return emit_transfer_summary(&initial, fields, is_tty, false, stdout, stderr);
    }

    // Read-only watch: Ctrl+C exits 4 WITHOUT cancelling the observed transfer (`specs/clients/cli.md` §4.8).
    loop {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                return CliExitCode::Cancelled;
            }
            maybe_ev = runtime.recv_event() => {
                let Some(ev) = maybe_ev else {
                    let err = CoreError::new(
                        ErrorCode::RuntimeIpcUnavailable,
                        "local OmniDrop runtime IPC stream closed",
                    );
                    return emit_core_error(cli, &err, stderr);
                };
                if is_owner_shutting_down(&ev) {
                    let err = CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local OmniDrop runtime host is shutting down",
                    );
                    return emit_core_error(cli, &err, stderr);
                }
                match ev.event {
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
                        let final_tr = runtime
                            .call(
                                ControlMethod::TransferGet,
                                Some(json!({ "transfer_id": transfer_id })),
                            )
                            .await
                            .unwrap_or(initial);
                        return emit_transfer_summary(&final_tr, fields, is_tty, false, stdout, stderr);
                    }
                    EventKind::TransferStateChanged
                        if ev.payload["transfer_id"].as_str() == Some(transfer_id) =>
                    {
                        let state = ev.payload["state"].as_str().unwrap_or("");
                        if is_terminal_state_str(Some(state)) {
                            let final_tr = runtime
                                .call(
                                    ControlMethod::TransferGet,
                                    Some(json!({ "transfer_id": transfer_id })),
                                )
                                .await
                                .unwrap_or(initial);
                            if state == "completed" {
                                return emit_transfer_summary(
                                    &final_tr, fields, is_tty, false, stdout, stderr,
                                );
                            }
                            let code = resolve_terminal_error_code(state, &ev.payload, &final_tr);
                            let msg = final_tr["error_message"]
                                .as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("transfer ended in state '{state}'"));
                            return emit_core_error(cli, &CoreError::new(code, msg), stderr);
                        }
                    }
                    _ => {}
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
    fields: Option<&[String]>,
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
                        "local OmniDrop runtime IPC stream closed during transfer",
                    );
                    return emit_core_error(cli, &err, stderr);
                };
                if is_owner_shutting_down(&ev) {
                    let err = CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local OmniDrop runtime host is shutting down",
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
                            fields,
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
                            if let Some(code) = ev.payload["verification_code"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                            {
                                let _ = writeln!(stderr, "Verification code: {code}");
                                let _ = stderr.flush();
                            }
                        } else if state == "completed" {
                            let final_tr =
                                fetch_or_fallback_transfer(runtime, transfer_id, &ev.payload).await;
                            let code = emit_transfer_summary(
                                &final_tr,
                                fields,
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
    fields: Option<&[String]>,
    is_tty: bool,
    ndjson_mode: bool,
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> CliExitCode {
    if let Some(fields) = fields {
        if ndjson_mode {
            return match write_projected_ndjson_line(val, fields, stdout, stderr) {
                Ok(()) => CliExitCode::Success,
                Err(code) => code,
            };
        }
        return write_projected_json_object(val, fields, stdout, stderr);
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
                    let _ = writeln!(stdout, "  [text] {text}");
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
                        let _ = writeln!(stdout, "text\t{text}");
                    }
                }
            }
        }
    }
    let _ = stdout.flush();
    CliExitCode::Success
}

fn write_projected_ndjson_line<WOut: Write, WErr: Write>(
    val: &Value,
    fields: &[String],
    stdout: &mut WOut,
    stderr: &mut WErr,
) -> Result<(), CliExitCode> {
    let projected = project_object(val, fields);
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

// -----------------------------------------------------------------------------
// Interactive confirmation prompts (non-blocking w.r.t. Ctrl+C and live events)
// -----------------------------------------------------------------------------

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
                        "local OmniDrop runtime IPC stream closed",
                    ));
                };
                if is_owner_shutting_down(&ev) {
                    return PromptOutcome::RemoteFailed(CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local OmniDrop runtime host is shutting down",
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
    pending_offers: &mut VecDeque<QueuedOffer>,
    seen_offer_ids: &mut HashSet<String>,
    stderr: &mut WErr,
) -> OfferPromptDecision {
    let _ = write!(stderr, "Accept incoming transfer? [y/N] ");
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
                        "local OmniDrop runtime IPC stream closed",
                    ));
                };
                if is_owner_shutting_down(&ev) {
                    return OfferPromptDecision::RuntimeClosed(CoreError::new(
                        ErrorCode::RuntimeOwnerShuttingDown,
                        "local OmniDrop runtime host is shutting down",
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

// Keep `TransferState` imported and verified if needed.
#[allow(dead_code)]
fn _assert_terminal_matches(state: TransferState) -> bool {
    state.is_terminal()
}
