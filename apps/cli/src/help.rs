//! Uniform custom help renderer for all `dazzdrop` command levels
//! (root, command groups, and leaf commands).

use std::fmt::Write as _;

/// Structured help definition rendered uniformly across all commands.
struct HelpDoc {
    summary: &'static str,
    usage: &'static [&'static str],
    command_groups: &'static [(&'static str, &'static [(&'static str, &'static str)])],
    flags: &'static [(&'static str, &'static str)],
    examples: &'static [&'static str],
    learn_more: &'static [&'static str],
}

/// Renders the custom help page for a command path (e.g. `&[]` for root,
/// `&["send"]` for `dazzdrop send`, `&["device", "pair"]` for `dazzdrop device pair`).
pub fn render_command_help(path: &[&str]) -> String {
    let doc = lookup_help_doc(path);
    render_doc(doc)
}

fn lookup_help_doc(path: &[&str]) -> &'static HelpDoc {
    match path {
        [] => &ROOT_HELP,
        ["send"] => &SEND_HELP,
        ["receive"] => &RECEIVE_HELP,
        ["device"] => &DEVICE_HELP,
        ["device", "list"] => &DEVICE_LIST_HELP,
        ["device", "pair"] => &DEVICE_PAIR_HELP,
        ["device", "trust"] => &DEVICE_TRUST_HELP,
        ["device", "probe"] => &DEVICE_PROBE_HELP,
        ["web"] => &WEB_HELP,
        ["web", "list"] => &WEB_LIST_HELP,
        ["web", "approve"] => &WEB_APPROVE_HELP,
        ["web", "reject"] => &WEB_REJECT_HELP,
        ["web", "close"] => &WEB_CLOSE_HELP,
        ["status"] => &STATUS_HELP,
        ["config"] => &CONFIG_HELP,
        ["config", "list"] => &CONFIG_LIST_HELP,
        ["config", "get"] => &CONFIG_GET_HELP,
        ["config", "set"] => &CONFIG_SET_HELP,
        ["daemon"] => &DAEMON_HELP,
        ["daemon", "start"] => &DAEMON_START_HELP,
        ["daemon", "stop"] => &DAEMON_STOP_HELP,
        ["daemon", "status"] => &DAEMON_STATUS_HELP,
        _ => &ROOT_HELP,
    }
}

fn render_doc(doc: &HelpDoc) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{}", doc.summary);

    if !doc.usage.is_empty() {
        out.push_str("\nUSAGE\n");
        for line in doc.usage {
            let _ = writeln!(out, "  {line}");
        }
    }

    if !doc.command_groups.is_empty() {
        let max_cmd_width = doc
            .command_groups
            .iter()
            .flat_map(|(_, items)| items.iter())
            .map(|(name, _)| name.len() + 1) // include trailing ':'
            .max()
            .unwrap_or(0)
            .max(10);

        for (heading, items) in doc.command_groups {
            let _ = writeln!(out, "\n{heading}");
            for (name, desc) in *items {
                let label = format!("{name}:");
                let _ = writeln!(out, "  {label:<width$}  {desc}", width = max_cmd_width);
            }
        }
    }

    if !doc.flags.is_empty() {
        let has_short = doc.flags.iter().any(|(spec, _)| spec.starts_with('-'));
        let formatted_specs: Vec<String> = doc
            .flags
            .iter()
            .map(|(spec, _)| {
                if has_short && spec.starts_with("--") {
                    format!("    {spec}")
                } else {
                    (*spec).to_string()
                }
            })
            .collect();

        let max_flag_width = formatted_specs.iter().map(String::len).max().unwrap_or(0);

        out.push_str("\nFLAGS\n");
        for (spec, (_, desc)) in formatted_specs.iter().zip(doc.flags.iter()) {
            let _ = writeln!(out, "  {spec:<width$}  {desc}", width = max_flag_width);
        }
    }

    if !doc.examples.is_empty() {
        out.push_str("\nEXAMPLES\n");
        for ex in doc.examples {
            let _ = writeln!(out, "  {ex}");
        }
    }

    if !doc.learn_more.is_empty() {
        out.push_str("\nLEARN MORE\n");
        for line in doc.learn_more {
            let _ = writeln!(out, "  {line}");
        }
    }

    out
}

// -----------------------------------------------------------------------------
// Root help
// -----------------------------------------------------------------------------

