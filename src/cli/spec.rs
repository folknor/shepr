//! The clap model of the whole command line. This is the only argv parser:
//! `main` parses argv with [`command`] once, then `cli` converts command
//! matches into typed arguments before dispatching to a handler. Value
//! validation lives here as value parsers, so a bad value is a usage error
//! (exit 2) instead of a transport error.
//!
//! This clap schema is deliberately the only parser and there is no separate
//! declarative invocation model beside it. The typed parsers read
//! `ArgMatches` through ids declared here, including shepr-launch's command
//! and flag constants. In a dev build `matches.rs` rejects an id the spec never
//! declared (clap checks ids only under `debug_assertions`), and its tests keep
//! a spec and a parser that disagree from drifting. A release build reads an
//! undeclared id as absent.

use clap::{Arg, ArgAction, Command, ValueHint};

use shepr_launch::invocation::{
    COMMAND_CLIENT, COMMAND_DETECT, COMMAND_MAN, COMMAND_REMOTE_CLIENT_BRIDGE,
    COMMAND_REMOTE_WAIT_FOR_SERVER, COMMAND_SERVER, COMMAND_STATUS, COMMAND_STOP, FLAG_ALL,
    FLAG_EXPECT_BOOT, FLAG_JSON, FLAG_START, PROGRAM_NAME, option_name_from_flag,
};

pub(super) fn command() -> Command {
    let command = Command::new(PROGRAM_NAME)
        .bin_name(PROGRAM_NAME)
        .about("terminal workspace manager for AI coding agents")
        .disable_help_flag(true)
        .disable_version_flag(true)
        .arg(help_flag())
        .arg(
            Arg::new("version")
                .short('V')
                .long("version")
                .action(ArgAction::SetTrue)
                .help("Print version and exit"),
        )
        .subcommand(status_command())
        .subcommand(stop_command())
        .subcommand(detect_command())
        .subcommand(drive_command())
        .subcommand(man_command())
        .subcommand(
            Command::new(COMMAND_CLIENT)
                .hide(true)
                .about("Connect to a running server"),
        )
        .subcommand(
            Command::new(COMMAND_REMOTE_CLIENT_BRIDGE)
                .hide(true)
                .about("Relay a remote client connection over stdio")
                .arg(
                    option(option_name_from_flag(FLAG_START), "BUILD")
                        .value_parser(build_id)
                        .help("Start this host's server when none is running, for a caller of this build"),
                ),
        )
        .subcommand(
            Command::new(COMMAND_REMOTE_WAIT_FOR_SERVER)
                .hide(true)
                .about("Wait until this host's server is running, starting nothing"),
        );
    configure_help(command, 0)
}

fn configure_help(command: Command, depth: usize) -> Command {
    // `disable_help_flag` is a *global* clap setting: once set on the root
    // (so the root can use its own plain `help` flag instead of clap's
    // immediate-exit one, see `help_flag`), it is unconditionally OR'd into
    // every descendant's settings when the tree is built, and there is no
    // public API to unset a setting a parent set globally. So subcommands
    // can't get clap's automatic `-h`/`--help` back by calling
    // `disable_help_flag(false)` on themselves; that call is silently
    // overridden. Instead, give every non-root command its own `-h`/`--help`
    // arg with the real help action, which works fine even though the
    // automatic one stays suppressed.
    let command = if depth == 0 {
        command
    } else {
        command.arg(
            Arg::new("help")
                .short('h')
                .long("help")
                .action(ArgAction::Help)
                .help("Print help"),
        )
    };
    command
        .disable_help_subcommand(true)
        .mut_subcommands(|subcommand| configure_help(subcommand, depth + 1))
}

/// A command that only groups subcommands. Invoked bare, it prints its help
/// to stderr and exits 2.
fn group(name: &'static str) -> Command {
    Command::new(name)
        .subcommand_required(true)
        .arg_required_else_help(true)
}

