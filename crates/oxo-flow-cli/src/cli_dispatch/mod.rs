//! CLI startup and per-family subcommand dispatch.
//!
//! The clap schema stays at the crate root (`main.rs`); this module owns
//! everything the entry point executes: the removed-command hint, clap
//! command customization (platform-config defaults, help template, color
//! policy), the `--json` support gate, the tracing subscriber, and the
//! dispatch into the per-family handler modules. The body moved verbatim
//! out of `main` (issue #1490); startup/logging/telemetry ordering is
//! unchanged.

mod ai;
mod data;
mod infra;
mod observe;
mod project;
mod quality;
mod run;

use crate::{Cli, ClusterAction, Commands, EnvAction, ProvenanceAction};
use anyhow::Result;
use clap::{CommandFactory, FromArgMatches};

/// Process entry point: startup preflight, then subcommand dispatch.
pub(crate) async fn run() -> Result<()> {
    // Removed commands (issue #76) get a migration hint instead of clap's
    // bare "unrecognized subcommand" (issue #142 H2).
    if let Some(hint) = legacy_command_hint() {
        eprintln!("{hint}");
        eprintln!("Run 'oxo-flow --help' to see the current command set.");
        std::process::exit(1);
    }

    // clap prints -h/--help during parsing, so pick the banner variant up
    // front: colors only on an interactive terminal, and never when
    // NO_COLOR is set or --no-color was passed.
    let use_color = std::io::IsTerminal::is_terminal(&std::io::stdout())
        && std::env::var_os("NO_COLOR").is_none()
        // args_os, not args: clap itself works on OsString and never
        // panics on non-UTF-8 arguments (bioinformatics paths included).
        && !std::env::args_os().any(|arg| arg == "--no-color");
    let matches = {
        let mut command = Cli::command();
        // Platform config file (oxo-flow.web.toml / OXO_FLOW_CONFIG)
        // supplies the lowest-precedence defaults for `serve` — the same
        // tier the standalone web binary honors (flag > env > file >
        // built-in). The desktop app ships the CLI, so it must resolve
        // the file too.
        if let Some(cfg) = oxo_flow_web::config::load() {
            if let Some(mode) = cfg.server.mode {
                let mode = clap::builder::OsStr::from(mode);
                command = command
                    .mut_subcommand("serve", |c| c.mut_arg("mode", |a| a.default_value(mode)));
            }
            if let Some(host) = cfg.server.host {
                let host = clap::builder::OsStr::from(host);
                command = command
                    .mut_subcommand("serve", |c| c.mut_arg("host", |a| a.default_value(host)));
            }
            if let Some(port) = cfg.server.port {
                let port = clap::builder::OsStr::from(port.to_string());
                command = command
                    .mut_subcommand("serve", |c| c.mut_arg("port", |a| a.default_value(port)));
            }
            if let Some(base_path) = cfg.server.base_path {
                let base_path = clap::builder::OsStr::from(base_path);
                command = command.mut_subcommand("serve", |c| {
                    c.mut_arg("base_path", |a| a.default_value(base_path))
                });
            }
        }
        command = command.help_template(if use_color {
            crate::banner::HELP_TEMPLATE
        } else {
            crate::banner::HELP_TEMPLATE_PLAIN
        });
        if !use_color {
            // Also disable clap's own help styling (bold headings etc.).
            command = command.color(clap::ColorChoice::Never);
        }
        command.get_matches()
    };
    let cli = Cli::from_arg_matches(&matches)?;

    // One colour policy for every output surface: `--no-color`, NO_COLOR,
    // and background runs (whose stderr is the run log, issue #194 A3).
    // The tracing layer used to key off the redirect variable alone, so
    // `--no-color`/NO_COLOR still painted ANSI escapes into redirected
    // stderr (audit finding).
    // #541: stderr is where the narrative goes — a redirected stderr must
    // not receive ANSI escapes even when stdout is still a TTY (the exact
    // population `2> err.log` serves). Both the colored crate override and
    // the tracing subscriber's with_ansi read this.
    use std::io::IsTerminal;
    let color_disabled = cli.no_color
        || std::env::var_os("NO_COLOR").is_some()
        || std::env::var_os("OXO_FLOW_STDERR_ALREADY_REDIRECTED").is_some()
        || !std::io::stderr().is_terminal();
    if color_disabled {
        colored::control::set_override(false);
    }

    // ── `--json` support gate (audit finding) ───────────────────────────
    // The global flag is accepted everywhere but only a subset of commands
    // emit a JSON document; the rest silently ignored it. Fail fast with
    // the command's name instead of exiting 0 with unusable stdout.
    if cli.json && !json_supported(&cli.command) {
        let name = matches.subcommand_name().unwrap_or("this command");
        let hint = match &cli.command {
            Commands::Report { .. } => " — `report` selects JSON with `-f json`",
            _ => "",
        };
        anyhow::bail!(
            "`oxo-flow {name}` does not support --json yet{hint}.\n  \
             Drop --json to run it normally, or use a command whose JSON \
             document is implemented (run, dry-run, validate, lint, test, \
             status, wait, batch, resume, info, knowledge, diagnostics, \
             schema, license, ai, provenance verify, provenance diff, \
             provenance attest, provenance attest-verify, \
             audit verify, verify-data, graph, runs gc, import, export-dsl, lock, \
             diff (the workflow text diff), env list/check, cluster \
             status/cancel/logs)."
        );
    }
    // A background run never executes the workflow in the foreground
    // process, so there is no run summary to write: reject the combination
    // rather than exit 0 with zero bytes on stdout (audit finding).
    if cli.json
        && let Commands::Run {
            background: true, ..
        } = &cli.command
    {
        anyhow::bail!(
            "`run --background` cannot be combined with --json: the foreground \
             invocation only launches the detached child, so no run summary \
             exists to emit.\n  Drop --json, or run in the foreground to get \
             the machine-readable summary."
        );
    }

    let default_level = if cli.quiet {
        "error"
    } else if cli.verbose {
        "debug"
    } else {
        "info"
    };
    // The archived run log (`.oxo-flow/logs/oxo-flow.log`) must always carry
    // the structured execution events (workflow_started / rule_completed /
    // …) — they are the machine-readable audit trail (#194 B3), not debug
    // chatter. A user's `RUST_LOG=warn` must not silently strip them, so the
    // `execution_event` target is pinned to `info` ahead of any env filter.
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default_level));
    let env_filter = env_filter.add_directive(
        "execution_event=info"
            .parse()
            .expect("static execution_event directive parses"),
    );
    tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(false)
        .with_ansi(!color_disabled)
        // Logs go to stderr so machine-readable stdout (graph DOT output,
        // --json, pipes into dot/other tools) stays clean.
        .with_writer(crate::logging::TeeWriter)
        .init();

    // Suppress banner in quiet mode
    crate::commands::set_quiet_mode(cli.quiet);

    match cli.command {
        command @ (Commands::Run { .. }
        | Commands::Resume { .. }
        | Commands::DryRun { .. }
        | Commands::Batch { .. }) => run::dispatch(command, cli.json, cli.verbose).await?,
        command @ (Commands::Validate { .. }
        | Commands::Lint { .. }
        | Commands::Format { .. }
        | Commands::Touch { .. }
        | Commands::Clean { .. }
        | Commands::Test { .. }) => quality::dispatch(command, cli.json, cli.verbose).await?,
        command @ (Commands::Ai { .. } | Commands::Template { .. } | Commands::Debug { .. }) => {
            ai::dispatch(command, cli.json).await?
        }
        command @ (Commands::Import { .. }
        | Commands::ExportDsl { .. }
        | Commands::ExportCwl { .. }
        | Commands::Export { .. }
        | Commands::Diff { .. }
        | Commands::Pull { .. }
        | Commands::VerifyData { .. }
        | Commands::Schema
        | Commands::Lock { .. }
        | Commands::Publish { .. }) => data::dispatch(command, cli.json).await?,
        command @ (Commands::Info { .. }
        | Commands::Graph { .. }
        | Commands::Status { .. }
        | Commands::Wait { .. }
        | Commands::Knowledge { .. }
        | Commands::Diagnostics { .. }
        | Commands::Report { .. }
        | Commands::Provenance { .. }
        | Commands::Audit { .. }) => observe::dispatch(command, cli.json).await?,
        command @ (Commands::Config { .. }
        | Commands::Serve { .. }
        | Commands::Env { .. }
        | Commands::Runs { .. }
        | Commands::Cluster { .. }
        | Commands::Completions { .. }
        | Commands::License { .. }) => infra::dispatch(command, cli.json).await?,
        command @ (Commands::Init { .. } | Commands::AgentDocs { .. }) => {
            project::dispatch(command)?
        }
    }

    Ok(())
}

