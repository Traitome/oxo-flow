//! CLI override parsing/validation: --arg KEY=VALUE handling, key canonicalization, unknown-key warnings, run-flag registries, retired-key diagnostics (#948 P2-5).

use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// Long-form names of `oxo-flow run` flags (plus clap's global flags and
/// implicit --help), derived from the `Run` subcommand definition itself so
/// the list cannot drift from main.rs — the hand-maintained copy had already
/// missed `--allow-protected-drift` (#935).
///
/// clap's trailing `config_overrides` positional (`allow_hyphen_values`)
/// cannot distinguish `--json` the run flag from `--json` a hyphen-value
/// once positional overrides start, so flags typed after `KEY=VALUE` land
/// in the override list (issue #71). Matching them here turns a confusing
/// "invalid config flag" error — or a silently wrong override — into
/// actionable guidance.
pub(crate) fn run_long_flags() -> &'static BTreeSet<String> {
    &run_command_flags().all_longs
}

/// Short-form run flag names (same contract as [`run_long_flags`]).
pub(crate) fn run_short_flags() -> &'static BTreeSet<String> {
    &run_command_flags().all_shorts
}

/// Stack ceiling for the clap introspection passes below.
///
/// clap's derive-generated command builder for the full subcommand set is
/// stack-heavy in debug builds: once the 40th subcommand landed (issue
/// #1399) it exceeded the 2 MiB default test-thread stack, aborting any
/// in-process test that classified a run flag. Building the tree on a
/// dedicated large-stack thread keeps the production classifiers and the
/// tests independent of the caller's stack size.
const CLI_INTROSPECTION_STACK_BYTES: usize = 16 * 1024 * 1024;

/// Build the full clap command tree on a large-stack thread and hand it to
/// `inspect` (see [`CLI_INTROSPECTION_STACK_BYTES`]).
fn with_built_cli<T: Send + 'static>(
    inspect: impl FnOnce(&mut clap::Command) -> T + Send + 'static,
) -> T {
    std::thread::Builder::new()
        .name("oxo-flow-cli-introspection".to_string())
        .stack_size(CLI_INTROSPECTION_STACK_BYTES)
        .spawn(move || {
            use clap::CommandFactory;
            let mut cmd = <crate::Cli as CommandFactory>::command();
            cmd.build();
            inspect(&mut cmd)
        })
        .expect("CLI introspection thread spawns")
        .join()
        .expect("CLI introspection thread does not panic")
}

/// Flag names clap accepts for one subcommand, split into the command's own
/// flags and the global flags inherited from the root command (issue #1845:
/// a misplaced flag is diagnosed against the flag set of the command that was
/// actually invoked, not against `run`'s).
#[derive(Debug, Default)]
struct CommandFlags {
    /// Options defined by the subcommand itself (clap's implicit `--help`
    /// included).
    own_longs: BTreeSet<String>,
    own_shorts: BTreeSet<String>,
    /// Global options propagated from the root command (`--verbose`/`-v`,
    /// `--quiet`, `--no-color`, `--json`).
    global_longs: BTreeSet<String>,
    global_shorts: BTreeSet<String>,
    /// Own ∪ global — the set [`run_long_flags`] classifies as run flags.
    all_longs: BTreeSet<String>,
    all_shorts: BTreeSet<String>,
    /// Example usage per accepted spelling (`"--workdir"` → `"--workdir
    /// <WORKDIR>"`, `"-d"` → `"-d <WORKDIR>"`), used in misplaced-flag
    /// guidance.
    usage: BTreeMap<String, String>,
    /// Usage spelling of the command's first own long flag (definition
    /// order), used as the ordering example when a *different* command's flag
    /// was swallowed.
    first_own_usage: Option<String>,
}

impl CommandFlags {
    /// Read one built subcommand's options. Subcommands do NOT accept
    /// `--version`/`-V` (clap adds those to the root command only; `oxo-flow
    /// run --version` is rejected by clap), so they are deliberately absent.
    fn from_clap(sub: &clap::Command) -> Self {
        let mut flags = Self::default();
        for arg in sub.get_arguments() {
            if arg.get_long().is_none() && arg.get_short().is_none() {
                continue; // positional
            }
            let is_global = arg.is_global_set();
            for name in arg.get_long_and_visible_aliases().unwrap_or_default() {
                let spelling = format!("--{name}");
                let usage = flag_usage(&spelling, arg);
                if is_global {
                    flags.global_longs.insert(name.to_string());
                } else {
                    flags.own_longs.insert(name.to_string());
                    if flags.first_own_usage.is_none() && name != "help" {
                        flags.first_own_usage = Some(usage.clone());
                    }
                }
                flags.all_longs.insert(name.to_string());
                flags.usage.insert(spelling, usage);
            }
            for name in arg.get_short_and_visible_aliases().unwrap_or_default() {
                let spelling = format!("-{name}");
                let usage = flag_usage(&spelling, arg);
                let name = name.to_string();
                if is_global {
                    flags.global_shorts.insert(name.clone());
                } else {
                    flags.own_shorts.insert(name.clone());
                }
                flags.all_shorts.insert(name);
                flags.usage.insert(spelling, usage);
            }
        }
        flags
    }

    /// Example-usage spelling of a swallowed flag (`--workdir` →
    /// `--workdir <WORKDIR>`), or the flag itself when it has no entry.
    fn example_usage(&self, flag: &str) -> String {
        self.usage
            .get(flag)
            .cloned()
            .unwrap_or_else(|| flag.to_string())
    }
}

/// Example-usage rendering of one flag: `--workdir <WORKDIR>` when the flag
/// takes a value, just the spelling for a boolean.
fn flag_usage(spelling: &str, arg: &clap::Arg) -> String {
    if !arg.get_action().takes_values() {
        return spelling.to_string();
    }
    let value_name = arg
        .get_value_names()
        .and_then(|names| names.first())
        .map(|name| name.to_string())
        .unwrap_or_else(|| "VALUE".to_string());
    format!("{spelling} <{value_name}>")
}