const ROOT_HELP: HelpDoc = HelpDoc {
    summary: "Drop files, folders, and text across devices from the command line.",
    usage: &["dazzdrop <command> [subcommand] [flags]"],
    command_groups: &[
        (
            "CORE COMMANDS",
            &[
                ("send", "Send files, folders, or text to a device"),
                ("receive", "Listen for and receive incoming transfers"),
                ("device", "Discover, pair, trust, and probe devices"),
                ("web", "Share with a browser using a temporary web session"),
            ],
        ),
        (
            "ADDITIONAL COMMANDS",
            &[
                ("status", "Show runtime status, adapters, and transfers"),
                ("config", "View and update local settings and protocols"),
                ("daemon", "Manage the background runtime daemon"),
            ],
        ),
    ],
    flags: &[
        ("-h, --help", "Show help for command"),
        ("-V, --version", "Show dazzdrop version"),
    ],
    examples: &[
        "$ dazzdrop send ./report.pdf -d \"MacBook Pro\"",
        "$ echo \"hello\" | dazzdrop send -d \"MacBook Pro\"",
        "$ dazzdrop receive -o ~/Downloads -y",
        "$ dazzdrop web ./photos.zip",
    ],
    learn_more: &[
        "Use `dazzdrop <command> --help` for more information about a command.",
        "Environment: DAZZDROP_IPC, DAZZDROP_DATA_DIR, DAZZDROP_PROMPT_DISABLED, NO_COLOR",
    ],
};

// -----------------------------------------------------------------------------
// Core commands: send, receive, device, web
// -----------------------------------------------------------------------------