/// Commands whose `--json` document is implemented.
///
/// The global flag is accepted by every subcommand, but most have no JSON
/// output — they used to ignore it and exit 0 with human text (or nothing)
/// on stdout, which scripts read as a malformed document (audit finding).
/// Unsupported commands now reject the flag instead; `report` additionally
/// gets a pointer at its own `-f json`.
fn json_supported(command: &Commands) -> bool {
    match command {
        Commands::Run { .. }
        | Commands::DryRun { .. }
        | Commands::Validate { .. }
        | Commands::Lint { .. }
        | Commands::Test { .. }
        | Commands::Status { .. }
        | Commands::Wait { .. }
        | Commands::Batch { .. }
        | Commands::Resume { .. }
        | Commands::Info { .. }
        | Commands::Knowledge { .. }
        | Commands::Diagnostics { .. }
        | Commands::Schema
        | Commands::License { .. }
        | Commands::Ai { .. } => true,
        // `import --json` emits one machine-readable translation document
        // (issue #1332).
        Commands::Import { .. } => true,
        // `export-dsl --json` emits one machine-readable export document
        // (issue #1319), mirroring the import document's shape.
        Commands::ExportDsl { .. } => true,
        // `export-cwl --json` emits the same document shape for the CWL
        // export (issue #1526).
        Commands::ExportCwl { .. } => true,
        // `diff --json` emits one machine-readable diff document (issue #1330).
        Commands::Diff { .. } => true,
        Commands::Provenance { action } => matches!(
            action,
            ProvenanceAction::Verify { .. }
                | ProvenanceAction::Diff { .. }
                | ProvenanceAction::Attest { .. }
                | ProvenanceAction::AttestVerify { .. }
                // `provenance export-crate --json` keeps stdout a single
                // machine-readable document: the metadata itself without
                // -o, a crate summary with it (issue #1526).
                | ProvenanceAction::ExportCrate { .. }
        ),
        Commands::VerifyData { .. } => true,
        // `audit verify --json` emits one machine-readable verification
        // document (issue #1372).
        Commands::Audit { .. } => true,
        Commands::Runs { .. } => true,
        // `graph --json` emits the machine-readable DAG document (nodes,
        // edges, parallel_groups, critical_path, metrics) shared with the
        // web API; the diagram formats are unaffected.
        Commands::Graph { .. } => true,
        // `lock --json` emits one machine-readable write/check report
        // (issue #1399).
        Commands::Lock { .. } => true,
        // `env list` / `env check` emit documents (issue #1336); `env create`
        // and `env gc` still run tools and keep their human output.
        Commands::Env { action } => {
            matches!(action, EnvAction::List { .. } | EnvAction::Check { .. })
        }
        // The monitoring half of the family emits JSON documents; `submit`
        // still generates scripts and has no document to emit.
        Commands::Cluster { action } => matches!(
            action,
            ClusterAction::Status { .. }
                | ClusterAction::Cancel { .. }
                | ClusterAction::Logs { .. }
        ),
        _ => false,
    }
}