/// Every top-level subcommand's flag sets, from one clap introspection pass
/// (see [`with_built_cli`]).
fn all_subcommand_flags() -> &'static BTreeMap<String, CommandFlags> {
    static FLAGS: std::sync::OnceLock<BTreeMap<String, CommandFlags>> = std::sync::OnceLock::new();
    FLAGS.get_or_init(|| {
        with_built_cli(|cmd| {
            cmd.get_subcommands()
                .map(|sub| (sub.get_name().to_string(), CommandFlags::from_clap(sub)))
                .collect()
        })
    })
}

/// Flag sets for one top-level subcommand, or `None` when no subcommand has
/// that name (the caller then classifies against `run` alone).
fn command_flags(command: &str) -> Option<&'static CommandFlags> {
    all_subcommand_flags().get(command)
}

fn run_command_flags() -> &'static CommandFlags {
    command_flags("run").expect("the Cli enum must keep a `run` subcommand")
}

/// Run long flags that `dry-run` also accepts as real command flags — derived
/// by intersecting the two clap subcommand definitions so the set cannot
/// drift from main.rs (the hand-maintained copy had already fallen behind:
/// it claimed `--profile`/`--samples` were run-only while dry-run accepts
/// both). When the swallowed-flag parser runs under `dry-run`, these names
/// read as a misordered command flag, not "not supported".
pub(crate) fn dry_run_shared_flags() -> &'static BTreeSet<String> {
    static FLAGS: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    FLAGS.get_or_init(|| {
        let dry = command_flags("dry-run").expect("the Cli enum must keep a `dry-run` subcommand");
        run_command_flags()
            .all_longs
            .intersection(&dry.all_longs)
            .cloned()
            .collect()
    })
}

/// How a `-`-prefixed token swallowed by the trailing overrides positional
/// classifies for the invoking command (issue #1845).
enum SwallowedFlag {
    /// A flag of the invoking command itself, typed after the overrides.
    Own,
    /// A global flag (`--verbose`/`-v`, `--quiet`, `--no-color`, `--json`),
    /// typed after the overrides.
    Global,
    /// A `run` flag the invoking command does not accept at all.
    RunOnly,
}

/// Classify `token` when the trailing overrides positional swallowed it:
/// returns the class and the flag spelling (`--name` / `-c`, the `=value`
/// suffix dropped). `None` for ordinary overrides and for `-`-tokens no flag
/// set knows — the `=` form of an undeclared key stays legal.
fn classify_swallowed_flag(token: &str, command: &str) -> Option<(SwallowedFlag, String)> {
    let flags = command_flags(command);
    let (spelling, own, global, run) = if let Some(rest) = token.strip_prefix("--") {
        let name = rest.split('=').next().unwrap_or(rest);
        (
            format!("--{name}"),
            flags.is_some_and(|f| f.own_longs.contains(name)),
            flags.is_some_and(|f| f.global_longs.contains(name)),
            run_long_flags().contains(name),
        )
    } else {
        let rest = token.strip_prefix('-').filter(|r| !r.starts_with('-'))?;
        let name = rest.split('=').next().unwrap_or(rest);
        (
            format!("-{name}"),
            flags.is_some_and(|f| f.own_shorts.contains(name)),
            flags.is_some_and(|f| f.global_shorts.contains(name)),
            run_short_flags().contains(name),
        )
    };
    if own {
        Some((SwallowedFlag::Own, spelling))
    } else if global {
        Some((SwallowedFlag::Global, spelling))
    } else if run {
        Some((SwallowedFlag::RunOnly, spelling))
    } else {
        None
    }
}

/// Guidance for a command flag swallowed by the trailing overrides positional
/// (issues #71, #430, #1845). `run` and `dry-run`'s shared flags keep their
/// documented wording byte-for-byte (run.md, dry-run.md); every other command
/// names itself and its own flags.
fn swallowed_flag_hint(flag: &str, class: SwallowedFlag, command: &str) -> String {
    // `run` keeps the original issue #71 guidance (docs/guide/src/commands/run.md).
    if command == "run" {
        return format!(
            "'{flag}' is a command flag, not a config override.\n  \
             Command flags must come before KEY=VALUE overrides, e.g.:\n  \
             oxo-flow run <workflow.oxoflow> --json min_quality=30\n  \
             For a config key that itself starts with dashes, use --arg KEY=VALUE\n  \
             (also placed before positional overrides)."
        );
    }
    // Issue #441: dry-run accepts run's shared flags (and the globals) for
    // real — a swallowed one is a misordered command flag, not an unsupported
    // one (docs/guide/src/commands/dry-run.md).
    let shared_dry_run_flag =
        command == "dry-run" && dry_run_shared_flags().contains(flag.trim_start_matches('-'));
    if shared_dry_run_flag {
        return format!(
            "'{flag}' is a command flag, not a config override.\n  \
             Command flags must come before KEY=VALUE overrides, e.g.:\n  \
             oxo-flow {command} <workflow.oxoflow> --cache-dir .env-cache min_quality=30"
        );
    }
    let flags = command_flags(command).unwrap_or_else(run_command_flags);
    // The example spells the swallowed flag the way the user typed it, with
    // its value placeholder (`--workdir <WORKDIR>`); for a run-only flag
    // swallowed under another command it shows that command's own first flag
    // so the example is runnable as written.
    let example = match class {
        SwallowedFlag::Own | SwallowedFlag::Global => flags.example_usage(flag).to_string(),
        SwallowedFlag::RunOnly => flags
            .first_own_usage
            .clone()
            .unwrap_or_else(|| "min_quality=30".to_string()),
    };
    match class {
        SwallowedFlag::Own => format!(
            "'{flag}' is a {command} flag, not a config override.\n  \
             Command flags must come before KEY=VALUE overrides, e.g.:\n  \
             oxo-flow {command} <workflow.oxoflow> {example} min_quality=30"
        ),
        SwallowedFlag::Global => format!(
            "'{flag}' is a global flag, not a config override.\n  \
             Command flags must come before KEY=VALUE overrides, e.g.:\n  \
             oxo-flow {command} <workflow.oxoflow> {example} min_quality=30"
        ),
        SwallowedFlag::RunOnly => format!(
            "'{flag}' is a run flag and is not supported by {command}.\n  \
             Run flags only work on `oxo-flow run`; {command} accepts its own \
             flags before KEY=VALUE overrides, e.g.:\n  \
             oxo-flow {command} <workflow.oxoflow> {example} min_quality=30"
        ),
    }
}