fn status_command() -> Command {
    Command::new(COMMAND_STATUS)
        .about("Show this installation and the state of its server")
        .arg(flag(option_name_from_flag(FLAG_JSON)))
        .arg(
            flag(option_name_from_flag(FLAG_ALL))
                .help("Also show the server of every machine in client.toml, over SSH"),
        )
        .subcommand(
            Command::new(COMMAND_SERVER)
                .about("Show running server status")
                .arg(flag(option_name_from_flag(FLAG_JSON))),
        )
        .subcommand(
            Command::new(COMMAND_CLIENT)
                .about("Show local client status")
                .arg(flag(option_name_from_flag(FLAG_JSON))),
        )
}

fn stop_command() -> Command {
    Command::new(COMMAND_STOP)
        .about("Stop the running server and every pane in it, whatever its build")
        .arg(expect_boot_option())
        .arg(
            flag(option_name_from_flag(FLAG_ALL))
                .conflicts_with(option_name_from_flag(FLAG_EXPECT_BOOT))
                .help("Also stop the server of every machine in client.toml, over SSH"),
        )
}

fn man_command() -> Command {
    Command::new(COMMAND_MAN)
        .about("Read a bundled manual, or list them")
        .arg(super::man::topic_argument())
}

pub(super) fn drive_command() -> Command {
    use shepr_launch::invocation::{COMMAND_DRIVE, DRIVE_RECEIVE};
    let machine = Arg::new("machine")
        .required(true)
        .help("Exact machine label from drive list");
    let pane = Arg::new("pane")
        .required(true)
        .help("Public pane_id such as w2:p1");
    let text = Arg::new("text").required(true).help(format!(
        "Quoted prompt, at most {} UTF-8 bytes",
        shepr_api::MAX_DRIVE_PROMPT_BYTES
    ));
    group(COMMAND_DRIVE)
        .about("List machines and agents, drive Claude Code or Codex and check receipts (JSON)")
        .after_help(
            "Use only owner-authorized targets. Choose the local host or a client.toml label.
SSH never prompts. All but project require running servers.
Preview after the batch or on request. Only explicit owner consent permits fleet sync.

  shepr drive list
  shepr drive project bygg shepr
  shepr drive start bygg shepr 'Review the tests'
  shepr drive start --agent codex --profile NAME MACHINE PROJECT TEXT
  shepr drive wait bygg w2:p1 SUBMISSION
  shepr drive read bygg w2:p1
  shepr drive prompt bygg w2:p1 OFFER 'Explain the first failure'

Copy pane_id and submission from start or prompt. Wait checks that submission.
Only outcome accepted confirms receipt. Unknown means do not resend. Failed means
the operation failed. Exit 0 includes unknown. Exit 1 signals an error.
State and last_reply can reflect other turns. Use a fresh non-null offer from
read or wait only on an idle agent. See shepr man drive.",
        )
        .subcommand(
            Command::new("list")
                .about("List machines, workspaces, panes, agents and states, optionally on one machine")
                .arg(machine.clone().required(false)),
        )
        .subcommand(
            Command::new("project")
                .about("Check a remote directory and preview fleet changes with cowbell (fetch only)")
                .arg(machine.clone())
                .arg(Arg::new("project").required(true).help("One top-level cowbell project")),
        )
        .subcommand(
            Command::new("start")
                .about("Start Claude Code or Codex in a new workspace in PROJECT on MACHINE")
                .arg(option("profile","NAME").help("Use this hrafnar profile on the target for the chosen agent"))
                .arg(option("expected-profile","JSON").hide(true).requires("profile"))
                .arg(option("agent", "AGENT").value_parser(["claude", "codex"]).default_value("claude"))
                .arg(machine.clone())
                .arg(Arg::new("project").required(true).help("One directory name such as shepr"))
                .arg(text.clone()),
        )
        .subcommand(
            Command::new("read")
                .about("Read state, latest receipt, last_reply and single-use offer")
                .arg(machine.clone())
                .arg(pane.clone()),
        )
        .subcommand(
            Command::new("prompt")
                .about("Send one follow-up with an idle agent's single-use offer")
                .arg(machine.clone())
                .arg(pane.clone())
                .arg(Arg::new("offer").required(true).help("Single-use offer from read or wait"))
                .arg(text),
        )
        .subcommand(
            Command::new("wait")
                .about("Poll for matching receipt or launch failure. Timeout leaves acceptance unknown")
                .arg(machine)
                .arg(pane)
                .arg(Arg::new("submission").required(true).help("Submission ID from start or prompt"))
                .arg(option("seconds","SECONDS")
                    .default_value("30")
                    .value_parser(clap::value_parser!(u64).range(1..=shepr_launch::limits::DRIVE_WAIT_SECONDS))
                    .help("Polling budget in seconds (1-300)")),
        )
        .subcommand(
            Command::new("master")
                .about("Read one master drive call from stdin")
                .hide(true),
        )
        .subcommand(
            Command::new(DRIVE_RECEIVE)
                .about("Handle one drive request on this host")
                .hide(true),
        )
}

