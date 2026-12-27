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

// `EnvAction` / `ProvenanceAction` are re-used by the child dispatch modules
// through `super::` paths.
use crate::{Cli, Commands, EnvAction, ProvenanceAction};
use anyhow::Result;
use clap::{CommandFactory, FromArgMatches};

/// Parse a CLI in a thread with a generous stack.
///
/// Deriving the clap command tree for the full subcommand set needs more
/// than the test harness's default 2 MiB thread stack on macOS debug
/// builds — adding the 40th subcommand (issue #1399) tipped a previously
/// marginal tree over the edge and aborted a test. A 16 MiB thread keeps
/// assertions about the real parser without weakening them.
#[cfg(test)]
pub(crate) fn parse_cli_with_stack(args: &[&str]) -> std::result::Result<Cli, String> {
    use clap::Parser;
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || Cli::try_parse_from(owned).map_err(|error| error.to_string()))
        .expect("test thread spawns")
        .join()
        .expect("test thread does not panic")
}

/// Restore the platform-default SIGPIPE disposition for one-shot commands.
///
/// Rust's runtime sets SIGPIPE to `SIG_IGN` at startup, so a consumer that
/// closes early (`oxo-flow knowledge search … | head -1`) turns the next
/// `println!` into an EPIPE that panics with "failed printing to stdout"
/// (exit 101). Every Unix CLI is expected to die quietly on SIGPIPE;
/// restoring `SIG_DFL` gives that behavior without touching the hundreds of
/// `println!` call sites.
///
/// Long-running servers keep Rust's ignore: a client disconnecting a TCP
/// stream delivers SIGPIPE to the writer, and defaulting would kill
/// `oxo-flow serve` instead of surfacing a write error.
#[cfg(unix)]
#[allow(unsafe_code)] // strictly justified by the SAFETY comment below
fn restore_default_sigpipe(cli: &Cli) {
    if matches!(cli.command, Commands::Serve { .. }) {
        return;
    }
    // SAFETY: `signal(2)` with `SIG_DFL` is async-signal-safe, touches no
    // Rust-owned memory, and is the process-wide disposition change this
    // function exists to make. It runs before any output thread is spawned.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn restore_default_sigpipe(_cli: &Cli) {}

/// Notice a global `--json` swallowed by a trailing override capture.
///
/// `run`/`dry-run` accept trailing `KEY=VALUE` / `--KEY VALUE` overrides via
/// clap's `trailing_var_arg`; once that positional starts consuming, a later
/// `--json` is captured as an override token instead of the global flag. The
/// override parser deliberately rejects a command flag in that position with
/// actionable guidance ("command flag, not a config override" — the object
/// that swallows the flag must not silently run), but the rejection then
/// exited with ZERO stdout because the dispatcher never saw `--json`
/// (audit C13). Detect the swallowed token and enable the flag so the
/// command's documented one-document-on-every-exit-path contract holds; the
/// token itself stays in the override vector so the actionable placement
/// error is preserved.
fn recover_swallowed_json(cli: &mut Cli) {
    let has_json = |args: &[String]| args.iter().any(|arg| arg == "--json");
    let found = match &cli.command {
        // The trailing override positional is `config_overrides`; `args` is
        // the separate `--arg KEY=VALUE` vector (never trailing-captured).
        Commands::Run {
            args,
            config_overrides,
            ..
        }
        | Commands::DryRun {
            args,
            config_overrides,
            ..
        } => has_json(args) || has_json(config_overrides),
        _ => false,
    };
    if found {
        cli.json = true;
    }
}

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
        // The `--json` help lists every JSON-emitting command; generate it
        // from the one registry (`JSON_COMMAND_PATHS`) instead of a
        // hand-copied prose list that drifts (audit C7).
        command = command.mut_arg("json", |arg| arg.long_help(json_flag_help()));
        let args = normalize_help_args(&command, std::env::args_os());
        command.get_matches_from(args)
    };
    let mut cli = Cli::from_arg_matches(&matches)?;
    recover_swallowed_json(&mut cli);

    // Audit C6: a closed stdout pipe must terminate the process quietly via
    // SIGPIPE, not panic through a `println!` EPIPE. Servers keep Rust's
    // SIG_IGN (see the function docs).
    restore_default_sigpipe(&cli);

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
    if cli.json && !json_supported(&matches) {
        let name = command_path(&matches);
        let hint = match &cli.command {
            Commands::Report { .. } => " — `report` selects JSON with `-f json`",
            _ => "",
        };
        anyhow::bail!(
            "`oxo-flow {name}` does not support --json yet{hint}.\n  \
             Drop --json to run it normally, or use a command whose JSON \
             document is implemented: {}.",
            json_commands_doc()
        );
    }
    // A background run never executes the workflow in the foreground
    // process, so there is no run summary to write: reject the combination
    // rather than exit 0 with zero bytes on stdout (audit finding; issue
    // #1746 extends the same guard to `resume --background`/`--detach`).
    let background_command = match &cli.command {
        Commands::Run {
            background: true, ..
        } => Some("run --background"),
        Commands::Resume {
            background: true, ..
        } => Some("resume --background"),
        _ => None,
    };
    if cli.json
        && let Some(name) = background_command
    {
        anyhow::bail!(
            "`{name}` cannot be combined with --json: the foreground \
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

/// Every command path that emits a JSON document under the global `--json`
/// flag — THE canonical registry (audit C7).
///
/// The global flag is accepted by every subcommand, but most have no JSON
/// output. This table is the single source for three surfaces that had
/// drifted apart as hand-copied lists: the `--json` help text
/// ([`json_flag_help`]), the rejection message in [`mod@run`], and the support
/// check itself ([`json_supported`]). Sub-action families list only the
/// actions that actually emit a document (`env create`/`gc`, `cluster
/// submit` and `report` stay human/`-f json`).
///
/// Keep entries ordered by family: [`json_commands_doc`] groups consecutive
/// paths sharing their first word (`cluster status/cancel/logs`). A new
/// JSON-emitting command must be added HERE, never in a docs prose list —
/// `docs/guide/src/commands/init.md` points at this registry as canonical.
pub(crate) const JSON_COMMAND_PATHS: &[&str] = &[
    "run",
    "dry-run",
    "validate",
    "lint",
    "test",
    "status",
    "wait",
    "batch",
    "resume",
    "info",
    "knowledge search",
    "knowledge get",
    "knowledge list",
    "knowledge stats",
    "diagnostics list",
    "schema",
    "license",
    "ai",
    "import",
    "export-dsl",
    "export-cwl",
    "diff",
    "provenance verify",
    "provenance diff",
    "provenance attest",
    "provenance attest-verify",
    "provenance export-crate",
    "verify-data",
    "audit verify",
    "runs gc",
    "graph",
    "lock",
    "env list",
    "env check",
    "cluster status",
    "cluster cancel",
    "cluster logs",
];

/// Human-readable form of [`JSON_COMMAND_PATHS`], generated from the table
/// so help text and the rejection message can never drift from behavior.
pub(crate) fn json_commands_doc() -> String {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for path in JSON_COMMAND_PATHS {
        let (head, tail) = path.split_once(' ').unwrap_or((path, path));
        match groups.last_mut() {
            Some((group_head, tails)) if group_head == head => tails.push(tail.to_string()),
            _ => groups.push((head.to_string(), vec![tail.to_string()])),
        }
    }
    groups
        .into_iter()
        .map(|(head, tails)| {
            if tails.len() == 1 && tails[0] == head {
                head
            } else {
                format!("{head} {}", tails.join("/"))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Long help for the global `--json` flag (generated, see
/// [`JSON_COMMAND_PATHS`]).
fn json_flag_help() -> String {
    format!(
        "Output machine-readable JSON to stdout (human-readable logs stay on \
         stderr). Implemented by {}; every other command rejects the flag \
         instead of silently ignoring it. For info and knowledge, an explicit \
         `--format text` takes precedence over `--json`.",
        json_commands_doc()
    )
}

/// The parsed `--json`-gated command path (`"cluster logs"`, `"run"`, …),
/// built from clap's canonical subcommand names (aliases resolve to the
/// canonical name).
fn command_path(matches: &clap::ArgMatches) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut current = matches;
    while let Some((name, sub)) = current.subcommand() {
        parts.push(name);
        current = sub;
    }
    parts.join(" ")
}

/// Whether the parsed command path appears in [`JSON_COMMAND_PATHS`].
fn json_supported(matches: &clap::ArgMatches) -> bool {
    JSON_COMMAND_PATHS.contains(&command_path(matches).as_str())
}

/// The boolean global flags defined on the root command (`--verbose`/`-v`,
/// `--quiet`, `--no-color`, `--json`), read from the clap schema so the help
/// normalizer cannot drift from the real CLI (issue #1734: the old hard-coded
/// list included `-q`, which the root does not define — `-q` exists only on
/// `cluster submit` as `--queue`). Returns `(long spellings, short chars)`.
fn global_bool_flags(command: &clap::Command) -> (Vec<String>, Vec<char>) {
    let mut longs = Vec::new();
    let mut shorts = Vec::new();
    for arg in command
        .get_arguments()
        .filter(|arg| arg.is_global_set() && !arg.get_action().takes_values())
    {
        if let Some(aliases) = arg.get_long_and_visible_aliases() {
            longs.extend(aliases.into_iter().map(|long| format!("--{long}")));
        }
        if let Some(aliases) = arg.get_short_and_visible_aliases() {
            shorts.extend(aliases);
        }
    }
    (longs, shorts)
}

/// Is `token` a boolean global flag (long name, or a short cluster whose
/// every char is a global boolean short flag, e.g. `-v`/`-vv`)?
fn is_global_bool_token(token: &str, longs: &[String], shorts: &[char]) -> bool {
    if longs.iter().any(|flag| flag == token) {
        return true;
    }
    let Some(cluster) = token
        .strip_prefix('-')
        .filter(|rest| !rest.is_empty() && !rest.starts_with('-'))
    else {
        return false;
    };
    cluster.chars().all(|c| shorts.contains(&c))
}

/// Rewrite `oxo-flow help …` invocations whose trailing tokens clap's implicit
/// help subcommand cannot parse.
///
/// clap's implicit `help` subcommand (`parse_help_subcommand`) treats every
/// token after `help` as a subcommand name and errors with
/// `unrecognized subcommand '--help'` (exit 2) on any flag. Exact rules
/// (issue #1708, tightened by issue #1734):
///
/// - **Walking to `help`**: a `help` token is the implicit help subcommand
///   when it appears as the first non-flag token at the top level, or after a
///   parent subcommand that itself has subcommands (resolved from the clap
///   schema, so aliases work). Boolean global flags (`-v`/`--verbose`,
///   `--quiet`, `--no-color`, `--json`; from the schema, at the top level or
///   between a parent subcommand and `help`) are skipped. Anything else — a
///   value-taking option (`--format json help`, `-q` on `cluster submit`), an
///   unknown flag, or `--` — stops the walk, so clap reports its own error
///   and the argv is returned unchanged. A leaf like `run help --help` is
///   untouched (there `help` is a positional workflow path).
/// - **After `help`**: `-h`, `--help`, and boolean global flags are dropped
///   (clap's help subcommand would read them as subcommand names). A `--`
///   separator is dropped and everything after it is kept verbatim
///   (literal subcommand names). Any other token, including an unknown flag
///   such as `--weird` or `-x`, is kept verbatim so clap fails with
///   `unrecognized subcommand` instead of silently printing the root banner.
///
/// Examples:
///
/// - `help --help` → `help` (top-level help, exit 0)
/// - `help help --help` → `help help` (help for the help subcommand)
/// - `help run --help` / `help --no-color run` → `help run`
/// - `help -- run` → `help run` (`--` separator dropped)
/// - `help --weird` → `help --weird` (clap: unrecognized subcommand)
/// - `cluster help --help` → `cluster help`
/// - `cluster --json help --help` → `cluster --json help`
/// - `help cluster logs --json` → `help cluster logs`
/// - `-q help` / `cluster submit -q help` → unchanged (clap errors)
fn normalize_help_args<I>(command: &clap::Command, args: I) -> Vec<std::ffi::OsString>
where
    I: IntoIterator<Item = std::ffi::OsString>,
{
    let raw: Vec<std::ffi::OsString> = args.into_iter().collect();
    if raw.is_empty() {
        return raw;
    }
    let rest = &raw[1..];
    let (global_longs, global_shorts) = global_bool_flags(command);

    // Walk the subcommand path until the implicit `help` subcommand is hit.
    // `help_at` is the index (into `rest`) of the `help` token.
    let mut help_at: Option<usize> = None;
    let mut parent: Option<&clap::Command> = None;
    let mut idx = 0;
    while idx < rest.len() {
        let token = &rest[idx];
        let token_str = token.to_string_lossy();
        if token_str.starts_with('-') && token_str != "-" {
            // Flags before `help` are not part of the subcommand path.
            // Tolerate boolean global flags at any depth; stop at `--` or at
            // a flag that could take a value (`--format json help`,
            // `cluster submit -q help`), because the next token might be its
            // value rather than a subcommand.
            if token_str == "--" || !is_global_bool_token(&token_str, &global_longs, &global_shorts)
            {
                break;
            }
            idx += 1;
            continue;
        }
        if token_str == "help" {
            help_at = Some(idx);
            break;
        }
        let scope = parent.unwrap_or(command);
        let Some(sub) = scope.find_subcommand(token.as_os_str()) else {
            // Not a known subcommand (or a positional for a leaf command):
            // let clap report the error itself.
            break;
        };
        if !sub.has_subcommands() {
            // A leaf command has no implicit help subcommand: `help` here is
            // an ordinary positional value.
            break;
        }
        parent = Some(sub);
        idx += 1;
    }

    let Some(help_idx) = help_at else {
        return raw;
    };

    // Keep the subcommand path (and the original argv[0] / leading flags);
    // filter the tokens after the implicit `help` token per the doc comment.
    // `help_idx` indexes `rest`; the matching position in `raw` is +1 for
    // argv[0].
    let raw_help_idx = help_idx + 1;
    let mut normalized = Vec::with_capacity(raw.len());
    normalized.extend(raw[..=raw_help_idx].iter().cloned());
    let mut literal = false;
    for token in &rest[help_idx + 1..] {
        let s = token.to_string_lossy();
        if literal || s == "-" {
            normalized.push(token.clone());
            continue;
        }
        if s == "--" {
            // `--` ends option parsing: drop the separator, keep what
            // follows literally (`help -- run` → `help run`;
            // `help -- --weird` → `help --weird`, a clap error).
            literal = true;
            continue;
        }
        if s.starts_with('-')
            && ((s == "-h" || s == "--help")
                || is_global_bool_token(&s, &global_longs, &global_shorts))
        {
            continue;
        }
        normalized.push(token.clone());
    }
    normalized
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
    use super::{
        JSON_COMMAND_PATHS, command_path, json_commands_doc, json_supported, parse_cli_with_stack,
    };
    use crate::{Cli, ClusterAction, Commands};
    use clap::CommandFactory;

    /// Parse a CLI in a thread with a generous stack (the shared helper).
    fn parse_cli(args: &[&str]) -> Cli {
        parse_cli_with_stack(args).expect("args parse")
    }

    /// Parse clap matches (the input the dispatch-time support gate sees).
    fn parse_matches(args: &[&str]) -> clap::ArgMatches {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || Cli::command().try_get_matches_from(owned))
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
            let matches = parse_matches(&args);
            assert!(cli.json, "{args:?}");
            assert!(json_supported(&matches), "{args:?}");
            assert_eq!(command_path(&matches), args[1..3].join(" "), "{args:?}");
        }
    }

    #[test]
    fn json_registry_is_the_single_source() {
        // Audit C7: the supported set, the help text, and the rejection
        // message must all come from `JSON_COMMAND_PATHS`. Every entry must
        // name a real leaf command (typos/removals fail here), and the
        // generated prose must name every family.
        fn collect(cmd: &clap::Command, prefix: &mut Vec<String>, out: &mut Vec<String>) {
            for sub in cmd.get_subcommands() {
                let name = sub.get_name();
                if name == "help" {
                    continue;
                }
                prefix.push(name.to_string());
                if sub.get_subcommands().next().is_none() {
                    out.push(prefix.join(" "));
                }
                collect(sub, prefix, out);
                prefix.pop();
            }
        }
        // The full clap tree needs the generous stack (see `parse_cli`).
        let leaves = std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let mut leaves = Vec::new();
                collect(&Cli::command(), &mut Vec::new(), &mut leaves);
                leaves
            })
            .expect("test thread spawns")
            .join()
            .expect("clap tree walk does not panic");
        let mut seen = std::collections::BTreeSet::new();
        for path in JSON_COMMAND_PATHS {
            assert!(
                seen.insert((*path).to_string()),
                "duplicate registry entry {path}"
            );
            assert!(
                leaves.iter().any(|leaf| leaf == path),
                "`{path}` is not a registered command path; known: {leaves:?}"
            );
        }
        let doc = json_commands_doc();
        for expected in [
            "export-cwl",
            "lock",
            "provenance verify/diff/attest/attest-verify/export-crate",
            "env list/check",
            "cluster status/cancel/logs",
            "knowledge search/get/list/stats",
        ] {
            assert!(
                doc.contains(expected),
                "generated doc lacks `{expected}`: {doc}"
            );
        }
        // Every registry path is reachable through the generated prose.
        for path in JSON_COMMAND_PATHS {
            let head = path.split_once(' ').map_or(*path, |(head, _)| head);
            assert!(doc.contains(head), "doc lacks `{head}` for `{path}`: {doc}");
        }
    }

    #[test]
    fn unsupported_commands_are_rejected_and_documented_paths_accepted() {
        // `report` is the canonical unsupported command (it selects JSON
        // with `-f json`); `export-cwl` and `provenance export-crate` were
        // the entries missing from the old hand-copied lists.
        for args in [
            vec!["oxo-flow", "report", "--json"],
            vec!["oxo-flow", "init", "proj", "--json"],
            vec!["oxo-flow", "clean", "wf.oxoflow", "--json"],
        ] {
            let matches = parse_matches(&args);
            assert!(!json_supported(&matches), "{args:?}");
        }
        for args in [
            vec!["oxo-flow", "export-cwl", "wf.oxoflow", "--json"],
            vec!["oxo-flow", "provenance", "export-crate", "c.json", "--json"],
            vec!["oxo-flow", "lock", "wf.oxoflow", "--json"],
            vec!["oxo-flow", "env", "check", "wf.oxoflow", "--json"],
        ] {
            let matches = parse_matches(&args);
            assert!(json_supported(&matches), "{args:?}");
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
        let args = ["oxo-flow", "cluster", "submit", "wf.oxoflow", "--json"];
        let cli = parse_cli(&args);
        assert!(cli.json);
        assert!(!json_supported(&parse_matches(&args)));
    }

    /// Issue #1708: clap's implicit help subcommand treats every token after
    /// `help` as a subcommand name, so `oxo-flow help --help` exited 2 with
    /// `unrecognized subcommand '--help'`. The normalizer rewrites help
    /// invocations to the form clap turns into help output (exit 0) while
    /// leaving leaf positionals and unknown subcommands alone.
    #[test]
    fn help_invocations_with_trailing_flags_are_normalized() {
        use super::normalize_help_args;
        use clap::CommandFactory;

        let args = |raw: &[&str]| -> Vec<std::ffi::OsString> {
            raw.iter().map(std::ffi::OsString::from).collect::<Vec<_>>()
        };
        let run = |raw: &[&str]| -> Vec<String> {
            let cmd = std::thread::Builder::new()
                .stack_size(16 * 1024 * 1024)
                .spawn(Cli::command)
                .expect("test thread spawns")
                .join()
                .expect("clap tree walk does not panic");
            normalize_help_args(&cmd, args(raw))
                .into_iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };

        assert_eq!(run(&["oxo-flow", "help", "--help"]), ["oxo-flow", "help"]);
        assert_eq!(run(&["oxo-flow", "help", "-h"]), ["oxo-flow", "help"]);
        assert_eq!(
            run(&["oxo-flow", "help", "help", "--help"]),
            ["oxo-flow", "help", "help"]
        );
        assert_eq!(
            run(&["oxo-flow", "help", "run", "--help"]),
            ["oxo-flow", "help", "run"]
        );
        assert_eq!(
            run(&["oxo-flow", "help", "--no-color", "run"]),
            ["oxo-flow", "help", "run"]
        );
        assert_eq!(
            run(&["oxo-flow", "help", "cluster", "logs", "--json"]),
            ["oxo-flow", "help", "cluster", "logs"]
        );
        assert_eq!(
            run(&["oxo-flow", "cluster", "help", "--help"]),
            ["oxo-flow", "cluster", "help"]
        );
        // `plan` is a subcommand alias of `dry-run`; the schema walk resolves
        // it to the parent with subcommands... dry-run is a leaf, so `help`
        // after it is positional and untouched.
        assert_eq!(
            run(&["oxo-flow", "run", "help", "--help"]),
            ["oxo-flow", "run", "help", "--help"]
        );
        // Unknown subcommands are left for clap's own error.
        assert_eq!(
            run(&["oxo-flow", "help", "bogus", "--help"]),
            ["oxo-flow", "help", "bogus"]
        );
        // Non-help invocations pass through untouched.
        assert_eq!(
            run(&["oxo-flow", "run", "--help"]),
            ["oxo-flow", "run", "--help"]
        );
        assert_eq!(
            run(&["oxo-flow", "--json", "status"]),
            ["oxo-flow", "--json", "status"]
        );

        // Issue #1734: global boolean flags between a parent subcommand and
        // `help` are tolerated (still normalized), and `-v` is a global bool.
        assert_eq!(
            run(&["oxo-flow", "cluster", "--json", "help", "--help"]),
            ["oxo-flow", "cluster", "--json", "help"]
        );
        assert_eq!(
            run(&["oxo-flow", "cluster", "--verbose", "help", "--help"]),
            ["oxo-flow", "cluster", "--verbose", "help"]
        );
        assert_eq!(
            run(&["oxo-flow", "config", "--json", "help", "--help"]),
            ["oxo-flow", "config", "--json", "help"]
        );
        assert_eq!(
            run(&["oxo-flow", "provenance", "--json", "help", "--help"]),
            ["oxo-flow", "provenance", "--json", "help"]
        );
        assert_eq!(
            run(&["oxo-flow", "cluster", "-v", "help", "-h"]),
            ["oxo-flow", "cluster", "-v", "help"]
        );
        // `-q` is NOT a root flag (only `cluster submit --queue`): the walk
        // stops and the argv is unchanged, so clap reports the error.
        assert_eq!(run(&["oxo-flow", "-q", "help"]), ["oxo-flow", "-q", "help"]);
        // A value-taking option stops the walk (`--format json help` is a
        // subcommand path, not help; `cluster submit -q help` is clap's
        // missing-WORKFLOW error).
        assert_eq!(
            run(&[
                "oxo-flow",
                "knowledge",
                "--format",
                "json",
                "help",
                "--help"
            ]),
            [
                "oxo-flow",
                "knowledge",
                "--format",
                "json",
                "help",
                "--help"
            ]
        );
        assert_eq!(
            run(&["oxo-flow", "cluster", "submit", "-q", "help"]),
            ["oxo-flow", "cluster", "submit", "-q", "help"]
        );
        // `--` is a separator: dropped, with what follows kept literally.
        assert_eq!(
            run(&["oxo-flow", "help", "--", "run"]),
            ["oxo-flow", "help", "run"]
        );
        // Unknown flags after `help` are kept so clap rejects them instead
        // of silently printing the top-level banner.
        assert_eq!(
            run(&["oxo-flow", "help", "--weird"]),
            ["oxo-flow", "help", "--weird"]
        );
        assert_eq!(run(&["oxo-flow", "help", "-x"]), ["oxo-flow", "help", "-x"]);
        assert_eq!(
            run(&["oxo-flow", "help", "--", "--weird"]),
            ["oxo-flow", "help", "--weird"]
        );
        // Known trailing help/global flags are still dropped.
        assert_eq!(
            run(&["oxo-flow", "help", "--json", "run"]),
            ["oxo-flow", "help", "run"]
        );
    }
}