/// Flags removed from `run`, mapped to their replacement.
///
/// They must NOT live in [`run_long_flags`]: that list names real command
/// flags, and a workflow declaring a config key with one of these names
/// (`sample = {...}`) would have its `--sample VALUE` override rejected as a
/// command flag (audit finding). Reaching the unknown-argument path instead
/// still gets a migration hint.
pub(crate) const REMOVED_RUN_FLAGS: &[(&str, &str)] = &[("sample", "--samples")];

/// Attempt count for a single-shot AI operation in `run`/`dry-run`.
///
/// `--ai-max-retries N` bounds how many times a FAILED AI call is attempted
/// (1 when the flag is absent — the pre-flag behavior); a successful call is
/// never repeated. The workflow's `[ai] max_retries` is not consulted here:
/// that budget drives the agentic orchestrator used by `template`, which
/// neither the recovery diagnosis nor the dry-run analysis goes through
/// (audit finding: the flag was accepted and discarded).
pub(crate) fn ai_attempts(cli_max_retries: Option<u32>) -> u32 {
    cli_max_retries.unwrap_or(1).max(1)
}

/// Pull the real exit code out of a failure reason ("exit code 137 — OOM …").
/// Panics and aborts have no code in the reason and keep -1.
pub(crate) fn failure_exit_code(failure_reason: &str) -> i32 {
    failure_reason
        .lines()
        .next()
        .and_then(|line| line.split("exit code ").nth(1))
        .and_then(|rest| {
            rest.split_whitespace()
                .next()
                .and_then(|tok| tok.parse().ok())
        })
        .unwrap_or(-1)
}

#[allow(clippy::too_many_arguments)]
/// Parse CLI config overrides — the SAME accepted forms for `run` and
/// `dry-run` (issue #77 parity):
///   KEY=VALUE            direct positional form
///   --KEY=VALUE          long-flag form
///   --KEY VALUE          long-flag form with separate value (only for
///                        config keys the workflow DECLARES — an unknown
///                        `--token` is a typo'd command flag and must not
///                        be silently swallowed as an override, issue #71)
///   --arg KEY=VALUE      legacy `--arg` form (backward compatible)
///
/// Override keys are canonicalized onto their declared `[config]` spelling:
/// `--api-token=x` names the declared key `api_token` (hyphen/underscore
/// variants resolve when the normalization is unambiguous, issue #794).
/// This matters most for `sensitive` keys — validation, masking, and the
/// checkpoint snapshot are keyed on the declared spelling — but it applies
/// to every declared key. Keys that match nothing declared are untouched:
/// `KEY=VALUE` keeps its issue #62 injection semantics, and an unknown
/// `--` token is rejected (issue #71).
///
/// `command` names the invoking subcommand ("run", "dry-run", "touch", …) so
/// a swallowed flag is diagnosed against the flag set of the command that
/// was actually invoked (issue #1845): a flag of `touch` itself placed after
/// its overrides reads "must come before KEY=VALUE overrides", a global flag
/// says it is global, and only a true run-only flag reads "not supported by
/// {command}" (issue #430).
pub(crate) fn parse_cli_overrides(
    cli_args: Vec<String>,
    declared_config_keys: &std::collections::HashSet<String>,
    command: &str,
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    let mut cli_arg_values: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut cli_args_iter = cli_args.into_iter().peekable();
    while let Some(arg_str) = cli_args_iter.next() {
        // issue #71: command flags swallowed by the trailing overrides
        // positional get a targeted error instead of a confusing parse
        // failure; issue #1845: classified against the invoking command's own
        // and global flag sets.
        if let Some((class, flag)) = classify_swallowed_flag(&arg_str, command) {
            let hint = swallowed_flag_hint(&flag, class, command);
            anyhow::bail!("{hint}");
        }
        let (mut k, v) = if let Some(eq) = arg_str.find('=') {
            let k = arg_str[..eq].trim_start_matches('-').to_string();
            (k, arg_str[eq + 1..].to_string())
        } else if let Some(k) = arg_str.strip_prefix("--") {
            // Space form: the declared check accepts hyphen-spelled keys that
            // canonicalize onto a declared key (`--api-token VALUE` names
            // `api_token`, issue #794). Unknown tokens still get the issue
            // #71 rejection — canonicalization never widens that gate.
            let space_form_key = if declared_config_keys.contains(k) {
                Some(k.to_string())
            } else {
                canonicalize_override_key(k, declared_config_keys)
            };
            if let Some(k) = space_form_key {
                // `--KEY VALUE` — consume the next argument as the value.
                // A following token that starts with `--` is a command flag
                // the user meant to pass, never a config value: swallowing
                // it silently disabled the flag (`dry-run wf --mode --json`
                // ran without JSON output, audit finding). The `=` form
                // already errors on the unknown token, so point there.
                if let Some(next) = cli_args_iter.peek()
                    && next.starts_with("--")
                {
                    anyhow::bail!(
                        "config flag '--{k}' expects a value, but the next argument '{next}' \
                         is a command flag.\n  Use the '=' form (--{k}=<value>) or place the \
                         override after the command flags as {k}=<value>."
                    );
                }
                let v = cli_args_iter.next().with_context(|| {
                    format!(
                        "invalid config flag: '{arg_str}' — expected --KEY=VALUE or --KEY VALUE"
                    )
                })?;
                (k.to_string(), v)
            } else {
                // issue #71 follow-up: a `--` token that is neither a
                // registered flag (caught above) nor a declared config key
                // is almost certainly a typo'd command flag (e.g.
                // `--config x`). Never silently swallow it as an override.
                let rename = REMOVED_RUN_FLAGS
                    .iter()
                    .find(|(removed, _)| *removed == k)
                    .map(|(removed, replacement)| {
                        format!("\n  '--{removed}' was renamed to {replacement}.")
                    })
                    .unwrap_or_default();
                anyhow::bail!(
                    "unknown argument '{arg_str}' — did you mean KEY=VALUE overrides?{rename}\n  \
                     Config overrides take KEY=VALUE (e.g. threads=8) or --KEY=VALUE, e.g.:\n  \
                     oxo-flow {command} <workflow.oxoflow> threads=8; \
                     for a config key that itself starts with dashes, use --arg KEY=VALUE"
                );
            }
        } else {
            anyhow::bail!(
                "invalid config value format: '{arg_str}' — expected KEY=VALUE, --KEY=VALUE, or --KEY VALUE"
            );
        };
        if k.is_empty() {
            anyhow::bail!("invalid config value format: '{arg_str}' — KEY must be non-empty");
        }
        // issue #794: canonicalize onto the declared spelling so a hyphen-
        // spelled override (`--api-token=x` for declared `api_token`) lands
        // on the key the workflow declared — inheriting its validation,
        // sensitive masking, and space-form eligibility. Without this the
        // override is stored under the dashed alias, the declared key keeps
        // its default, and the value leaks into the checkpoint unmasked.
        if !declared_config_keys.contains(&k)
            && let Some(canonical) = canonicalize_override_key(&k, declared_config_keys)
        {
            k = canonical;
        }
        // issue #430: an EMPTY VALUE is a legitimate override — pipelines
        // branch on `[ -n "{config.x}" ]` for derive-if-empty behavior
        // (rnaseq gene_bed/chrom_sizes/transcript_fasta), and the CLI must
        // be able to select that branch (`gene_bed=`, `--gene_bed ""`).
        // Only an empty KEY is a syntax error.
        cli_arg_values.insert(k, v);
    }
    Ok(cli_arg_values)
}