fn detect_command() -> Command {
    group(COMMAND_DETECT)
        .about("Capture and explain what the agent detector sees")
        .after_help("PANE is a pane id such as w1:p1.")
        .subcommand(
            Command::new("capture")
                .about(
                    "Print the screen text, OSC title and OSC progress the detector evaluates \
                     for a pane, as JSON that `explain --file` reads back",
                )
                .arg(pane_id_argument().required(true)),
        )
        .subcommand(
            Command::new("explain")
                .about("Explain a pane's effective state beside the current screen verdict")
                .override_usage(
                    "shepr detect explain <PANE> [OPTIONS]\n       shepr detect explain --file <PATH> --agent <LABEL> [OPTIONS]",
                )
                .after_help(
                    "Output gives the effective pane state and its source separately from the \
                     current screen manifest verdict and rule evidence. A hook-owned state \
                     includes its screen-detection skip reason. A saved capture has no pane \
                     state; it reports the manifest verdict as state.",
                )
                .arg(pane_id_argument().required_unless_present("file").conflicts_with("file"))
                .arg(
                    path_option("file", "PATH")
                        .requires("agent")
                        .help(format!(
                            "Evaluate a saved capture locally, without a server (at most {} MiB)",
                            shepr_api::MAX_RESPONSE_BYTES >> 20
                        )),
                )
                .arg(
                    option("agent", "LABEL")
                        .value_parser(manifest_label)
                        .requires("file")
                        .help("Agent manifest to evaluate the --file capture against"),
                )
                .arg(json_flag())
                .arg(
                    Arg::new("verbose")
                        .short('v')
                        .long("verbose")
                        .action(ArgAction::SetTrue)
                        .help("List every evaluated rule with its evidence"),
                ),
        )
}

/// A live detection target: a pane id. Malformed values are rejected by the
/// parser, before any request is sent.
fn pane_id_argument() -> Arg {
    Arg::new("pane").value_name("PANE").value_parser(pane_id)
}

fn pane_id(value: &str) -> Result<shepr_protocol::PublicPaneId, String> {
    value
        .parse::<shepr_protocol::PublicPaneId>()
        .map_err(|_| format!("{value:?} is not a pane id (expected e.g. w1:p1)"))
}

/// Parses labels through the detector's own resolver so this list cannot
/// drift from the manifests compiled into the binary. Known agents without a
/// bundled screen manifest are not valid targets for `explain --file`.
fn manifest_label(value: &str) -> Result<String, String> {
    let explanation = shepr_detect::manifest::explain_for_label(
        value,
        shepr_detect::manifest::DetectionInput {
            screen: "",
            osc_title: None,
            osc_progress: None,
        },
    );
    match explanation.agent {
        shepr_detect::manifest::ExplainedAgent::Known(agent)
            if shepr_detect::manifest::bundled_manifest_source(agent).is_some() =>
        {
            Ok(agent.label().to_owned())
        }
        _ => Err(format!("{value:?} is not a bundled screen-manifest label")),
    }
}

fn json_flag() -> Arg {
    flag(option_name_from_flag(FLAG_JSON))
}