const SEND_HELP: HelpDoc = HelpDoc {
    summary: "Send files, folders, or text to a device.",
    usage: &["dazzdrop send [path...] [flags]"],
    command_groups: &[],
    flags: &[
        ("-d, --to <string>", "Target device name, ID, or host:port"),
        (
            "-p, --protocol <string>",
            "Protocol: {dazzdrop|localsend|quick_share|airdrop}",
        ),
        ("--text <string>", "Send text or link instead of files"),
        ("--clipboard", "Send current clipboard content"),
        ("--pin <string>", "Receiver PIN (prompts if required)"),
        ("--detach", "Continue in desktop or daemon runtime"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop send ./report.pdf -d \"MacBook Pro\"",
        "$ dazzdrop send ./notes.txt -d 192.168.1.20:53317 -p localsend",
        "$ echo \"hello\" | dazzdrop send -d \"MacBook Pro\"",
        "$ dazzdrop send ./archive.zip -d \"MacBook Pro\" --detach",
    ],
    learn_more: &[
        "Omit `-d/--to` in an interactive terminal to pick from nearby devices.",
        "Piped UTF-8 stdin is sent automatically when no path or `--text` is given.",
    ],
};

const RECEIVE_HELP: HelpDoc = HelpDoc {
    summary: "Listen for and receive incoming transfers.",
    usage: &["dazzdrop receive [flags]"],
    command_groups: &[],
    flags: &[
        ("-o, --dir <path>", "Save incoming files to directory"),
        (
            "-f, --from <string>",
            "Accept offers only from matching sender",
        ),
        ("-y, --yes", "Accept incoming offers without prompting"),
        ("-w, --watch", "Keep listening for multiple transfers"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop receive",
        "$ dazzdrop receive -o ~/Downloads -y",
        "$ dazzdrop receive -f \"MacBook Pro\" -w",
    ],
    learn_more: &["`-y/--yes` applies only to this command and does not change saved settings."],
};

const DEVICE_HELP: HelpDoc = HelpDoc {
    summary: "Discover, pair, trust, and probe devices.",
    usage: &[
        "dazzdrop device [flags]",
        "dazzdrop device <command> [flags]",
    ],
    command_groups: &[(
        "COMMANDS",
        &[
            (
                "list",
                "List nearby and trusted devices (default, alias: ls)",
            ),
            ("pair", "Create or join a device pairing"),
            ("trust", "View or manage trusted devices"),
            ("probe", "Probe a device endpoint directly"),
        ],
    )],
    flags: &[
        (
            "-p, --protocol <string>",
            "Filter by protocol: {dazzdrop|localsend|quick_share|airdrop}",
        ),
        ("-w, --watch", "Watch for device updates continuously"),
        ("--all", "Include offline trusted devices"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop device",
        "$ dazzdrop device ls -p localsend -w",
        "$ dazzdrop device pair",
        "$ dazzdrop device probe 192.168.1.20:53317 -p localsend",
    ],
    learn_more: &["Use `dazzdrop device <command> --help` for more information about a command."],
};

const DEVICE_LIST_HELP: HelpDoc = HelpDoc {
    summary: "List nearby and trusted devices.",
    usage: &["dazzdrop device list [flags]"],
    command_groups: &[],
    flags: &[
        (
            "-p, --protocol <string>",
            "Filter by protocol: {dazzdrop|localsend|quick_share|airdrop}",
        ),
        ("-w, --watch", "Watch for device updates continuously"),
        ("--all", "Include offline trusted devices"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop device list",
        "$ dazzdrop device ls --all --json",
        "$ dazzdrop device ls -p dazzdrop -w",
    ],
    learn_more: &[],
};

const DEVICE_PAIR_HELP: HelpDoc = HelpDoc {
    summary: "Create a pairing invitation or join an existing pairing.",
    usage: &["dazzdrop device pair [qr-or-code] [flags]"],
    command_groups: &[],
    flags: &[
        ("--confirm <string>", "Confirm a pending pairing by ID"),
        ("--reject <string>", "Reject a pending pairing by ID"),
        ("--no-wait", "Return immediately without waiting for confirmation"),
        ("-y, --yes", "Confirm pairing automatically without prompting"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop device pair",
        "$ dazzdrop device pair 123-456",
        "$ dazzdrop device pair --no-wait --json",
        "$ dazzdrop device pair --confirm pair_123",
    ],
    learn_more: &[
        "Omit `[qr-or-code]` to create a new pairing invitation; pass a QR payload, code, or device ID to join.",
    ],
};

const DEVICE_TRUST_HELP: HelpDoc = HelpDoc {
    summary: "View or manage trusted devices.",
    usage: &["dazzdrop device trust [device-id] [flags]"],
    command_groups: &[],
    flags: &[
        (
            "--trust",
            "Mark a paired device as trusted (default with device-id)",
        ),
        ("--untrust", "Mark device as untrusted"),
        ("--block", "Block device"),
        ("--remove", "Remove trust record and pinned key"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop device trust",
        "$ dazzdrop device trust dev_123 --block",
        "$ dazzdrop device trust dev_123 --remove",
    ],
    learn_more: &["Omit `[device-id]` to list all saved trust records."],
};

const DEVICE_PROBE_HELP: HelpDoc = HelpDoc {
    summary: "Probe a device endpoint directly by address.",
    usage: &["dazzdrop device probe <endpoint> [flags]"],
    command_groups: &[],
    flags: &[
        (
            "-p, --protocol <string>",
            "Protocol: {dazzdrop|localsend|quick_share|airdrop}",
        ),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop device probe 192.168.1.20:43210",
        "$ dazzdrop device probe 192.168.1.20:53317 -p localsend",
        "$ dazzdrop device probe 192.168.1.20:54321 -p quick_share",
        "$ dazzdrop device probe https://192.168.1.20:8770 -p airdrop",
        "$ dazzdrop device probe https://192.168.1.20:53317",
    ],
    learn_more: &[],
};

const WEB_HELP: HelpDoc = HelpDoc {
    summary: "Share with a browser using a temporary web session.",
    usage: &[
        "dazzdrop web [path...] [flags]",
        "dazzdrop web <command> [flags]",
    ],
    command_groups: &[(
        "COMMANDS",
        &[
            ("list", "List active web sessions (alias: ls)"),
            ("approve", "Approve a pending browser guest"),
            ("reject", "Reject a pending browser guest"),
            ("close", "Close an active web session"),
        ],
    )],
    flags: &[
        ("--receive-only", "Only accept uploads from browser"),
        (
            "--detach",
            "Keep session active in desktop or daemon runtime",
        ),
        ("-y, --yes", "Auto-approve browser guest and uploads"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop web",
        "$ dazzdrop web ./report.pdf --detach",
        "$ dazzdrop web --receive-only -y",
        "$ dazzdrop web ls",
    ],
    learn_more: &["Use `dazzdrop web <command> --help` for more information about a command."],
};

const WEB_LIST_HELP: HelpDoc = HelpDoc {
    summary: "List active or recently closed web sessions.",
    usage: &["dazzdrop web list [flags]"],
    command_groups: &[],
    flags: &[
        ("--all", "Include closed and expired sessions"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &["$ dazzdrop web ls", "$ dazzdrop web list --all --json"],
    learn_more: &[],
};

const WEB_APPROVE_HELP: HelpDoc = HelpDoc {
    summary: "Approve a pending browser guest for a web session.",
    usage: &["dazzdrop web approve <session-id> <peer-id> [flags]"],
    command_groups: &[],
    flags: &[
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &["$ dazzdrop web approve ws_123 guest_456"],
    learn_more: &[],
};

const WEB_REJECT_HELP: HelpDoc = HelpDoc {
    summary: "Reject a pending browser guest for a web session.",
    usage: &["dazzdrop web reject <session-id> <peer-id> [flags]"],
    command_groups: &[],
    flags: &[
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &["$ dazzdrop web reject ws_123 guest_456"],
    learn_more: &[],
};

const WEB_CLOSE_HELP: HelpDoc = HelpDoc {
    summary: "Close an active web session and revoke its access token.",
    usage: &["dazzdrop web close <session-id> [flags]"],
    command_groups: &[],
    flags: &[
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &["$ dazzdrop web close ws_123"],
    learn_more: &[],
};

// -----------------------------------------------------------------------------
// Additional commands: status, config, daemon
// -----------------------------------------------------------------------------

const STATUS_HELP: HelpDoc = HelpDoc {
    summary: "Show runtime status, protocol adapters, and transfers.",
    usage: &["dazzdrop status [flags]"],
    command_groups: &[],
    flags: &[
        ("--history", "Show recent transfer history"),
        ("-L, --limit <int>", "Maximum number of history entries"),
        ("--cancel <string>", "Cancel an active transfer by ID"),
        (
            "--clear",
            "Clear completed transfer history (keeps saved files)",
        ),
        ("-f, --force", "Skip confirmation when clearing history"),
        ("-w, --watch", "Stream live runtime events continuously"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop status",
        "$ dazzdrop status --history -L 10",
        "$ dazzdrop status --cancel tr_123",
        "$ dazzdrop status --clear -f",
    ],
    learn_more: &[],
};

const CONFIG_HELP: HelpDoc = HelpDoc {
    summary: "View and update local identity, receive settings, and protocol controls.",
    usage: &["dazzdrop config <command> [flags]"],
    command_groups: &[(
        "COMMANDS",
        &[
            ("list", "List all configuration keys and values (alias: ls)"),
            ("get", "Read a single configuration key"),
            ("set", "Update a configuration key"),
        ],
    )],
    flags: &[("-h, --help", "Show help for command")],
    examples: &[
        "$ dazzdrop config ls",
        "$ dazzdrop config get display_name",
        "$ dazzdrop config set display_name \"Workstation\"",
        "$ dazzdrop config set localsend.enabled false",
    ],
    learn_more: &["Use `dazzdrop config <command> --help` for more information about a command."],
};

const CONFIG_LIST_HELP: HelpDoc = HelpDoc {
    summary: "List all configuration keys and values.",
    usage: &["dazzdrop config list [flags]"],
    command_groups: &[],
    flags: &[
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &["$ dazzdrop config ls", "$ dazzdrop config list --json"],
    learn_more: &[],
};

const CONFIG_GET_HELP: HelpDoc = HelpDoc {
    summary: "Read a single configuration key.",
    usage: &["dazzdrop config get <key> [flags]"],
    command_groups: &[],
    flags: &[
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop config get display_name",
        "$ dazzdrop config get localsend.pin_configured",
    ],
    learn_more: &[],
};

const CONFIG_SET_HELP: HelpDoc = HelpDoc {
    summary: "Update a configuration key or protocol control.",
    usage: &["dazzdrop config set <key> <value> [flags]"],
    command_groups: &[],
    flags: &[
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop config set display_name \"Workstation\"",
        "$ dazzdrop config set receive_directory ~/Downloads",
        "$ dazzdrop config set localsend.enabled false",
        "$ dazzdrop config set localsend.require_pin true",
    ],
    learn_more: &["Protocol keys: <protocol>.enabled, <protocol>.require_pin, <protocol>.pin."],
};

const DAEMON_HELP: HelpDoc = HelpDoc {
    summary: "Manage the background persistent local runtime daemon.",
    usage: &["dazzdrop daemon <command> [flags]"],
    command_groups: &[(
        "COMMANDS",
        &[
            ("start", "Start the headless background runtime"),
            ("stop", "Stop the running daemon"),
            ("status", "Check whether the local daemon is running"),
        ],
    )],
    flags: &[("-h, --help", "Show help for command")],
    examples: &[
        "$ dazzdrop daemon start",
        "$ dazzdrop daemon status",
        "$ dazzdrop daemon stop",
    ],
    learn_more: &["Use `dazzdrop daemon <command> --help` for more information about a command."],
};

const DAEMON_START_HELP: HelpDoc = HelpDoc {
    summary: "Start the headless persistent local runtime daemon.",
    usage: &["dazzdrop daemon start [flags]"],
    command_groups: &[],
    flags: &[
        ("--json", "Output startup info as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &["$ dazzdrop daemon start"],
    learn_more: &[],
};

const DAEMON_STOP_HELP: HelpDoc = HelpDoc {
    summary: "Stop the running headless local runtime daemon.",
    usage: &["dazzdrop daemon stop [flags]"],
    command_groups: &[],
    flags: &[
        ("-f, --force", "Abort active transfers and stop immediately"),
        ("--json", "Output result as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &["$ dazzdrop daemon stop", "$ dazzdrop daemon stop -f"],
    learn_more: &[],
};

const DAEMON_STATUS_HELP: HelpDoc = HelpDoc {
    summary: "Check whether a local DazzDrop runtime host is active.",
    usage: &["dazzdrop daemon status [flags]"],
    command_groups: &[],
    flags: &[
        ("--json", "Output runtime info as JSON"),
        ("-h, --help", "Show help for command"),
    ],
    examples: &[
        "$ dazzdrop daemon status",
        "$ dazzdrop daemon status --json",
    ],
    learn_more: &[],
};

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_PATHS: &[&[&str]] = &[
        &[],
        &["send"],
        &["receive"],
        &["device"],
        &["device", "list"],
        &["device", "pair"],
        &["device", "trust"],
        &["device", "probe"],
        &["web"],
        &["web", "list"],
        &["web", "approve"],
        &["web", "reject"],
        &["web", "close"],
        &["status"],
        &["config"],
        &["config", "list"],
        &["config", "get"],
        &["config", "set"],
        &["daemon"],
        &["daemon", "start"],
        &["daemon", "stop"],
        &["daemon", "status"],
    ];

    #[test]
    fn all_help_pages_use_uniform_uppercase_sections_without_clap_defaults_or_jargon() {
        for path in ALL_PATHS {
            let rendered = render_command_help(path);
            assert!(
                rendered.contains("\nUSAGE\n"),
                "missing USAGE header for {path:?}:\n{rendered}"
            );
            assert!(
                rendered.contains("\nFLAGS\n"),
                "missing FLAGS header for {path:?}:\n{rendered}"
            );
            assert!(
                !rendered.contains("\nOptions:\n") && !rendered.contains("\nUsage:"),
                "found default clap section header in {path:?}:\n{rendered}"
            );
            assert!(
                !rendered.contains("(dazzdrop only)"),
                "found jargon '(dazzdrop only)' in {path:?}:\n{rendered}"
            );
            assert!(
                !rendered.contains("(overrides DAZZDROP_IPC)"),
                "found jargon '(overrides DAZZDROP_IPC)' in {path:?}:\n{rendered}"
            );
            assert!(
                !rendered.contains("--ipc") && !rendered.contains("--non-interactive"),
                "hidden automation flag leaked into visible help for {path:?}:\n{rendered}"
            );
        }
    }

    #[test]
    fn root_help_contains_exact_lean_7_command_surface() {
        let root = render_command_help(&[]);
        assert!(root
            .starts_with("Drop files, folders, and text across devices from the command line.\n"));
        assert!(root.contains("CORE COMMANDS\n"));
        assert!(root.contains("ADDITIONAL COMMANDS\n"));
        assert!(root.contains("  send:"));
        assert!(root.contains("  receive:"));
        assert!(root.contains("  device:"));
        assert!(root.contains("  web:"));
        assert!(root.contains("  status:"));
        assert!(root.contains("  config:"));
        assert!(root.contains("  daemon:"));
        assert!(root.contains("-h, --help"));
        assert!(root.contains("-V, --version"));
        assert!(!root.contains("transfer:"));
        assert!(!root.contains("adapter:"));
        assert!(!root.contains("completion:"));
    }
}