/// Resolve an override key that does not exactly match a declared `[config]`
/// key by normalizing hyphens to underscores (issue #794). Returns the
/// declared key only when the normalization is unambiguous — a normalized
/// form that would map to two declared keys is left alone (the caller then
/// applies issue #62/#71 semantics to the literal spelling). Callers invoke
/// this only after an exact-match check, and a key reaching here always
/// contains a hyphen, so the result never equals the input.
pub(crate) fn canonicalize_override_key(
    key: &str,
    declared_config_keys: &std::collections::HashSet<String>,
) -> Option<String> {
    // One definition, in core: the web run-admission E005 gate (issue #1289)
    // canonicalizes overrides with the exact same rule (reuse, never retype).
    oxo_flow_core::config::canonicalize_override_key(key, declared_config_keys)
}

/// Apply parsed overrides and the defaults of declarative config entries
/// (`key = { default, required, … }` in `[config]`). Shared by `run` and
/// `dry-run` so preview and execution validate identically.
pub(crate) fn apply_cli_overrides(
    config: &mut WorkflowConfig,
    cli_arg_values: &std::collections::HashMap<String, String>,
) -> anyhow::Result<()> {
    // Delegates to the shared core implementation (issue #1277, RB-04) so the
    // CLI and the web admission path resolve overrides through the SAME code
    // and build an identical resolved DAG; the retired-key warning stays a
    // CLI-only, non-fatal diagnostic.
    oxo_flow_core::config::apply_config_overrides(config, cli_arg_values)
        .map_err(anyhow::Error::msg)?;
    warn_retired_cache_aging_key(config);
    Ok(())
}

/// The post-run `cache_max_age_days` environment-cache aging sweep was
/// retired in favor of `oxo-flow env gc` (issue #974) — the shared env
/// store (#904) owns environment lifecycle now. The key still PARSES (it is
/// a plain `cache_max_age_days` \[config\] entry), but it has no effect; warn once per invocation
/// so a stale workflow doesn't silently expect pruning (diagnostic ships
/// with docs: run.md "Cache environment setup").
fn warn_retired_cache_aging_key(config: &WorkflowConfig) {
    if config.config.contains_key("cache_max_age_days") {
        eprintln!(
            "{} config key 'cache_max_age_days' no longer does anything — post-run \
             environment-cache aging was retired (issue #974). Reclaim stale entries with \
             `oxo-flow env gc` (its --min-age-days gate defaults to 90).",
            "Warning:".bold().yellow(),
        );
    }
}

/// Warn about `KEY=VALUE` overrides the workflow never uses.
///
/// Undeclared override keys are a documented escape hatch (issue #62), so
/// this warns rather than fails — but a TYPO (`samplename` for
/// `sample_name`) used to pass in total silence and exit 0 (audit finding).
/// A key counts as used when `[config]` declares it or the workflow
/// references `{config.KEY}` anywhere; the closest declared key is named
/// when it is within a two-edit typo.
///
/// The warning must not claim the override "changes nothing": the value is
/// inserted into the effective config, so it IS recorded in the checkpoint
/// `config_snapshot` and in a lockfile's config snapshot (and participates
/// in drift / `--locked` verification), even though no rule references it
/// (issue #1835).
pub(crate) fn warn_unknown_override_keys(
    overrides: &HashMap<String, String>,
    declared: &HashSet<String>,
    workflow: &Path,
) {
    let unknown: Vec<&String> = overrides
        .keys()
        .filter(|key| !declared.contains(*key))
        .collect();
    if unknown.is_empty() {
        return;
    }
    // The workflow parsed a moment ago; if it cannot be re-read the
    // reference scan is skipped and every undeclared key warns.
    let text = std::fs::read_to_string(workflow).unwrap_or_default();
    for key in unknown {
        if text.contains(&format!("config.{key}")) {
            continue;
        }
        let hint = closest_declared_key(key, declared)
            .map(|candidate| format!(" — did you mean '{candidate}'?"))
            .unwrap_or_default();
        eprintln!(
            "{} override '{key}' is not a declared [config] key and the workflow never \
             references {{config.{key}}}{hint} No rule expands it, but the value is still \
             recorded in the run's config snapshot (and any lockfile), so changing or \
             dropping it later shows as config drift.",
            "Warning:".bold().yellow(),
        );
    }
}