/// Shepr's own use over SSH: stop the server only if it is the boot that was
/// observed, so a server that replaced it is left running. Malformed identities
/// are rejected by the parser (a usage error), before any request is sent.
fn expect_boot_option() -> Arg {
    let long = option_name_from_flag(FLAG_EXPECT_BOOT);
    Arg::new(long)
        .long(long)
        .value_name("BOOT")
        .action(ArgAction::Set)
        .value_parser(boot_id)
        .hide(true)
        .help("Stop only the server process with this boot identity")
}

fn build_id(value: &str) -> Result<shepr_protocol::BuildIdentity, String> {
    value
        .parse::<shepr_protocol::BuildIdentity>()
        .map_err(|_| format!("{value:?} is not a build identity"))
}

fn boot_id(value: &str) -> Result<shepr_protocol::BootId, String> {
    value
        .parse::<shepr_protocol::BootId>()
        .map_err(|_| format!("{value:?} is not a server boot identity"))
}

fn help_flag() -> Arg {
    Arg::new("help")
        .short('h')
        .long("help")
        .action(ArgAction::SetTrue)
        .help("Show help")
}

fn flag(name: &'static str) -> Arg {
    Arg::new(name).long(name).action(ArgAction::SetTrue)
}

fn option(name: &'static str, value_name: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(value_name)
        .action(ArgAction::Set)
}

fn path_option(name: &'static str, value_name: &'static str) -> Arg {
    option(name, value_name).value_hint(ValueHint::AnyPath)
}

#[cfg(test)]
mod tests {
    use clap::{Arg, ArgAction, Command};

    fn collect_subcommand_paths(
        cmd: &Command,
        path: &mut Vec<String>,
        paths: &mut Vec<Vec<String>>,
    ) {
        for subcommand in cmd.get_subcommands() {
            path.push(subcommand.get_name().to_string());
            paths.push(path.clone());
            collect_subcommand_paths(subcommand, path, paths);
            path.pop();
        }
    }

    fn collect_leaf_subcommand_paths(
        cmd: &Command,
        path: &mut Vec<String>,
        paths: &mut Vec<Vec<String>>,
    ) {
        for subcommand in cmd.get_subcommands() {
            path.push(subcommand.get_name().to_string());
            if subcommand.get_subcommands().next().is_none() {
                paths.push(path.clone());
            } else {
                collect_leaf_subcommand_paths(subcommand, path, paths);
            }
            path.pop();
        }
    }

    fn sample_value(arg: &Arg) -> String {
        arg.get_value_parser()
            .possible_values()
            .into_iter()
            .flatten()
            .next()
            .map_or_else(
                || match arg.get_id().as_str() {
                    "pane" => "w1:p1".to_string(),
                    _ => "value".to_string(),
                },
                |value| value.get_name().to_string(),
            )
    }

    fn append_argument(cmd: &Command, id: &str, args: &mut Vec<String>) {
        let arg = cmd
            .get_arguments()
            .find(|arg| arg.get_id().as_str() == id)
            .unwrap_or_else(|| panic!("missing argument {id}"));
        if matches!(
            arg.get_action(),
            ArgAction::SetTrue | ArgAction::SetFalse | ArgAction::Count
        ) {
            if let Some(long) = arg.get_long() {
                args.push(format!("--{long}"));
            } else if let Some(short) = arg.get_short() {
                args.push(format!("-{short}"));
            }
            return;
        }

        let value = sample_value(arg);
        if let Some(long) = arg.get_long() {
            args.push(format!("--{long}"));
            args.push(value);
        } else if let Some(short) = arg.get_short() {
            args.push(format!("-{short}"));
            args.push(value);
        } else {
            args.push(value);
        }
    }

    fn append_required_arguments(cmd: &Command, args: &mut Vec<String>) {
        let mut selected = Vec::new();
        for arg in cmd.get_arguments().filter(|arg| arg.is_required_set()) {
            let id = arg.get_id().as_str().to_string();
            append_argument(cmd, &id, args);
            selected.push(id);
        }
        for group in cmd.get_groups().filter(|group| group.is_required_set()) {
            if group.get_args().any(|id| {
                selected
                    .iter()
                    .any(|selected| selected.as_str() == id.as_str())
            }) {
                continue;
            }
            if let Some(id) = group.get_args().next() {
                append_argument(cmd, id.as_str(), args);
                selected.push(id.as_str().to_string());
            }
        }
    }