/// Migration hint for commands removed in v0.13 (issue #76).
///
/// clap would otherwise answer `oxo-flow history` with a bare
/// "unrecognized subcommand" (and `watch` even suggested unrelated
/// commands); scripts and muscle memory deserve the actual migration
/// path (issue #142 H2). Returns the hint when the first positional
/// argument names a removed command.
fn legacy_command_hint() -> Option<String> {
    let mut args = std::env::args_os().skip(1);
    // Global flags are all boolean and take no values, so skipping them
    // by name finds the subcommand position deterministically.
    for arg in args.by_ref() {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "-v" | "--verbose" | "-q" | "--quiet" | "--json" | "--no-color" | "-h" | "--help"
            | "-V" | "--version" => continue,
            "history" => {
                return Some(
                    "'history' was removed in v0.13 — 'oxo-flow status --timing' shows run \
                     history with wall times."
                        .into(),
                );
            }
            "package" => {
                return Some(
                    "'package' was removed in v0.13 — use 'oxo-flow export' (compose support \
                     included)."
                        .into(),
                );
            }
            "profile" => {
                return Some(
                    "'profile' was removed in v0.13 — use 'run --profile <NAME>' (or dry-run) \
                     instead."
                        .into(),
                );
            }
            "watch" => {
                return Some(
                    "'watch' was removed in v0.13 with no replacement — poll 'oxo-flow status' \
                     (or 'status --timing') instead."
                        .into(),
                );
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod cluster_json_tests {
    use super::json_supported;
    use crate::{Cli, ClusterAction, Commands};
    use clap::Parser;

    /// Parse a CLI in a thread with a generous stack.
    ///
    /// Deriving the clap command tree for the full subcommand set needs more
    /// than the test harness's default 2 MiB thread stack on macOS debug
    /// builds — adding the 40th subcommand (issue #1399) tipped a previously
    /// marginal tree over the edge and aborted this test. A 16 MiB thread
    /// keeps the assertion about the real parser without weakening it.
    fn parse_cli(args: &[&str]) -> Cli {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || Cli::try_parse_from(owned))
            .expect("test thread spawns")
            .join()
            .expect("test thread does not panic")
            .expect("args parse")
    }

    #[test]
    fn cluster_monitoring_subcommands_accept_global_json() {
        // Issue #1085 C5: `cluster status|cancel|logs --json` used to be
        // rejected by the global-flag support gate.
        for args in [
            vec!["oxo-flow", "cluster", "status", "--json"],
            vec!["oxo-flow", "cluster", "cancel", "1", "--json"],
            vec!["oxo-flow", "cluster", "logs", "1", "--json"],
        ] {
            let cli = parse_cli(&args);
            assert!(cli.json, "{args:?}");
            assert!(json_supported(&cli.command), "{args:?}");
        }
    }

    #[test]
    fn cluster_logs_accepts_queue_for_cloud_regions() {
        // GCP needs the location and Tencent the zone to resolve a bare id;
        // AWS reads its region from the AWS config.
        let cli = parse_cli(&[
            "oxo-flow",
            "cluster",
            "logs",
            "job-1",
            "--queue",
            "ap-shanghai-5",
        ]);
        match cli.command {
            Commands::Cluster {
                action: ClusterAction::Logs { queue, .. },
            } => assert_eq!(queue.as_deref(), Some("ap-shanghai-5")),
            _ => panic!("expected cluster logs"),
        }
    }

    #[test]
    fn cluster_submit_still_rejects_json() {
        // `submit` generates scripts; it has no JSON document to emit, and
        // silently ignoring the flag would violate the gate's contract.
        let cli = parse_cli(&["oxo-flow", "cluster", "submit", "wf.oxoflow", "--json"]);
        assert!(!json_supported(&cli.command));
    }
}