/// The CLI-override phase both `run` and `dry-run` apply in the same
/// order (issue #77): parse `--KEY VALUE` tokens against the workflow's
/// own `[config]` keys — unknown `--` tokens are rejected as typos
/// instead of silently swallowed (issue #71) — merge them into the
/// config, then warn when a key is neither declared nor referenced
/// anywhere in the workflow. `config.config` covers both plain values
/// (`key = "v"`) and declarative entries (`key = { default = ... }`);
/// `config_meta` alone only sees the latter. `command` labels the parse
/// errors ("run" / "dry-run").
pub(crate) fn apply_cli_override_phase(
    config: &mut WorkflowConfig,
    workflow: &Path,
    cli_args: Vec<String>,
    command: &str,
) -> anyhow::Result<()> {
    let declared_config_keys: HashSet<String> = config.config.keys().cloned().collect();
    let cli_arg_values = parse_cli_overrides(cli_args, &declared_config_keys, command)?;
    apply_cli_overrides(config, &cli_arg_values)?;
    warn_unknown_override_keys(&cli_arg_values, &declared_config_keys, workflow);
    Ok(())
}

/// Nearest declared config key within a two-edit typo of `key` — the same
/// heuristic `oxo-flow-core`'s unknown-key check applies, via the core's
/// exported `edit_distance` (shared, never retyped).
pub(crate) fn closest_declared_key<'a>(
    key: &str,
    declared: &'a HashSet<String>,
) -> Option<&'a str> {
    let lowered = key.to_ascii_lowercase();
    declared
        .iter()
        .map(|candidate| {
            (
                oxo_flow_core::config::edit_distance(&lowered, &candidate.to_ascii_lowercase(), 2),
                candidate,
            )
        })
        .filter(|(distance, _)| *distance <= 2)
        .min_by_key(|(distance, candidate)| (*distance, candidate.as_str()))
        .map(|(_, candidate)| candidate.as_str())
}