    fn sample_leaf_invocation(spec: &Command, path: &[String]) -> Vec<String> {
        let mut args = vec!["shepr".to_string()];
        append_required_arguments(spec, &mut args);
        let mut current = spec;
        for name in path {
            let subcommand = current
                .get_subcommands()
                .find(|subcommand| subcommand.get_name() == name.as_str())
                .unwrap_or_else(|| panic!("missing command path segment {name}"));
            args.push(name.clone());
            append_required_arguments(subcommand, &mut args);
            current = subcommand;
        }
        // `detect explain` accepts either a pane or a local file and requires
        // one through a conditional argument rule rather than an ArgGroup.
        if path.iter().map(String::as_str).eq(["detect", "explain"]) {
            args.push("w1:p1".to_string());
        }
        args
    }

    fn assert_command_descriptions(cmd: &Command, path: &mut Vec<String>) {
        if !path.is_empty() {
            assert!(
                cmd.get_about().is_some(),
                "missing completion description for {}",
                path.join(" ")
            );
        }
        for subcommand in cmd.get_subcommands() {
            path.push(subcommand.get_name().to_string());
            assert_command_descriptions(subcommand, path);
            path.pop();
        }
    }

    /// Renders what `shepr <path> <flag>` prints, via the real parser.
    fn rendered_help(path: &[String], flag: &str) -> String {
        let mut args = vec!["shepr".to_string()];
        args.extend(path.iter().cloned());
        args.push(flag.to_string());
        let error = super::command()
            .try_get_matches_from(&args)
            .expect_err("help flag should stop parsing");
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::DisplayHelp,
            "help was not handled for shepr {}",
            path.join(" ")
        );
        error.render().to_string()
    }

    #[test]
    fn spec_describes_all_completion_commands() {
        let cmd = super::command();
        assert_command_descriptions(&cmd, &mut Vec::new());
    }

    #[test]
    fn spec_passes_clap_invariants() {
        super::command().debug_assert();
    }

    #[test]
    fn generated_remote_cli_arguments_parse_with_the_cli_spec() {
        use shepr_remote::RemoteCliCommand;

        use crate::cli::{CliCommand, Launch, parse_launch, status, stop};

        // Parses what the producer emits and checks what the parser made of it,
        // so a spelling that parses into the wrong command fails too.
        fn parse(command: RemoteCliCommand<'_>) -> Launch {
            let mut argv = vec![super::PROGRAM_NAME.to_owned()];
            argv.extend(command.args().into_iter().map(str::to_owned));
            parse_launch(&argv)
                .unwrap_or_else(|code| panic!("{command:?} should parse, exit code {code}"))
        }

        let invocation = parse(RemoteCliCommand::Overview);
        assert!(matches!(
            &invocation,
            Launch::Cli(command)
                if matches!(
                    **command,
                    CliCommand::Status(status::Command::Overview { json: true, all: false })
                )
        ));

        let invocation = parse(RemoteCliCommand::ClientStatus);
        assert!(matches!(
            &invocation,
            Launch::Cli(command)
                if matches!(**command, CliCommand::ClientStatus { json: true })
        ));

        let invocation = parse(RemoteCliCommand::ServerStatus);
        assert!(matches!(
            &invocation,
            Launch::Cli(command)
                if matches!(**command, CliCommand::Status(status::Command::Server { json: true }))
        ));

        let invocation = parse(RemoteCliCommand::client_bridge(
            shepr_remote::BridgeMode::Attach,
        ));
        assert!(matches!(invocation, Launch::ClientBridge));

        let invocation = parse(RemoteCliCommand::client_bridge(
            shepr_remote::BridgeMode::Start(shepr_protocol::BuildIdentity::for_this_build()),
        ));
        assert!(matches!(
            invocation,
            Launch::StartingClientBridge(caller) if caller.is_this_build()
        ));

        let invocation = parse(RemoteCliCommand::WaitForServer);
        assert!(matches!(invocation, Launch::WaitForServer));

        let invocation = parse(RemoteCliCommand::ServerStop {
            expected_boot: &"4242-1700000000".parse().expect("boot identity"),
        });
        assert!(matches!(
            &invocation,
            Launch::Cli(command)
                if matches!(
                    &**command,
                    CliCommand::Stop(stop::Command::Local { expected_boot: Some(boot) })
                        if boot == "4242-1700000000"
                )
        ));
    }

    #[test]
    fn every_cli_spec_leaf_parses_to_a_typed_command() {
        // Every leaf must reach a typed variant.
        let spec = super::command();
        let mut paths = Vec::new();
        collect_leaf_subcommand_paths(&spec, &mut Vec::new(), &mut paths);
        let launch_only = ["client", "remote-client-bridge", "remote-wait-for-server"];
        let mut classified = 0;

        for path in paths {
            if launch_only.contains(&path[0].as_str()) {
                continue;
            }
            let argv = sample_leaf_invocation(&spec, &path);
            let matches = spec
                .clone()
                .try_get_matches_from(&argv)
                .unwrap_or_else(|error| panic!("{} should parse: {error}", path.join(" ")));
            let Some((name, command_matches)) = matches.subcommand() else {
                panic!("{} did not parse as a CLI command", path.join(" "));
            };
            assert!(
                super::super::CliCommand::from_matches(name, command_matches).is_some(),
                "{} has no typed command",
                path.join(" ")
            );
            classified += 1;
        }

        assert!(classified > 0, "the spec has no classified CLI leaves");
    }

    #[test]
    fn every_spec_subcommand_renders_short_and_long_help() {
        let mut paths = Vec::new();
        collect_subcommand_paths(&super::command(), &mut Vec::new(), &mut paths);

        for path in paths {
            for flag in ["-h", "--help"] {
                let output = rendered_help(&path, flag);
                assert!(
                    output.contains(&format!("Usage: shepr {}", path.join(" "))),
                    "unexpected help for shepr {}: {output}",
                    path.join(" ")
                );
            }
        }
    }

    #[test]
    fn spec_has_only_the_kept_command_groups() {
        let cmd = super::command();
        let mut names = cmd
            .get_subcommands()
            .map(Command::get_name)
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "client",
                "detect",
                "drive",
                "man",
                "remote-client-bridge",
                "remote-wait-for-server",
                "status",
                "stop",
            ]
        );
    }

    #[test]
    fn drive_start_defaults_to_claude_and_accepts_either_agent() {
        for (options, expected) in [
            (&[][..], "claude"),
            (&["--agent", "claude"], "claude"),
            (&["--agent", "codex"], "codex"),
        ] {
            let args = ["shepr", "drive", "start"]
                .into_iter()
                .chain(options.iter().copied())
                .chain(["bygg", "shepr", "review"]);
            let matches = super::command()
                .try_get_matches_from(args)
                .expect("valid start");
            let start = matches
                .subcommand_matches("drive")
                .expect("drive")
                .subcommand_matches("start")
                .expect("start");
            assert_eq!(
                start.get_one::<String>("agent").map(String::as_str),
                Some(expected)
            );
        }
    }

    #[test]
    fn bad_values_are_usage_errors() {
        for args in [
            &["shepr", "detect", "capture", "agent-name"][..],
            &[
                "shepr", "drive", "start", "--agent", "other", "bygg", "shepr", "review",
            ],
            &["shepr", "detect", "explain", "not-a-pane"],
            &["shepr", "detect", "explain", "--file", "screen.txt"],
            &[
                "shepr",
                "detect",
                "explain",
                "--file",
                "screen.txt",
                "--agent",
                "claud",
            ],
            &[
                "shepr",
                "detect",
                "explain",
                "--file",
                "screen.txt",
                "--agent",
                "omp",
            ],
        ] {
            let error = super::command()
                .try_get_matches_from(args)
                .expect_err("bad value should be rejected");
            assert_eq!(error.exit_code(), 2, "{args:?}");
        }
    }
}