/// Nearest rule names to a typo'd `--rule` value (issue #862): a typo of an
/// existing rule/template name, or a name one of them extends (`mutect2`
/// for `mutect2_paired`), within the top `limit` picks. Both names the user
/// can legitimately pass — instance and template — live in `candidates`.
pub(crate) fn nearest_rule_names(name: &str, candidates: &[&str], limit: usize) -> Vec<String> {
    let lowered = name.to_ascii_lowercase();
    let mut scored: Vec<(usize, &str)> = candidates
        .iter()
        .filter(|candidate| **candidate != name)
        .filter_map(|candidate| {
            let cand = candidate.to_ascii_lowercase();
            if cand.starts_with(&lowered) || lowered.starts_with(&cand) {
                Some((0, *candidate))
            } else {
                let d = oxo_flow_core::config::edit_distance(&lowered, &cand, 3);
                (d <= 3).then_some((d, *candidate))
            }
        })
        .collect();
    scored.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)));
    scored.truncate(limit);
    scored
        .into_iter()
        .map(|(_, name)| name.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxo_flow_core::config::WorkflowConfig;
    use std::collections::HashSet;

    fn config_with_rules(rules_toml: &str) -> WorkflowConfig {
        WorkflowConfig::parse(rules_toml).unwrap()
    }

    fn declared(keys: &[&str]) -> HashSet<String> {
        keys.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn derived_run_flags_track_the_clap_definition() {
        // The hand-maintained copy of this list drifted: `run` gained
        // --allow-protected-drift (#935) but the list was never updated,
        // so the swallowed-flag guidance rejected it as an unknown
        // argument. Derivation closes that sync point permanently.
        let flags = run_long_flags();
        for name in ["jobs", "arg", "samples", "allow-protected-drift", "help"] {
            assert!(flags.contains(name), "run flags must contain --{name}");
        }
        let shorts = run_short_flags();
        for name in ["j", "k", "d", "t", "r", "h"] {
            assert!(shorts.contains(name), "run shorts must contain -{name}");
        }
        // clap adds --version/-V to the root command only: `oxo-flow run
        // --version` is rejected by clap ("unexpected argument"), so
        // `version`/`V` are NOT run flags (issue #1845).
        assert!(!flags.contains("version"));
        assert!(!shorts.contains("V"));
    }

    #[test]
    fn subcommand_flag_sets_split_own_from_global() {
        // Issue #1845: the swallowed-flag diagnostics read each subcommand's
        // own flags and the global flags separately, straight from the clap
        // tree.
        let touch = command_flags("touch").expect("touch subcommand");
        for name in ["workdir", "rule", "arg", "help"] {
            assert!(touch.own_longs.contains(name), "touch owns --{name}");
            assert!(!touch.global_longs.contains(name));
        }
        assert!(touch.own_shorts.contains("d") && touch.own_shorts.contains("r"));
        for name in ["quiet", "verbose", "no-color", "json"] {
            assert!(touch.global_longs.contains(name), "global --{name}");
            assert!(!touch.own_longs.contains(name));
        }
        assert!(touch.global_shorts.contains("v"));
        assert_eq!(
            command_flags("touch").unwrap().first_own_usage.as_deref(),
            Some("--rule <RULES>")
        );

        let dry = command_flags("dry-run").expect("dry-run subcommand");
        for name in ["ai", "resolve-placement", "cache-dir", "target"] {
            assert!(dry.own_longs.contains(name), "dry-run owns --{name}");
        }
        assert!(dry.own_longs.contains("help"));
        // run-only flags are not dry-run's own.
        assert!(!dry.own_longs.contains("provenance"));
        assert!(!dry.own_longs.contains("jobs"));
    }

    #[test]
    fn touch_own_flag_after_overrides_is_a_touch_flags_error() {
        // Issue #1845: `--workdir` is touch's own flag, not a run flag.
        let err = parse_cli_overrides(
            vec![
                "plain=x".to_string(),
                "--workdir".to_string(),
                "/tmp".to_string(),
            ],
            &declared(&["plain"]),
            "touch",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("'--workdir' is a touch flag, not a config override"),
            "{msg}"
        );
        assert!(
            msg.contains("must come before KEY=VALUE overrides"),
            "{msg}"
        );
        assert!(
            msg.contains("oxo-flow touch <workflow.oxoflow> --workdir <WORKDIR> min_quality=30"),
            "the example must spell a real touch flag: {msg}"
        );
        assert!(!msg.contains("run flag"), "{msg}");
    }

    #[test]
    fn touch_own_short_and_arg_flags_after_overrides_are_touch_flags() {
        let err = parse_cli_overrides(
            vec!["plain=x".to_string(), "-r".to_string(), "step".to_string()],
            &declared(&["plain"]),
            "touch",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("'-r' is a touch flag, not a config override"),
            "{msg}"
        );
        assert!(msg.contains("-r <RULES>"), "{msg}");

        let err = parse_cli_overrides(
            vec![
                "plain=x".to_string(),
                "--arg".to_string(),
                "plain=y".to_string(),
            ],
            &declared(&["plain"]),
            "touch",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("'--arg' is a touch flag, not a config override"),
            "{msg}"
        );
        assert!(msg.contains("--arg <KEY=VALUE>"), "{msg}");
    }

    #[test]
    fn touch_global_flag_after_overrides_says_global() {
        let err = parse_cli_overrides(
            vec!["plain=x".to_string(), "--quiet".to_string()],
            &declared(&["plain"]),
            "touch",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("'--quiet' is a global flag, not a config override"),
            "{msg}"
        );
        assert!(!msg.contains("run flag"), "{msg}");
        let err = parse_cli_overrides(
            vec!["plain=x".to_string(), "--json".to_string()],
            &declared(&["plain"]),
            "touch",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("'--json' is a global flag, not a config override"),
            "{msg}"
        );
    }

    #[test]
    fn touch_run_only_flag_names_run_as_owner_with_a_runnable_example() {
        // Only a genuinely run-only flag gets the "run flag" message, and the
        // example uses a touch flag (`--target` does not exist on touch).
        for flag in ["--provenance", "-j"] {
            let err = parse_cli_overrides(
                vec!["plain=x".to_string(), flag.to_string()],
                &declared(&["plain"]),
                "touch",
            )
            .unwrap_err();
            let msg = format!("{err}");
            assert!(
                msg.contains(&format!(
                    "'{flag}' is a run flag and is not supported by touch"
                )),
                "{msg}"
            );
            assert!(
                msg.contains("oxo-flow touch <workflow.oxoflow> --rule <RULES>"),
                "{msg}"
            );
            assert!(!msg.contains("--target"), "touch has no --target: {msg}");
        }
    }

    #[test]
    fn dry_run_own_flag_after_overrides_is_a_dry_run_flag() {
        // `--ai` and `--resolve-placement` exist only on dry-run — not run
        // flags, and not "unknown arguments" either.
        for flag in ["--ai", "--resolve-placement"] {
            let err = parse_cli_overrides(
                vec!["plain=x".to_string(), flag.to_string()],
                &declared(&["plain"]),
                "dry-run",
            )
            .unwrap_err();
            let msg = format!("{err}");
            assert!(
                msg.contains(&format!(
                    "'{flag}' is a dry-run flag, not a config override"
                )),
                "{msg}"
            );
            assert!(
                msg.contains("must come before KEY=VALUE overrides"),
                "{msg}"
            );
            assert!(
                msg.contains(&format!(
                    "oxo-flow dry-run <workflow.oxoflow> {flag} min_quality=30"
                )),
                "{msg}"
            );
        }
        let err = parse_cli_overrides(
            vec!["plain=x".to_string(), "-t".to_string(), "step".to_string()],
            &declared(&["plain"]),
            "dry-run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(
            msg.contains("'-t' is a dry-run flag, not a config override"),
            "{msg}"
        );
        assert!(msg.contains("-t <TARGET>"), "{msg}");
    }

    #[test]
    fn run_flag_error_wording_is_unchanged_for_run_and_shared_dry_run_flags() {
        // `run` keeps the documented issue #71 wording verbatim (run.md);
        // dry-run's shared flags keep the #441 wording.
        let err = parse_cli_overrides(
            vec!["threads=8".to_string(), "--json".to_string()],
            &declared(&["threads"]),
            "run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert_eq!(
            msg,
            "'--json' is a command flag, not a config override.\n  \
             Command flags must come before KEY=VALUE overrides, e.g.:\n  \
             oxo-flow run <workflow.oxoflow> --json min_quality=30\n  \
             For a config key that itself starts with dashes, use --arg KEY=VALUE\n  \
             (also placed before positional overrides)."
        );
        let err = parse_cli_overrides(
            vec!["threads=8".to_string(), "--cache-dir=x".to_string()],
            &declared(&["threads"]),
            "dry-run",
        )
        .unwrap_err();
        assert_eq!(
            format!("{err}"),
            "'--cache-dir' is a command flag, not a config override.\n  \
             Command flags must come before KEY=VALUE overrides, e.g.:\n  \
             oxo-flow dry-run <workflow.oxoflow> --cache-dir .env-cache min_quality=30"
        );
    }

    #[test]
    fn version_token_after_overrides_is_an_unknown_argument_not_a_command_flag() {
        // Subcommands do not accept --version (clap adds it to the root
        // command only), so it is not listed as a command flag (issue #1845).
        let err = parse_cli_overrides(
            vec!["threads=8".to_string(), "--version".to_string()],
            &declared(&["threads"]),
            "run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("unknown argument '--version'"), "{msg}");
        assert!(!msg.contains("command flag"), "{msg}");
    }

    #[test]
    fn removed_flags_stay_out_of_the_derived_run_flags() {
        // `--sample` is retired (replacement --samples): it must not be
        // classified as a live command flag, or a config key named
        // `sample` would have its override rejected as a command flag.
        assert!(!run_long_flags().contains("sample"));
    }

    #[test]
    fn accepts_equals_forms_for_any_key() {
        let map = parse_cli_overrides(
            vec![
                "threads=8".to_string(),
                "--mode=protein".to_string(),
                "--new_key=1".to_string(), // undeclared injection via '=' stays legal
            ],
            &declared(&["threads", "mode"]),
            "run",
        )
        .unwrap();
        assert_eq!(map["threads"], "8");
        assert_eq!(map["mode"], "protein");
        assert_eq!(map["new_key"], "1");
    }

    #[test]
    fn accepts_space_form_for_declared_keys() {
        let map = parse_cli_overrides(
            vec!["--min_quality".to_string(), "45".to_string()],
            &declared(&["min_quality"]),
            "run",
        )
        .unwrap();
        assert_eq!(map["min_quality"], "45");
    }

    #[test]
    fn canonicalizes_hyphen_spelled_override_to_declared_key() {
        // issue #794: `--api-token=x` names the declared key `api_token`.
        // Without canonicalization the override is stored under the dashed
        // alias: the declared key keeps its default and the value bypasses
        // sensitive masking in the checkpoint snapshot.
        let map = parse_cli_overrides(
            vec![
                "--api-token=sk-OVERRIDE-123".to_string(),
                "min-quality=45".to_string(),
            ],
            &declared(&["api_token", "min_quality"]),
            "run",
        )
        .unwrap();
        assert_eq!(map["api_token"], "sk-OVERRIDE-123");
        assert_eq!(map["min_quality"], "45");
        assert!(!map.contains_key("api-token"), "{map:?}");
        assert!(!map.contains_key("min-quality"), "{map:?}");
    }

    #[test]
    fn canonicalizes_space_form_for_hyphen_spelled_declared_key() {
        // issue #794: `--api-token VALUE` must be accepted when only the
        // underscore-spelled `api_token` is declared.
        let map = parse_cli_overrides(
            vec!["--api-token".to_string(), "sk-OVERRIDE-123".to_string()],
            &declared(&["api_token"]),
            "run",
        )
        .unwrap();
        assert_eq!(map["api_token"], "sk-OVERRIDE-123");
    }

    #[test]
    fn canonicalization_wins_on_exact_match_and_stays_silent_on_ambiguity() {
        // Exact declared match beats normalization: `mode` declared plus
        // `sub-mode` hyphen-spelled keeps its literal key.
        let map = parse_cli_overrides(
            vec!["--sub-mode=2".to_string()],
            &declared(&["sub_mode"]),
            "run",
        )
        .unwrap();
        assert_eq!(map["sub_mode"], "2");

        // Two declared keys normalizing to the same form is pathological but
        // must not crash or silently pick one: the literal spelling is kept
        // and the usual undeclared-injection / unknown-token rules apply.
        let map = parse_cli_overrides(
            vec!["--a-b=1".to_string()],
            &declared(&["a_b", "a-b"]),
            "run",
        )
        .unwrap();
        assert_eq!(map["a-b"], "1");

        // Nothing declared matches → literal key, issue #62 injection.
        let map = parse_cli_overrides(
            vec!["--totally-unknown=7".to_string()],
            &declared(&["min_quality"]),
            "run",
        )
        .unwrap();
        assert_eq!(map["totally-unknown"], "7");

        // Space form for an unresolvable dashed token stays rejected (#71).
        let err = parse_cli_overrides(
            vec!["--totally-unknown".to_string(), "7".to_string()],
            &declared(&["min_quality"]),
            "run",
        )
        .unwrap_err();
        assert!(format!("{err}").contains("unknown argument"), "{err:?}");
    }

    #[test]
    fn apply_cli_overrides_puts_override_on_declared_sensitive_key() {
        // issue #794 end-to-end at the apply layer: the canonicalized
        // override must win over the declarative default (precedence
        // CLI > default) instead of leaving the default in place.
        let mut config = config_with_rules(
            r#"
[workflow]
name = "t"
version = "1.0"

[config]
api_token = { default = "sk-DEFAULT-abc", sensitive = true, help = "API token" }

[[rules]]
name = "r"
shell = "true"
"#,
        );
        let overrides = parse_cli_overrides(
            vec!["--api-token=sk-OVERRIDE-123".to_string()],
            &declared(&["api_token"]),
            "run",
        )
        .unwrap();
        apply_cli_overrides(&mut config, &overrides).unwrap();
        assert_eq!(config.config["api_token"].as_str(), Some("sk-OVERRIDE-123"));
    }

    #[test]
    fn override_phase_wires_parse_apply_and_command_label() {
        // Composition pin for apply_cli_override_phase: one call performs
        // the parse → apply → warn sequence both run and dry-run rely on,
        // and the command label reaches the parse errors (issue #77
        // parity — the preview must reject what execution rejects).
        let mut config = config_with_rules(
            r#"
[workflow]
name = "t"
version = "1.0"

[config]
threads = { default = "4", help = "thread count" }

[[rules]]
name = "r"
shell = "true"
"#,
        );
        apply_cli_override_phase(
            &mut config,
            std::path::Path::new("t.oxoflow"),
            vec!["--threads=8".to_string()],
            "run",
        )
        .unwrap();
        assert_eq!(config.config["threads"].as_str(), Some("8"));

        let err = apply_cli_override_phase(
            &mut config,
            std::path::Path::new("t.oxoflow"),
            vec!["--config".to_string(), "config/x.toml".to_string()],
            "dry-run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("dry-run"), "{msg}");
    }

    #[test]
    fn rejects_unknown_dash_token() {
        let err = parse_cli_overrides(
            vec!["--config".to_string(), "config/x.toml".to_string()],
            &declared(&["min_quality"]),
            "run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("unknown argument"), "{msg}");
        assert!(msg.contains("--config"), "{msg}");
        assert!(msg.contains("KEY=VALUE"), "{msg}");
    }

    #[test]
    fn rejects_known_flag_after_positional_with_flag_error() {
        // issue #71 contract: real flags swallowed by the trailing
        // positional get the "command flag, not a config override" error.
        let err = parse_cli_overrides(
            vec!["threads=8".to_string(), "--json".to_string()],
            &declared(&["threads"]),
            "run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("command flag"), "{msg}");
        assert!(msg.contains("--json"), "{msg}");
    }

    #[test]
    fn dry_run_treats_shared_run_flags_as_misordered_not_unsupported() {
        // issue #441: dry-run accepts `--cache-dir` as a real flag now, so a
        // swallowed one must read as misordered, not "not supported by
        // dry-run".
        let err = parse_cli_overrides(
            vec!["threads=8".to_string(), "--cache-dir=x".to_string()],
            &declared(&["threads"]),
            "dry-run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("command flag"), "{msg}");
        assert!(msg.contains("must come before"), "{msg}");

        // Other run flags stay "not supported" under dry-run.
        let err = parse_cli_overrides(
            vec!["threads=8".to_string(), "--provenance".to_string()],
            &declared(&["threads"]),
            "dry-run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("not supported by dry-run"), "{msg}");
    }

    #[test]
    fn rejects_space_form_for_undeclared_key_even_via_arg() {
        // `--arg --config x` lands in the same override list.
        let err = parse_cli_overrides(
            vec!["--config".to_string(), "x".to_string()],
            &declared(&[]),
            "run",
        )
        .unwrap_err();
        assert!(format!("{err}").contains("unknown argument"));
    }

    #[test]
    fn rejects_declared_key_without_value() {
        let err = parse_cli_overrides(
            vec!["--min_quality".to_string()],
            &declared(&["min_quality"]),
            "run",
        )
        .unwrap_err();
        assert!(format!("{err}").contains("invalid config flag"), "{err:?}");
    }

    #[test]
    fn rejects_space_form_that_would_swallow_a_command_flag() {
        // Audit finding: `dry-run wf --mode --json` consumed `--json` as the
        // value of the declared key `mode`, so the run silently dropped its
        // JSON output. The `=` form already errors; the space form must too.
        let err = parse_cli_overrides(
            vec!["--mode".to_string(), "--json".to_string()],
            &declared(&["mode"]),
            "run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("--mode"), "{msg}");
        assert!(msg.contains("--json"), "{msg}");
        assert!(msg.contains("--mode=<value>"), "{msg}");
    }

    #[test]
    fn ai_attempts_defaults_to_one_and_never_zero() {
        // Audit finding: the flag was accepted and discarded. It now bounds
        // the recovery/analysis attempts; absent → the pre-flag single try,
        // and an explicit 0 still means one attempt (never none).
        assert_eq!(ai_attempts(None), 1);
        assert_eq!(ai_attempts(Some(0)), 1);
        assert_eq!(ai_attempts(Some(3)), 3);
    }

    #[test]
    fn failure_exit_code_parses_recorded_reasons() {
        // The failure summary format from the executor path.
        assert_eq!(
            failure_exit_code("exit code 3 — ERROR: unknown reference genome hg999"),
            3
        );
        assert_eq!(failure_exit_code("exit code 137"), 137);
        assert_eq!(failure_exit_code("exit code 137\nstderr: ..."), 137);
        // Panics/aborts carry no code in the reason → keep -1.
        assert_eq!(failure_exit_code("task panicked: boom"), -1);
        assert_eq!(failure_exit_code(""), -1);
        assert_eq!(failure_exit_code("exit code notanumber"), -1);
    }

    #[test]
    fn closest_declared_key_names_a_typo_but_not_an_unrelated_key() {
        // Audit finding: `samplename=world` was silently accepted.
        let keys = declared(&["sample_name", "threads", "min_quality"]);
        assert_eq!(
            closest_declared_key("samplename", &keys),
            Some("sample_name")
        );
        assert_eq!(closest_declared_key("threds", &keys), Some("threads"));
        assert_eq!(closest_declared_key("completely_different", &keys), None);
    }

    #[test]
    fn rejects_bare_non_key_value_positional() {
        let err =
            parse_cli_overrides(vec!["naked".to_string()], &declared(&[]), "run").unwrap_err();
        assert!(format!("{err}").contains("KEY=VALUE"), "{err:?}");
    }

    #[test]
    fn accepts_empty_value_overrides() {
        // issue #430: `KEY=` and `--KEY ""` are legitimate derive-if-empty
        // overrides (rnaseq gene_bed/chrom_sizes/transcript_fasta branch on
        // `[ -n "{config.x}" ]`).
        let map = parse_cli_overrides(
            vec![
                "gene_bed=".to_string(),
                "--chrom_sizes".to_string(),
                String::new(),
                "--transcript_fasta=".to_string(),
            ],
            &declared(&["gene_bed", "chrom_sizes", "transcript_fasta"]),
            "run",
        )
        .unwrap();
        assert_eq!(map["gene_bed"], "");
        assert_eq!(map["chrom_sizes"], "");
        assert_eq!(map["transcript_fasta"], "");
    }

    #[test]
    fn rejects_empty_key_but_accepts_empty_value() {
        // "=value" trims to an empty KEY — still a syntax error.
        let err = parse_cli_overrides(vec!["=v".to_string()], &declared(&[]), "run").unwrap_err();
        assert!(
            format!("{err}").contains("KEY must be non-empty"),
            "{err:?}"
        );
    }

    #[test]
    fn dry_run_flag_error_is_command_aware() {
        // issue #430: `-j` under dry-run is not a misordered run flag — the
        // command does not support it at all. The message must say so
        // instead of implying a flag-ordering problem.
        let err = parse_cli_overrides(
            vec!["-j".to_string(), "12".to_string()],
            &declared(&[]),
            "dry-run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("not supported by dry-run"), "{msg}");
        assert!(
            !msg.contains("command flag, not a config override"),
            "{msg}"
        );
    }

    #[test]
    fn run_flag_error_under_run_keeps_ordering_hint() {
        // `run` itself keeps the original ordering guidance (issue #71).
        let err = parse_cli_overrides(
            vec!["threads=8".to_string(), "-j".to_string()],
            &declared(&["threads"]),
            "run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("command flag"), "{msg}");
        assert!(msg.contains("before KEY=VALUE"), "{msg}");
    }

    #[test]
    fn unknown_token_under_dry_run_stays_command_aware() {
        // An unknown --token under a non-run command points at the command,
        // not at run's ordering rule.
        let err = parse_cli_overrides(
            vec!["--config".to_string(), "x".to_string()],
            &declared(&[]),
            "dry-run",
        )
        .unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("unknown argument"), "{msg}");
        assert!(msg.contains("dry-run"), "{msg}");
    }

    #[test]
    fn dry_run_shared_flags_match_the_clap_intersection() {
        // The shared set is the Run∩DryRun clap intersection; pin the
        // members the hand-maintained copy got wrong (`--profile`/
        // `--samples` were reported "not supported" while dry-run accepts
        // both) and one genuinely run-only flag.
        let shared = dry_run_shared_flags();
        for flag in [
            "profile",
            "samples",
            "target",
            "cache-dir",
            "module",
            "skip-ref-build",
        ] {
            assert!(shared.contains(flag), "--{flag} must be shared: {shared:?}");
        }
        assert!(
            !shared.contains("allow-protected-drift"),
            "run-only flags must stay out: {shared:?}"
        );
    }
}
