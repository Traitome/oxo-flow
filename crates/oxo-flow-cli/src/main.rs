// The crate is unsafe-free by default. The single escape hatch is the
// startup SIGPIPE disposition restore (`cli_dispatch::restore_default_sigpipe`),
// which needs one libc `signal(2)` call; it carries a SAFETY justification
// and an explicit `#[allow(unsafe_code)]`, so any second unsafe block still
// fails the build.
#![deny(unsafe_code)]
//! oxo-flow CLI — Bioinformatics pipeline engine.
//!
//! Provides subcommands for running, validating, and managing workflows.

mod background;
pub mod banner;
mod cli_dispatch;
pub mod commands;
mod logging;
mod run_lineage;
mod run_status;

use crate::commands::diagnostics::DiagnosticsAction;
use crate::commands::knowledge::KnowledgeAction;
use crate::commands::output::{GraphFormat, MetroArg};
use crate::commands::web::ServeMode;
use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

// The `--samples` long help, shared by every command that accepts the flag
// (`run`, `dry-run`, `test`) — one definition so the semantics cannot drift
// between surfaces (audit C11).
//
// Filter semantics: sheet operations apply in order (`@path` replaces,
// `+@path` appends), then name / `first:N` / `ready` filters apply after
// every sheet operation and combine as a UNION — not "later entries
// override".
const SAMPLES_LONG_HELP: &str = "Sample selection. Each entry is one of: \
    '@path' — REPLACE the workflow's sample set with a samplesheet; \
    '+@path' — APPEND a samplesheet (same-name groups merge, new groups are \
    added). Sheet operations apply in the order given, so a later '@path' \
    resets earlier appends. Explicit sample names, 'first:N' (pilot subset), \
    and 'ready' (samples whose entry inputs are complete) are FILTERS: they \
    apply after every sheet operation, regardless of where they appear in \
    the list, and they combine as a UNION (a sample is kept when ANY filter \
    selects it). Entries may be repeated and/or comma-separated.";

/// Parse `--ai-max-retries N` with the same `0..=100` bound the `[ai]`
/// section enforces at parse time (E027). Values above the cap are rejected
/// rather than silently clamped, so the CLI cannot launch an unbounded retry
/// loop.
fn parse_ai_max_retries(raw: &str) -> Result<u32, String> {
    let max = oxo_flow_core::config::MAX_AI_MAX_RETRIES;
    match raw.parse::<u32>() {
        Ok(value) if value <= max => Ok(value),
        Ok(_) | Err(_) => Err(format!(
            "must be an integer between 0 and {max}, got '{raw}'"
        )),
    }
}

/// oxo-flow — A Rust-native bioinformatics pipeline engine.
///
/// Build, validate, and execute reproducible bioinformatics workflows
/// with first-class environment management and clinical-grade reporting.
#[derive(Parser, Debug)]
#[command(
    name = "oxo-flow",
    version,
    about = "A Rust-native bioinformatics pipeline engine",
    long_about = "oxo-flow is a high-performance, modular bioinformatics pipeline engine\n\
                   written in Rust. It supports conda, mamba, pixi,\n\
                   docker, singularity, venv, and environment-modules backends (plus the\n\
                   system environment) with DAG-based execution.",
    after_help = "Get started:\n  \
        oxo-flow init my-pipeline && cd my-pipeline   # scaffold an example project\n  \
        oxo-flow run my-pipeline.oxoflow               # execute it\n  \
        oxo-flow template \"RNA-seq with STAR\" --ai -o pipeline.oxoflow   # generate a workflow with LLM authoring\n\n\
        Docs: https://traitome.github.io/oxo-flow/"
)]
pub struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Enable verbose (debug-level) logging.
    #[arg(global = true, short = 'v', long)]
    verbose: bool,

    /// Suppress non-essential output (version banner; run-time narration).
    #[arg(global = true, long)]
    quiet: bool,

    /// Disable colored output. Also respects the NO_COLOR environment variable.
    #[arg(global = true, long)]
    no_color: bool,

    /// Output machine-readable JSON to stdout (human-readable logs stay on stderr).
    ///
    /// The full support list is generated from the canonical registry
    /// (`cli_dispatch::JSON_COMMAND_PATHS`) at startup, so the help text,
    /// the rejection message, and the gate itself cannot drift apart.
    #[arg(global = true, long)]
    json: bool,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Execute a workflow.
    Run {
        #[arg(
            value_name = "WORKFLOW",
            help = "Path to the .oxoflow workflow file, or a repository to run \
                    (gh:owner/repo[@ref], owner/repo[@ref], *.git URL, or file://dir); \
                    omitted = auto-discover main.oxoflow (else the first *.oxoflow) in the current directory"
        )]
        workflow: Option<PathBuf>,
        #[arg(
            short = 'j',
            long,
            default_value = "1",
            help = "Maximum number of concurrent jobs (0 = auto: suggest a width from the DAG and CPU count)"
        )]
        jobs: usize,
        #[arg(short = 'k', long, help = "Continue execution when a job fails")]
        keep_going: bool,
        #[arg(short = 'd', long, help = "Working directory for execution")]
        workdir: Option<PathBuf>,
        #[arg(
            long,
            value_name = "PATH",
            help = "Checkpoint file for this run (default: <workdir>/.oxo-flow/checkpoint.json). Use one path per workflow variant (smoke/test/full) so each resumes independently"
        )]
        checkpoint: Option<PathBuf>,
        #[command(flatten)]
        lineage_ids: Box<run_lineage::LineageIdArgs>,
        #[arg(
            long,
            value_name = "PATH",
            help = "Write the run log to PATH instead of the default .oxo-flow/logs/oxo-flow.log (previous logs rotate to PATH.1 .. PATH.9)"
        )]
        log_file: Option<PathBuf>,
        #[arg(
            short = 't',
            long,
            help = "Run only specific target rules or declared output artifacts (repeatable; exact rule name, exact output, or rule-name prefix)"
        )]
        target: Vec<String>,
        #[arg(
            long,
            value_name = "RULE",
            help = "Re-run from RULE downstream: invalidates the transitive-dependent closure of RULE in the checkpoint, then runs RULE and everything downstream of it. Unlike --target (upstream closure), --from-rule propagates downstream."
        )]
        from_rule: Option<String>,
        #[arg(
            long,
            help = "Run one include module and the producers of its declared inputs (repeatable; unions with --target). Module names are the include's `name` field or its file stem"
        )]
        module: Vec<String>,
        #[arg(
            short = 'r',
            long,
            default_value = "0",
            help = "Number of times to retry failed jobs"
        )]
        retry: u32,
        #[arg(
            long,
            default_value = "0",
            help = "Timeout per job in seconds (0 = disabled), or a duration like 1h/30m"
        )]
        timeout: String,
        #[arg(long, help = "Resume only failed rules from a previous run")]
        resume_failed: bool,
        #[arg(
            long,
            help = "Execution profile name (loaded from profiles/<NAME>.toml or profiles/<NAME>.oxoflow next to the workflow; fills in config keys the workflow does not set)"
        )]
        profile: Option<String>,
        #[arg(
            long,
            default_value = "0",
            help = "Maximum CPU threads available for execution (0 = auto-detect; [resource_budget] max_threads caps it)"
        )]
        max_threads: u32,
        #[arg(
            long,
            default_value = "0",
            help = "Maximum memory in MB available for execution (0 = auto-detect; [resource_budget] max_memory caps it)"
        )]
        max_memory: u64,
        #[arg(
            long,
            value_name = "N",
            help = "Maximum local GPU units concurrently held by running rules. Absent: OXO_FLOW_MAX_GPUS applies \
                    (unset = GPU is metadata). Pass 0 to force enforcement off even when the env is set. \
                    Capacity plus best-effort device pinning via CUDA_VISIBLE_DEVICES/HIP_VISIBLE_DEVICES; \
                    cluster runs ignore it"
        )]
        max_gpus: Option<u32>,
        #[arg(long, help = "Skip environment setup (assume environments are ready)")]
        skip_env_setup: bool,
        #[arg(long, help = "Skip automatic reference/index building")]
        skip_ref_build: bool,
        #[arg(
            long,
            help = "Directory for caching environment setup state (reclaim stale entries with `oxo-flow env gc`)"
        )]
        cache_dir: Option<PathBuf>,
        #[arg(long, help = "Track output file checksums for later verification")]
        provenance: bool,
        /// Verify recorded output manifests for checkpoint-completed rules and
        /// re-run mismatches (plus their completed downstream) — the strict
        /// behavior `resume` applies by default (issue #1426).
        #[arg(
            long,
            help = "Verify recorded output manifests for completed rules and re-run a rule \
                    whose recorded output is missing, resized, content-changed, or unhashed, \
                    together with its completed downstream. `resume` applies this by default; \
                    this flag opts a plain `run` (e.g. a retry) into the same check"
        )]
        verify_outputs: bool,
        #[arg(long, help = "Execute from a published .tar.zst/.tar.gz bundle")]
        bundle: Option<PathBuf>,
        #[arg(
            long = "yes",
            help = "Skip the confirmation prompt when running from a bundle (required in non-interactive sessions: CI, scripts, redirected input, or --json)"
        )]
        yes: bool,
        #[arg(
            long = "arg",
            value_name = "KEY=VALUE",
            help = "Set a workflow config value (overrides `[config]` defaults). Repeatable; \
                    if the same key is also set positionally, this flag wins"
        )]
        args: Vec<String>,
        #[arg(
            value_name = "KEY=VALUE",
            trailing_var_arg = true,
            allow_hyphen_values = true,
            help = "Direct config overrides: KEY=VALUE or --KEY=VALUE; --KEY VALUE (space form) is accepted for declared `[config]` keys — unknown --flags are rejected; a duplicate key set via --arg wins"
        )]
        config_overrides: Vec<String>,
        /// Enable AI error recovery on rule failure.
        #[arg(long)]
        ai_recover: bool,
        /// Disable AI error recovery for this invocation, including the
        /// workflow's `[ai] enabled` auto-detect. The verified-repair loop
        /// passes this to its verification rerun so a fixed run can never start
        /// another repair cycle.
        #[arg(long)]
        no_ai_recover: bool,
        /// Maximum AI attempts for recovery when a call fails (default: 1;
        /// only a FAILED call is retried).
        #[arg(
            long = "ai-max-retries",
            value_name = "N",
            value_parser = parse_ai_max_retries
        )]
        ai_max_retries: Option<u32>,
        /// Filter to a subset of samples: `first:N` or explicit names
        /// (repeatable, comma-separated)
        #[arg(
            long = "samples",
            value_name = "LIST",
            help = "Sample selection: '@path' samplesheet, '+@path' append, names / first:N / ready (repeatable, comma-separated)",
            long_help = SAMPLES_LONG_HELP
        )]
        samples_filter: Vec<String>,
        /// Re-execute every rule selected for this run even if outputs are
        /// up to date. Checkpoint records for rules outside this run are kept.
        #[arg(
            long,
            help = "Force re-execution of this run's rules (ignore up-to-date checks)"
        )]
        rerun: bool,
        /// Skip the automatic report snapshot after the run.
        #[arg(long, help = "Skip the automatic report snapshot after the run")]
        no_report_snapshot: bool,
        /// Queue cap for cluster runs; overrides the profile's
        /// `[cluster] max_submitted` for this invocation.
        #[arg(
            long,
            value_name = "N",
            help = "Cluster jobs in flight at once (overrides the profile's max_submitted)"
        )]
        max_submitted: Option<usize>,
        /// Detach execution into a background process: the foreground
        /// invocation spawns a detached child that re-runs this command
        /// without the flag, writes its pid to .oxo-flow/background.pid,
        /// prints a summary on stderr, and exits 0 immediately. Monitor
        /// with `oxo-flow status`, the run log, or report snapshots; stop
        /// with `kill <pid>` (the pid is in the summary and the pid file).
        #[arg(
            long,
            visible_alias = "detach",
            help = "Detach execution into a background process (see long help)"
        )]
        background: bool,
        /// Proceed despite protected-tree drift: the engine section's
        /// protected_data_trees baseline differs from the current tree. Without
        /// this flag `run` refuses to execute.
        #[arg(long)]
        allow_protected_drift: bool,
        /// Strict environment mode: a stale pixi.lock install failure
        /// hard-fails instead of gracefully re-solving from the manifest
        /// (re-solve is the default; enable this flag for
        /// reproducibility-sensitive GxP-style deployments that must never
        /// proceed on a divergent solution).
        #[arg(long)]
        strict_envs: bool,
        /// Apply a repaired workflow document from FILE when a rule fails:
        /// the file is a WHOLE workflow (the same shape `apply_fix` writes),
        /// applied through the identical verified-repair path the AI-decided
        /// fix uses (validate -> archive -> atomic write -> ONE verification
        /// rerun -> REPAIR_APPLIED / REPAIR_RERUN_* checkpoint contract).
        /// Surface-agnostic remediation: a human or another tool can review a
        /// patch and hand it to the engine. Mutually exclusive with
        /// `--ai-recover` (fail closed).
        #[arg(long = "apply-patch", value_name = "FILE")]
        apply_patch: Option<PathBuf>,
        /// Enforce `oxo-flow.lock`: verify the lock before any rule executes
        /// and fail closed on a missing, stale, or malformed lock. The
        /// workflow's `[engine] locked = true` key is the persistent form (it
        /// also covers web-spawned/queued runs); this flag is the explicit
        /// per-invocation form and wins. Without either, no lock is read and
        /// behavior is unchanged.
        #[arg(long)]
        locked: bool,
    },
    /// Resume an interrupted workflow from a checkpoint.
    Resume {
        #[arg(
            value_name = "CHECKPOINT",
            help = "Path to the checkpoint file (.oxo-flow/checkpoint.json)"
        )]
        checkpoint: PathBuf,
        #[command(flatten)]
        lineage_ids: Box<run_lineage::LineageIdArgs>,
        #[arg(
            short = 'j',
            long,
            default_value = "1",
            help = "Maximum number of concurrent jobs"
        )]
        jobs: usize,
        /// Enable AI error recovery on rule failure.
        #[arg(long)]
        ai_recover: bool,
        /// Maximum AI attempts for recovery when a call fails (default: 1;
        /// only a FAILED call is retried).
        #[arg(
            long = "ai-max-retries",
            value_name = "N",
            value_parser = parse_ai_max_retries
        )]
        ai_max_retries: Option<u32>,
        #[arg(
            short = 'k',
            long,
            help = "Continue execution when a job fails (same semantics as `run`)"
        )]
        keep_going: bool,
        #[arg(
            long,
            default_value = "0",
            help = "Timeout per job in seconds (0 = disabled), or a duration like 1h/30m"
        )]
        timeout: String,
        #[arg(
            short = 'd',
            long,
            help = "Working directory to resume in (default: the one recorded in the checkpoint)"
        )]
        workdir: Option<PathBuf>,
        /// Skip the automatic report snapshot after the resumed run.
        #[arg(
            long,
            help = "Skip the automatic report snapshot after the resumed run"
        )]
        no_report_snapshot: bool,
        /// Re-attach a cluster run to the scheduler jobs its previous process
        /// recorded (issue #1427). Resolves the backend/queue from the
        /// checkpoint; the name is the profile the original run used.
        #[arg(
            long,
            value_name = "NAME",
            help = "Re-attach to the cluster jobs recorded in the checkpoint through this profile. \
                    Defaults to the profile the checkpoint records; without either, resume fails \
                    closed when unsettled scheduler jobs are recorded"
        )]
        profile: Option<String>,
        /// Cancel the scheduler jobs recorded in the checkpoint instead of
        /// waiting for them, then re-run their rules.
        #[arg(
            long,
            help = "Cancel the scheduler jobs recorded in the checkpoint, then re-run their rules \
                    (instead of re-attaching and waiting for them). Without a usable profile the \
                    rerun continues locally"
        )]
        abandon_jobs: bool,
        /// Trust size+mtime freshness for completed rules instead of
        /// verifying their recorded output manifests (issue #1426).
        #[arg(
            long,
            help = "Accept the size+mtime freshness verdict for completed rules instead of \
                    verifying their recorded output manifests. By default `resume` re-runs a \
                    completed rule whose outputs are missing, resized, content-changed, \
                    unhashed (larger than OXO_FLOW_MANIFEST_HASH_MAX_BYTES), or recorded by a \
                    pre-manifest checkpoint"
        )]
        trust_mtime: bool,
        /// Detach the resumed run into a background process: the foreground
        /// invocation spawns a detached child that re-runs `resume` without
        /// the flag, writes its pid to .oxo-flow/background.pid, prints a
        /// summary on stderr, and exits 0 immediately (see `run
        /// --background`).
        #[arg(long, visible_alias = "detach")]
        background: bool,
    },
    /// Preview execution without running any commands (alias: plan).
    #[command(alias = "plan")]
    DryRun {
        #[arg(
            value_name = "WORKFLOW",
            help = "Path to the .oxoflow workflow file; omitted = auto-discover \
                    main.oxoflow (else the first *.oxoflow) in the current directory"
        )]
        workflow: Option<PathBuf>,
        #[arg(
            short = 't',
            long,
            help = "Run only specific target rules or declared output artifacts (repeatable; exact rule name, exact output, or rule-name prefix)"
        )]
        target: Vec<String>,
        #[arg(
            long,
            help = "Run one include module and the producers of its declared inputs (repeatable; unions with --target). Module names are the include's `name` field or its file stem"
        )]
        module: Vec<String>,
        /// Enable AI-powered analysis of the workflow.
        #[arg(long)]
        ai: bool,
        /// Maximum AI attempts for the analysis when a call fails (default:
        /// 1; only a FAILED call is retried).
        #[arg(
            long = "ai-max-retries",
            value_name = "N",
            value_parser = parse_ai_max_retries
        )]
        ai_max_retries: Option<u32>,
        /// Filter to a subset of samples: `first:N` or explicit names
        /// (repeatable, comma-separated).
        #[arg(
            long = "samples",
            value_name = "LIST",
            help = "Sample selection: '@path' samplesheet, '+@path' append, names / first:N / ready (repeatable, comma-separated)",
            long_help = SAMPLES_LONG_HELP
        )]
        samples_filter: Vec<String>,
        #[arg(
            short = 'd',
            long,
            help = "Working directory to resolve paths against (default: the workflow file's directory)"
        )]
        workdir: Option<PathBuf>,
        /// Execution profile name, loaded from `profiles/<NAME>.toml` — the
        /// SAME merge semantics as `run` (profile values fill in missing
        /// config keys), so the preview matches what run would execute.
        #[arg(long)]
        profile: Option<String>,
        /// Skip automatic reference/index building (assume pre-built) —
        /// mirrors the run flag; the preview lists required builds otherwise.
        #[arg(long)]
        skip_ref_build: bool,
        /// Directory for caching environment setup state — mirrors the run
        /// flag so run→dry-run transcription is 1:1; the preview reads no env
        /// cache, so it is accepted and ignored.
        #[arg(long, value_name = "PATH")]
        cache_dir: Option<PathBuf>,
        /// Set a workflow config value (overrides `[config]` defaults).
        /// Repeatable — same forms as `run` (issue #77 parity).
        #[arg(
            long = "arg",
            value_name = "KEY=VALUE",
            help = "Set a workflow config value (overrides `[config]` defaults). Repeatable; \
                    if the same key is also set positionally, this flag wins"
        )]
        args: Vec<String>,
        /// Direct config overrides in the same trailing positional form
        /// `run` accepts: KEY=VALUE or --KEY=VALUE; --KEY VALUE (space
        /// form) for declared `[config]` keys — unknown --flags are rejected.
        #[arg(
            value_name = "KEY=VALUE",
            trailing_var_arg = true,
            allow_hyphen_values = true,
            help = "Direct config overrides: KEY=VALUE or --KEY=VALUE; --KEY VALUE (space form) is accepted for declared `[config]` keys — unknown --flags are rejected; a duplicate key set via --arg wins"
        )]
        config_overrides: Vec<String>,
        /// Force re-execution of this run's rules (ignore up-to-date
        /// checks) — previews exactly what `run --rerun` would execute.
        #[arg(long)]
        rerun: bool,
        /// Resume only failed rules from a previous run — mirrors the run
        /// flag's execution set.
        #[arg(long)]
        resume_failed: bool,
        /// Preview strict output verification (`run --verify-outputs` /
        /// `resume` default): verify recorded output manifests read-only for
        /// checkpoint-completed rules and show which rules (and their
        /// completed downstream) would re-execute.
        #[arg(
            long,
            help = "Preview strict output verification (`run --verify-outputs` / `resume` default): \
                    verify recorded output manifests read-only for completed rules and show which \
                    rules (plus their completed downstream) would re-execute. Never mutates the \
                    checkpoint or output files"
        )]
        verify_outputs: bool,
        /// Read-only placement resolution for a cluster-routed profile with
        /// `[cluster.placement]`: probes the scheduler and prints an
        /// approximate preview of the partition/node choice per planned
        /// rule. Never submits or mutates scheduler state; default dry-run
        /// does not probe at all.
        #[arg(
            long,
            help = "With a cluster-routed --profile and [cluster.placement], probe the scheduler \
                    read-only (bounded by probe_timeout) and print an approximate preview of the \
                    partition/node choice for each planned rule without submitting. Static chunk \
                    grouping does not simulate per-round quota or runtime gates. Default dry-run \
                    never probes"
        )]
        resolve_placement: bool,
    },
    /// Validate a .oxoflow workflow file.
    Validate {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            long,
            help = "Validate as a sub-workflow fragment (skips DAG and input-existence checks)"
        )]
        as_include: bool,
        /// Enable AI-powered semantic validation.
        #[arg(long)]
        ai: bool,
    },
    /// Derive catalog metadata from a workflow file.
    Info {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            long,
            value_name = "FORMAT",
            help = "Output format: json (default, machine-readable on stdout) or text (human-readable summary)"
        )]
        format: Option<String>,
    },
    /// Transpile a Nextflow DSL2 or Snakemake pipeline into oxo-flow, or import a CITATION.cff `[citation]` table.
    Import {
        #[arg(
            value_name = "SOURCE",
            help = "Path to Nextflow (.nf), Snakemake (Snakefile, .smk), or CITATION.cff file"
        )]
        source: PathBuf,
        #[arg(
            long,
            value_name = "FORMAT",
            help = "Source format: 'nextflow'/'nf', 'snakemake'/'smk', or 'cff'/'citation-cff' (auto-detected if omitted)"
        )]
        from: Option<String>,
        #[arg(
            short = 'o',
            long,
            help = "Output .oxoflow file (prints to stdout if omitted)"
        )]
        output: Option<PathBuf>,
        #[arg(
            long,
            value_name = "WORKFLOW",
            help = "Merge the imported [citation] table into an existing .oxoflow workflow (CFF import only)"
        )]
        into: Option<PathBuf>,
    },
    /// Export a .oxoflow workflow back to Nextflow DSL2 (round-trip subset).
    ExportDsl {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            long,
            value_name = "FORMAT",
            help = "Target format: 'nextflow' (default; the only implemented target — anything else is refused, never guessed)"
        )]
        format: Option<String>,
        #[arg(
            short = 'o',
            long,
            help = "Output .nf file (prints to stdout if omitted)"
        )]
        output: Option<PathBuf>,
    },
    /// Export a concrete .oxoflow workflow to CWL v1.2 (archival; hard-fail on unmappable constructs).
    ExportCwl {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            short = 'o',
            long,
            help = "Output .cwl file (prints to stdout if omitted)"
        )]
        output: Option<PathBuf>,
    },
    /// Query the embedded knowledge base (Bioconda, nf-core, skills, docs).
    Knowledge {
        #[command(subcommand)]
        action: KnowledgeAction,
        #[arg(
            long,
            value_name = "FORMAT",
            global = true,
            help = "Output format: json (default, machine-readable on stdout) or text (human-readable summary)"
        )]
        format: Option<String>,
    },
    /// List the diagnostic catalogs (runtime failure patterns + SCI-* rules).
    Diagnostics {
        #[command(subcommand)]
        action: DiagnosticsAction,
        #[arg(
            long,
            value_name = "FORMAT",
            global = true,
            help = "Output format: json (default, machine-readable on stdout) or text (human-readable summary)"
        )]
        format: Option<String>,
    },
    /// Initialize a new workflow project.
    Init {
        #[arg(value_name = "NAME", help = "Project name (no path separators)")]
        name: String,
        #[arg(short = 'd', long, help = "Target directory")]
        dir: Option<PathBuf>,
        #[arg(
            long,
            help = "Overwrite an existing workflow file (its contents are lost)"
        )]
        force: bool,
        #[arg(
            long,
            help = "Also scaffold agent docs (AGENTS.md, CLAUDE.md, SKILL.md)"
        )]
        agent: bool,
    },
    /// Scaffold agent-facing docs (AGENTS.md, CLAUDE.md, SKILL.md) in a project.
    AgentDocs {
        #[arg(
            short = 'd',
            long,
            help = "Target directory (default: current directory)"
        )]
        dir: Option<PathBuf>,
        #[arg(long, help = "Overwrite existing agent docs (user edits are lost)")]
        force: bool,
    },
    /// Generate a workflow from a predefined template or via AI.
    Template {
        #[arg(
            value_name = "TEMPLATE",
            help = "Template stem (e.g. 01_hello_world) or descriptive name (hello_world), or a natural-language description with --ai"
        )]
        template: Option<String>,
        #[arg(
            short = 'o',
            long,
            help = "Output file or directory (a trailing slash forces a directory)"
        )]
        output: Option<PathBuf>,
        /// Enable AI-powered workflow generation from natural language.
        #[arg(long)]
        ai: bool,
        /// Overwrite an existing destination without confirmation
        /// (`template --ai`; an interactive session is prompted instead).
        #[arg(long)]
        force: bool,
        /// URL(s) to use as reference material for AI generation.
        #[arg(long = "from-url", value_name = "URL")]
        from_url: Vec<String>,
        /// File(s) to use as reference material for AI generation.
        #[arg(long = "from-file", value_name = "PATH")]
        from_file: Vec<PathBuf>,
        /// Maximum AI correction rounds (overrides config).
        #[arg(
            long = "ai-max-retries",
            value_name = "N",
            value_parser = parse_ai_max_retries
        )]
        ai_max_retries: Option<u32>,
        /// Generation team profile: `compact` (one agent + engine gates,
        /// default) or `full` (adds the task contract, the deterministic
        /// Curator brief, and an independent review pass with a bounded
        /// fix). Overrides `[ai] team_profile` in the config.
        #[arg(long = "ai-team-profile", value_name = "PROFILE")]
        ai_team_profile: Option<String>,
        /// Fresh-draw attempts for the whole generation (best-of-N: up to N
        /// independent tries; the first one passing the deterministic gates
        /// wins, so later attempts are only paid when earlier ones fail).
        #[arg(long = "ai-attempts", value_name = "N", default_value_t = 1)]
        ai_attempts: u32,
        /// Contract feedback for the AI generation loop: feed blocking BioTypes
        /// (`TYPE-*`), scientific preflight (`SCI-*`), and deep check (`D00*`)
        /// findings back to the model, so the generation enforces the same
        /// biological/scientific contracts the run gate does. Advisory findings
        /// (deep-check warnings such as D003/D004, advisory TYPE-008/009/010,
        /// operational SCI advisories) are not fed back. Off by default
        /// (syntax/structural feedback only) — a harness-scoped opt-in for the
        /// pre-registered matched ablation.
        #[arg(long = "ai-contract-feedback")]
        ai_contract_feedback: bool,
    },
    /// AI status, test, setup, and workflow explanation.
    ///
    /// Run without args for quick status.
    /// Use 'ai test' for comprehensive self-test.
    /// Use 'ai setup' for interactive wizard.
    /// Use `ai explain <workflow>` for a three-layer explanation
    /// (overview → per-step detail → scientific review).
    #[command(name = "ai")]
    Ai {
        #[arg(
            value_name = "ACTION",
            help = "Action to run: 'test' (comprehensive self-test), 'setup' (interactive wizard), or 'explain' (workflow explanation); omit for a quick status"
        )]
        action: Option<String>,

        /// Workflow file to explain (with action 'explain').
        #[arg(value_name = "WORKFLOW")]
        workflow: Option<PathBuf>,

        /// Explain a single rule by name (with action 'explain').
        #[arg(long, value_name = "RULE")]
        step: Option<String>,

        /// Explanation depth (with action 'explain'). Default: beginner
        /// prose that defines jargon; 'expert' is parameter-level and
        /// efficiency-focused.
        #[arg(long, value_enum)]
        level: Option<crate::commands::ai_explain::ExplainLevel>,

        /// Machine-readable JSON output (with action 'explain'): the
        /// deterministic skeleton plus model-written prose fields.
        #[arg(long)]
        json: bool,
    },

    /// Output the workflow DAG for visualization.
    Graph {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            short = 'f',
            long,
            value_enum,
            default_value_t = GraphFormat::Ascii,
            help = "Output format: ascii, dot, dot-clustered, tree, mermaid, metro"
        )]
        format: GraphFormat,
        #[arg(short = 'o', long, help = "Output file path")]
        output: Option<PathBuf>,
        #[arg(
            long = "expanded",
            help = "Show the DAG after wildcard/sample/scatter expansion (the actual runtime DAG)"
        )]
        expanded: bool,
        /// Station zoom for the metro format (default: rule): 'rule' keeps
        /// one station per rule; 'process' collapses chain-connected
        /// same-tool rules into tool-named stations (one stop per analysis
        /// step, like a metro map); 'module' emits one station per module
        /// section (publication/overview tier).
        #[arg(long, value_enum)]
        granularity: Option<MetroArg>,
    },
    /// Show execution status and per-rule timings from a checkpoint file.
    Status {
        #[arg(
            value_name = "CHECKPOINT",
            help = "Path to the checkpoint file (default: <workdir>/.oxo-flow/checkpoint.json)"
        )]
        checkpoint: Option<PathBuf>,
        /// Resolve the default checkpoint against this run directory
        /// (same semantics as `run --workdir`); ignored with an explicit
        /// CHECKPOINT path.
        #[arg(long, value_name = "DIR")]
        workdir: Option<PathBuf>,
        /// Show per-rule wall-clock times and total runtime (slowest first).
        #[arg(long)]
        timing: bool,
        #[arg(
            short = 'n',
            long,
            default_value = "10",
            requires = "timing",
            help = "Maximum number of rules to show in the --timing view"
        )]
        limit: usize,
    },
    /// Block until a run in a workdir finishes, then report its outcome.
    ///
    /// Exit status: 0 = success, 1 = failed or incomplete, 3 = timeout
    /// (the run is NOT cancelled), 4 = no run found. Pairs with
    /// `run --background` for scripted supervision.
    Wait {
        /// Run directory (default: current directory).
        #[arg(long, value_name = "DIR")]
        workdir: Option<PathBuf>,
        /// Checkpoint file (default: `<workdir>/.oxo-flow/checkpoint.json`).
        #[arg(long, value_name = "PATH")]
        checkpoint: Option<PathBuf>,
        /// Maximum seconds to wait (0 = no timeout).
        #[arg(long, default_value = "0", value_name = "SECS")]
        timeout: u64,
        /// Poll interval in seconds.
        #[arg(long, default_value = "5", value_name = "SECS")]
        interval: u64,
    },
    /// Pull a published bundle from a remote source.
    Pull {
        #[arg(
            value_name = "URL",
            help = "Bundle URL (gh:owner/repo@tag, https://, or file://)"
        )]
        url: String,
        #[arg(
            short = 'o',
            long,
            help = "Output file path (a missing .tar.zst/.tar.gz extension is appended from the downloaded payload)"
        )]
        output: Option<PathBuf>,
    },
    /// Inspect and manage workflow configuration.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Compare two .oxoflow workflow files and show differences.
    Diff {
        #[arg(value_name = "WORKFLOW_A", help = "First workflow file to compare")]
        workflow_a: PathBuf,
        #[arg(value_name = "WORKFLOW_B", help = "Second workflow file to compare")]
        workflow_b: PathBuf,
    },
    /// Debug a workflow: show expanded commands after variable substitution.
    Debug {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            short = 'r',
            long = "rule",
            help = "Show the expanded command for this rule only"
        )]
        rule_name: Option<String>,
        /// Enable AI-powered command explanation.
        #[arg(long)]
        ai: bool,
    },
    /// Clean workflow outputs and temporary files.
    Clean {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(short = 'n', long, help = "Preview which outputs would be deleted")]
        dry_run: bool,
        #[arg(
            long,
            help = "Actually delete outputs (without this flag, clean only previews)"
        )]
        force: bool,
        #[arg(
            long,
            help = "Remove orphaned transform chunk directories (.oxo-flow/chunks)"
        )]
        orphans: bool,
        #[arg(
            short = 'd',
            long,
            help = "Working directory for .oxo-flow artifacts (default: the workflow file's directory)"
        )]
        workdir: Option<PathBuf>,
    },
    /// Manage software environments.
    Env {
        #[command(subcommand)]
        action: EnvAction,
    },
    /// Manage per-run workspace trees created by web runs.
    ///
    /// Web create-run materializes an immutable tree per run under
    /// `workspace/users/<user_id>/runs/<run_id>/` (workflow snapshot,
    /// staged inputs/includes, checkpoint, logs, outputs). Nothing
    /// reclaims those trees when a run finishes. `runs gc` sweeps the
    /// stale ones behind explicit safety guards.
    Runs {
        #[command(subcommand)]
        action: RunsAction,
    },
    /// Reformat a .oxoflow file into canonical TOML form (rewrites in place by
    /// default; strips comments and sorts sections alphabetically — pass -o to
    /// write to another path or --check to verify without modifying).
    Format {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            short = 'o',
            long,
            help = "Write formatted output to this path instead of in place"
        )]
        output: Option<PathBuf>,
        #[arg(long, help = "Only check formatting, don't write")]
        check: bool,
    },
    /// Run best-practice linting checks on a .oxoflow file.
    Lint {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(long, help = "Treat warnings as errors (non-zero exit on any warning)")]
        strict: bool,
        /// Enable AI-powered semantic linting.
        #[arg(long)]
        ai: bool,
    },
    /// Mark workflow outputs as up-to-date without re-executing rules.
    Touch {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(short = 'r', long = "rule", help = "Rule names to touch")]
        rules: Vec<String>,
        #[arg(
            short = 'd',
            long,
            help = "Working directory the outputs live in (default: the workflow file's directory)"
        )]
        workdir: Option<PathBuf>,
        #[arg(
            long = "arg",
            value_name = "KEY=VALUE",
            help = "Config override (KEY=VALUE or --KEY=VALUE, one token per --arg; the space-separated --KEY VALUE form is the positional override syntax)"
        )]
        args: Vec<String>,
        #[arg(
            value_name = "OVERRIDES",
            trailing_var_arg = true,
            allow_hyphen_values = true,
            help = "Config overrides as trailing KEY=VALUE pairs"
        )]
        config_overrides: Vec<String>,
    },
    /// Generate reports from workflow execution.
    Report {
        #[arg(
            value_name = "WORKFLOW",
            help = "Path to the .oxoflow workflow file (auto-discovered when omitted)"
        )]
        workflow: Option<PathBuf>,
        #[arg(
            short = 'f',
            long,
            help = "Output format: html, json, md, pdf, pdf-command (default: html, else the first [report].format entry, else inferred from the -o extension)"
        )]
        format: Option<String>,
        #[arg(short = 'o', long, help = "Output file path ('-' for stdout)")]
        output: Option<PathBuf>,
        #[arg(
            long = "checkpoint",
            value_name = "PATH",
            help = "Path to checkpoint file (default: .oxo-flow/checkpoint.json)"
        )]
        checkpoint_path: Option<PathBuf>,
        #[arg(
            long = "ai",
            help = "AI result interpretation — plain-language summary of execution outcomes, caveats, and next steps (stderr + report section)"
        )]
        ai: bool,
        #[arg(
            short = 'd',
            long,
            help = "Working directory to look for .oxo-flow in (default: the workflow file's directory)"
        )]
        workdir: Option<PathBuf>,
        #[arg(
            long,
            help = "Reproducible output: pin the generation timestamp (SOURCE_DATE_EPOCH or the Unix epoch) so identical state yields byte-identical reports"
        )]
        ci: bool,
        #[arg(long, help = "Omit the generation timestamp from the report")]
        no_timestamps: bool,
        #[arg(
            long,
            help = "Fail (exit 2) when the checkpoint is missing or the report template fails to render"
        )]
        strict: bool,
        #[arg(long, help = "List available report sections and exit")]
        list_sections: bool,
        #[arg(
            long = "run",
            value_name = "DIR",
            help = "Workdir of a previous run: the workflow and checkpoint are auto-discovered there (conflicts with an explicit WORKFLOW)"
        )]
        run_dir: Option<PathBuf>,
        #[arg(long, help = "Failure-focused report: diagnosis first")]
        failed: bool,
        #[arg(
            long,
            help = "Template-only report — ignore execution data (no checkpoint required)"
        )]
        plan: bool,
        #[arg(
            long = "init-template",
            help = "Write the built-in report template to ./report-template.tera and exit"
        )]
        init_template: bool,
        #[arg(
            long = "list-templates",
            help = "List available report templates and exit"
        )]
        list_templates: bool,
        #[arg(
            long = "r-data",
            value_name = "DIR",
            help = "Write R-friendly TSV files (sample_table.tsv, metrics.tsv) to DIR"
        )]
        r_data: Option<PathBuf>,
        #[arg(
            long = "diff",
            value_name = "CHECKPOINT",
            help = "Model-level diff of this report's checkpoint against another checkpoint (stderr, terminal-highlighted)"
        )]
        diff: Option<PathBuf>,
        #[arg(
            long = "acct",
            value_name = "PATH",
            help = "Import SLURM sacct-style CSV accounting (JobID,JobName,State,Elapsed,CPUTime,MaxRSS) into a Resource Accounting section; with --resource-ledger it becomes the raw scheduler side of reconciliation (requires -f json — CSV cannot carry scheduler totals or conflicts)"
        )]
        acct: Option<PathBuf>,
        #[arg(
            long = "resource-ledger",
            help = "Emit the normalized oxo-flow.resource-ledger/v1 document instead of a report (one row per rule + TOTAL; -f json default, -f csv; unknown metrics are empty, never 0)"
        )]
        resource_ledger: bool,
        #[arg(
            long = "versions-yml",
            value_name = "PATH",
            help = "Write an nf-core-style versions.yml of declared software (docker image:tag, module tool/version, env-file hashes) to PATH ('-' for stdout) and exit; diff it in CI to catch undeclared dependency drift"
        )]
        versions_yml: Option<PathBuf>,
    },
    /// Start the web interface server.
    Serve {
        /// Server operation mode: personal, team, or hpc. Personal mode
        /// (default) forces a loopback bind; team and hpc require auth and
        /// bind --host (pass --host 0.0.0.0 to expose the server).
        #[arg(long, value_enum, default_value_t = ServeMode::Personal, env = "OXO_FLOW_MODE")]
        mode: ServeMode,
        #[arg(
            long,
            default_value = "127.0.0.1",
            env = "OXO_FLOW_HOST",
            help = "Address to bind (default 127.0.0.1; personal mode forces loopback 127.0.0.1 with a startup warning when a non-loopback host is given)"
        )]
        host: String,
        #[arg(
            short = 'p',
            long,
            default_value = "8080",
            env = "OXO_FLOW_PORT",
            help = "Port to listen on"
        )]
        port: u16,
        #[arg(
            long,
            default_value = "/",
            env = "OXO_FLOW_BASE_PATH",
            help = "Base URL path for the web interface"
        )]
        base_path: String,
        /// Open the web interface in the default browser on startup
        /// (desktop-app experience).
        #[arg(long = "open", env = "OXO_FLOW_OPEN_BROWSER")]
        open_browser: bool,
    },
    /// Generate shell completions for oxo-flow.
    Completions {
        #[arg(value_enum, help = "Shell to generate completions for")]
        shell: clap_complete::Shell,
    },
    /// Export a workflow to a container definition or standalone TOML.
    Export {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            short = 'f',
            long,
            default_value = "docker",
            help = "Output format: docker, singularity, compose, toml, cff"
        )]
        format: String,
        #[arg(short = 'o', long, help = "Output file path")]
        output: Option<PathBuf>,
    },
    /// Manage cluster job submission and monitoring.
    Cluster {
        #[command(subcommand)]
        action: ClusterAction,
    },
    /// Execute a command template in parallel across multiple items.
    Batch {
        #[arg(
            value_name = "TEMPLATE",
            help = "Shell command template with {item} placeholder"
        )]
        template: String,
        #[arg(
            value_name = "ITEMS",
            help = "Files or items to process (glob patterns supported)"
        )]
        items: Vec<String>,
        #[arg(
            short = 'j',
            long,
            default_value = "1",
            help = "Maximum number of concurrent jobs"
        )]
        jobs: usize,
        #[arg(short = 'x', long, help = "Stop on the first failed item")]
        stop_on_error: bool,
        #[arg(short = 'f', long, help = "Read items from a file (one per line)")]
        file: Option<PathBuf>,
        #[arg(long = "json-output", help = "Output results as formatted JSON")]
        json_output: bool,
        #[arg(
            short = 'n',
            long,
            help = "Preview the commands without executing them"
        )]
        dry_run: bool,
        #[arg(short = 'd', long, help = "Working directory for execution")]
        workdir: Option<PathBuf>,
        #[arg(short = 'e', long, help = "Environment to run each item in")]
        environment: Option<String>,
        #[arg(long, help = "Generate a .oxoflow workflow file from the template")]
        generate_workflow: bool,
        #[arg(short = 'o', long, help = "Output file path")]
        output: Option<PathBuf>,
    },
    /// Verify output file integrity using stored checksums.
    Provenance {
        #[command(subcommand)]
        action: ProvenanceAction,
    },
    /// Verify a hash-chained audit export offline (no database access).
    Audit {
        #[command(subcommand)]
        action: AuditAction,
    },
    /// Verify a data tree against a vendor md5 sidecar (md5sum format).
    VerifyData {
        #[arg(value_name = "TREE", help = "Directory to verify")]
        tree: PathBuf,
        #[arg(
            long,
            value_name = "MD5_FILE",
            help = "md5 sidecar to verify against (md5sum text format)"
        )]
        from: PathBuf,
    },
    /// Output the JSON Schema for the .oxoflow format.
    Schema,
    /// Run a workflow in test mode, validating and verifying outputs.
    Test {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(long, help = "File whose existence is verified after the test run")]
        output: Option<PathBuf>,
        #[arg(
            long,
            help = "Execute the workflow (default only validates and verifies outputs)"
        )]
        run: bool,
        #[arg(
            short = 'j',
            long,
            default_value = "1",
            help = "Maximum number of concurrent jobs"
        )]
        jobs: usize,
        /// Filter to a subset of samples: `@path`/`+@path` sheet
        /// operations, `first:N`, explicit names, or `ready` — the SAME
        /// unified selection `run`/`dry-run` use (the handler forwards the
        /// specs to both, so the help text mirrors their wording).
        #[arg(
            long = "samples",
            value_name = "LIST",
            help = "Sample selection: '@path' samplesheet, '+@path' append, names / first:N / ready (repeatable, comma-separated)",
            long_help = SAMPLES_LONG_HELP
        )]
        samples_filter: Vec<String>,
        /// Run deep health checks (script files, environment definition files,
        /// system-backend binaries, reference data) after the basic steps.
        #[arg(
            long,
            help = "Run deep checks: script files, env YAML files, backend binaries, reference data"
        )]
        deep: bool,
        #[arg(
            short = 'd',
            long,
            help = "Working directory for the test run (default: the workflow file's directory)"
        )]
        workdir: Option<PathBuf>,
        /// Execution profile for the --run step (same merge semantics as
        /// `run`); the validation/dry-run steps use it for their preview.
        #[arg(long)]
        profile: Option<String>,
        #[arg(
            short = 't',
            long,
            help = "Run only specific target rules or declared output artifacts (repeatable; exact rule name, exact output, or rule-name prefix) — applies to the --run step"
        )]
        target: Vec<String>,
        #[arg(
            long,
            default_value = "0",
            help = "Timeout per job in seconds (0 = disabled) — applies to the --run step"
        )]
        timeout: String,
        #[arg(
            long,
            default_value = "0",
            help = "Number of times to retry failed jobs — applies to the --run step"
        )]
        retry: u32,
        #[arg(
            short = 'k',
            long,
            help = "Continue execution when a job fails — applies to the --run step"
        )]
        keep_going: bool,
    },
    /// Generate or verify a workflow-level lockfile (reproducibility evidence).
    Lock {
        #[arg(
            value_name = "WORKFLOW",
            help = "Path to the .oxoflow workflow file (default: auto-discover in the current directory)"
        )]
        workflow: Option<PathBuf>,
        #[arg(
            short = 'o',
            long,
            value_name = "PATH",
            help = "Lock file path (default: oxo-flow.lock beside the workflow)"
        )]
        output: Option<PathBuf>,
        #[arg(
            long,
            help = "Verify the lock instead of writing it; never mutates the file. Exit 0 clean, 2 drift/missing/invalid lock, 4 workflow parse/usage error"
        )]
        check: bool,
        #[arg(
            long,
            value_name = "NAME",
            help = "Pin the config a run --profile NAME would see (same merge semantics)"
        )]
        profile: Option<String>,
        #[arg(
            long = "arg",
            value_name = "KEY=VALUE",
            help = "Pin a config override the run will use (same semantics as `run --arg`); repeatable"
        )]
        args: Vec<String>,
    },
    /// Publish a workflow with its environment files into a bundle.
    Publish {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(short = 'o', long, help = "Output file path")]
        output: Option<PathBuf>,
        #[arg(long, help = "Generate conda lockfiles for reproducible environments")]
        with_lockfiles: bool,
        #[arg(
            long = "format",
            help = "Bundle archive format: tar.zst (default) or tar.gz"
        )]
        format: Option<String>,
        #[arg(
            long = "sign-key",
            value_name = "KEY_FILE",
            help = "Ed25519 signing key (64 hex chars or 32 raw bytes) — signs the manifest so `run --bundle` verifies it"
        )]
        sign_key: Option<PathBuf>,
    },
    /// Verify or display license status.
    License {
        /// Path to license file to verify (optional; checks current status if omitted)
        #[arg(value_name = "LICENSE_PATH", help = "License file path")]
        path: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum EnvAction {
    /// List environments declared by a workflow (or available backends without one).
    List {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: Option<PathBuf>,
        #[arg(long, help = "Emit a machine-readable JSON document instead of text")]
        json: bool,
    },
    /// Check whether a workflow's environments are ready to use (static check;
    /// environment creation is verified only at run time).
    Check {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: Option<PathBuf>,
        #[arg(long, help = "Emit a machine-readable JSON document instead of text")]
        json: bool,
    },
    /// Create a new environment from a spec file.
    Create {
        #[arg(
            value_name = "SPEC",
            help = "Environment spec file (.yaml/.yml/.toml/.lock), or a description with --ai"
        )]
        spec: PathBuf,
        #[arg(short = 'n', long, help = "Environment or profile name")]
        name: Option<String>,
        #[arg(
            long = "ai",
            help = "Generate the environment spec from a natural-language description (SPEC is the description)"
        )]
        ai: bool,
        #[arg(
            long = "backend",
            value_name = "BACKEND",
            help = "Environment backend: conda (YAML) or pixi (TOML). Default: inferred from the spec's extension, or conda with --ai"
        )]
        backend: Option<String>,
    },
    /// Inspect and clean up the shared environment store.
    ///
    /// OPT-IN: set OXO_FLOW_ENV_STORE to a non-empty path to activate the
    /// store. When enabled, pixi/venv environments materialize once per
    /// content key under the store root and workflow trees hold symlinks
    /// into it. GC never deletes a store dir that a checkpoint in the
    /// CURRENT workflow directory still references — runs in other worktrees
    /// are protected only by the age gate, so check --dry-run output before a
    /// real run when several worktrees share one store.
    Gc {
        /// Only delete unreferenced store dirs untouched for at least this
        /// many days (default: 90). Store dirs referenced by checkpoints in
        /// other workdirs are NOT seen by GC — they are protected only by
        /// this age gate, so keep it well above the interval between runs
        /// in any workdir sharing the store.
        #[arg(long, value_name = "DAYS", default_value_t = 90)]
        min_age_days: u64,
        /// Show what would be deleted without touching anything.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Default age gate for `runs gc`, mirroring `env gc`'s 90-day default
/// (issue #1228). Named so `--help` prints `[default: 90]` and the value
/// has one source of truth.
const RUNS_GC_DEFAULT_MIN_AGE_DAYS: u64 = 90;

#[derive(Subcommand, Debug)]
pub enum RunsAction {
    /// Reclaim stale per-run workspace trees under the web workspace.
    ///
    /// A web run's tree is `workspace/users/<user_id>/runs/<run_id>/`.
    /// This sweeps trees whose run is terminal
    /// (completed/failed/cancelled) and older than the age gate, behind
    /// safety guards: a live run is never touched, a tree still used as
    /// the lineage target of a later retry/resume is never touched, and a
    /// tree carrying a declared protected output is never touched.
    Gc {
        /// Only reclaim trees whose run finished at least this many days
        /// ago (default: 90).
        #[arg(long, value_name = "DAYS", default_value_t = RUNS_GC_DEFAULT_MIN_AGE_DAYS)]
        older_than: u64,
        /// Restrict the sweep to one user (by username).
        #[arg(long, value_name = "USER")]
        user: Option<String>,
        /// Show what would be reclaimed without deleting anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Show a workflow's declared configuration values.
    Show {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
    },
    /// Summarize a workflow's configuration (alias: check).
    #[command(alias = "check")]
    Stats {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
    },
    /// Get a single configuration key's value.
    Get {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(value_name = "KEY", help = "Config key")]
        key: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum ClusterAction {
    /// Generate job scripts for a workflow (writes them and stops — you or
    /// a submit wrapper hand them to the scheduler).
    Submit {
        #[arg(value_name = "WORKFLOW", help = "Path to the .oxoflow workflow file")]
        workflow: PathBuf,
        #[arg(
            short = 'b',
            long,
            help = "Cluster backend: slurm, pbs, sge, lsf, kubernetes (k8s), aws-batch, gcp-batch, or tencent-batch (Tencent Cloud BatchCompute) (defaults to $OXO_FLOW_CLUSTER_BACKEND, then slurm)"
        )]
        backend: Option<String>,
        #[arg(short = 'q', long, help = "Cluster queue or partition name")]
        queue: Option<String>,
        #[arg(short = 'a', long, help = "Cluster billing account")]
        account: Option<String>,
        #[arg(
            long,
            value_name = "SPEC",
            help = "Wall-time limit for every job (24h, 2d, or 24:00:00); a rule's time_limit wins"
        )]
        walltime: Option<String>,
        #[arg(
            long = "extra-arg",
            value_name = "ARG",
            allow_hyphen_values = true,
            help = "Extra scheduler argument, passed through verbatim (repeatable)"
        )]
        extra_args: Vec<String>,
        #[arg(
            long = "singularity-sif",
            value_name = "URI=PATH",
            help = "Map a workflow singularity pull URI to an absolute pre-staged SIF path shared with compute nodes (repeatable; overrides [cluster.singularity_sifs])"
        )]
        singularity_sifs: Vec<String>,
        #[arg(
            short = 'o',
            long,
            default_value = "cluster_scripts",
            help = "Directory for generated job scripts"
        )]
        output: PathBuf,
        #[arg(
            short = 't',
            long,
            help = "Run only specific target rules or declared output artifacts (repeatable; exact rule name, exact output, or rule-name prefix)"
        )]
        target: Vec<String>,
        #[arg(
            long,
            help = "Run one include module and the producers of its declared inputs (repeatable; unions with --target). Module names are the include's `name` field or its file stem"
        )]
        module: Vec<String>,
        #[arg(
            long,
            help = "Omit submit.sh (even with --with-dependencies) and print the scripts' submit guidance; nothing is ever submitted"
        )]
        dry_run: bool,
        /// Also write a submit.sh wrapper (SLURM/PBS/SGE/LSF chain job
        /// dependencies; cloud backends submit immediately in plan order).
        /// Still only generates files; the operator submits.
        #[arg(
            long,
            help = "Also write a submit.sh wrapper (SLURM/PBS/SGE/LSF chain job dependencies; cloud backends submit immediately in plan order); nothing is submitted"
        )]
        with_dependencies: bool,
    },
    /// Show the status of submitted cluster jobs. When a run directory
    /// exists (or --run-dir is given), show one row per rule instance,
    /// resolving any job IDs through it; `--all` keeps the raw scheduler
    /// view.
    Status {
        #[arg(
            short = 'b',
            long,
            help = "Cluster backend: slurm, pbs, sge, lsf, kubernetes (k8s), aws-batch, gcp-batch, or tencent-batch (Tencent Cloud BatchCompute) (defaults to $OXO_FLOW_CLUSTER_BACKEND, then slurm)"
        )]
        backend: Option<String>,
        #[arg(
            value_name = "JOB_IDS",
            help = "One or more job IDs or rule-instance names"
        )]
        job_ids: Vec<String>,
        #[arg(
            long,
            value_name = "DIR",
            help = "Run directory written by `run --profile` (default: .oxo-flow/runs/latest when it exists)"
        )]
        run_dir: Option<PathBuf>,
        #[arg(
            long,
            value_name = "QUEUE",
            help = "Job queue (aws-batch), location (gcp-batch), or availability zone (tencent-batch) that addresses the jobs; the cloud CLIs need it to resolve bare job ids"
        )]
        queue: Option<String>,
        #[arg(
            long,
            help = "List the scheduler's raw job view instead of the current run directory"
        )]
        all: bool,
    },
    /// Cancel submitted cluster jobs.
    Cancel {
        #[arg(
            short = 'b',
            long,
            help = "Cluster backend: slurm, pbs, sge, lsf, kubernetes (k8s), aws-batch, gcp-batch, or tencent-batch (Tencent Cloud BatchCompute) (defaults to $OXO_FLOW_CLUSTER_BACKEND, then slurm)"
        )]
        backend: Option<String>,
        #[arg(value_name = "JOB_IDS", required = true, help = "One or more job IDs")]
        job_ids: Vec<String>,
        #[arg(
            long,
            value_name = "QUEUE",
            help = "Location (gcp-batch) or availability zone (tencent-batch) that addresses the jobs; gcloud/tccli need it to resolve bare job ids"
        )]
        queue: Option<String>,
    },
    /// Fetch logs for a submitted cluster job or rule instance. Sources, in
    /// order: the engine's run-dir capture, the accounting store, then the
    /// scheduler's controller record.
    Logs {
        #[arg(
            short = 'b',
            long,
            help = "Cluster backend: slurm, pbs, sge, lsf, kubernetes (k8s), aws-batch, gcp-batch, or tencent-batch (Tencent Cloud BatchCompute) (defaults to $OXO_FLOW_CLUSTER_BACKEND, then slurm)"
        )]
        backend: Option<String>,
        #[arg(value_name = "JOB_ID", help = "Cluster job ID or rule-instance name")]
        job_id: String,
        #[arg(
            long,
            value_name = "DIR",
            help = "Run directory written by `run --profile` (default: .oxo-flow/runs/latest when it exists)"
        )]
        run_dir: Option<PathBuf>,
        #[arg(
            long,
            value_name = "QUEUE",
            help = "Location (gcp-batch) or availability zone (tencent-batch) that addresses the job; gcloud/tccli need it to resolve a bare job id"
        )]
        queue: Option<String>,
        #[arg(long, value_name = "N", help = "Print only the last N log lines")]
        tail: Option<usize>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ProvenanceAction {
    /// Verify output file checksums from a checkpoint or provenance file.
    Verify {
        #[arg(value_name = "CHECKPOINT_PATH", help = "Path to the checkpoint file")]
        checkpoint: PathBuf,
        #[arg(
            long = "ignore",
            value_name = "GLOB",
            help = "Exclude outputs matching this shell-style glob from verification (repeatable). \
                    Matched files are reported as ignored, not matched/mismatched; the recorded \
                    provenance itself is unchanged. `*` does not cross `/`; use `**` for \
                    recursive matches (e.g. --ignore 'qc/*.fastp.html')"
        )]
        ignore: Vec<String>,
    },
    /// Compare the recorded output checksums of two checkpoints.
    Diff {
        #[arg(value_name = "LEFT_CHECKPOINT", help = "Path to the left checkpoint")]
        left: PathBuf,
        #[arg(value_name = "RIGHT_CHECKPOINT", help = "Path to the right checkpoint")]
        right: PathBuf,
    },
    /// Emit a portable, optionally signed run attestation from a checkpoint.
    ///
    /// Binds the recorded workflow identity, include resolutions, resolved
    /// config, input/output checksums, environment identity and outcome into
    /// one canonical JSON document (`oxo-flow.attestation/v1`). Signing uses
    /// Ed25519 over the document without its `signature` field.
    Attest {
        #[arg(
            value_name = "CHECKPOINT",
            help = "Path to checkpoint.json (or a run workdir containing one)"
        )]
        checkpoint: PathBuf,
        #[arg(
            long,
            value_name = "FILE",
            help = "Path to Ed25519 signing key file (64 hex characters or 32 raw bytes); required with --sign"
        )]
        key: Option<PathBuf>,
        #[arg(long, help = "Sign the attestation (requires --key)")]
        sign: bool,
        #[arg(
            short = 'o',
            long,
            value_name = "FILE",
            help = "Write the document here"
        )]
        output: Option<PathBuf>,
    },
    /// Verify an attestation document's format and (when signed) signature.
    ///
    /// Exit codes: 0 valid or unsigned, 2 invalid signature, 3 key mismatch,
    /// 4 malformed/unreadable document.
    AttestVerify {
        #[arg(value_name = "FILE", help = "Attestation JSON file")]
        file: PathBuf,
        #[arg(
            long,
            value_name = "FILE",
            help = "Path to Ed25519 seed file the caller trusts; a different signer is a mismatch"
        )]
        key: Option<PathBuf>,
    },
    /// Export a run's checkpoint as a Workflow Run RO-Crate 0.6.
    ///
    /// Without -o, the `ro-crate-metadata.json` document is printed to
    /// stdout. With -o DIR, the crate directory is materialized: the
    /// metadata document plus the workflow file and every recorded
    /// input/output file that still exists. Every value is copied from the
    /// checkpoint's recorded evidence — nothing is measured or invented at
    /// export time (an unmeasured metric produces no property, never 0).
    ExportCrate {
        #[arg(
            value_name = "CHECKPOINT",
            help = "Path to checkpoint.json (or a run workdir containing one)"
        )]
        checkpoint: PathBuf,
        #[arg(
            long,
            value_name = "PROFILE",
            default_value = "workflow",
            help = "Crate profile: workflow (Workflow Run Crate) or provenance (adds per-rule step executions)"
        )]
        profile: String,
        #[arg(
            short = 'o',
            long,
            value_name = "DIR",
            help = "Materialize the crate here (metadata + data files); omit to print ro-crate-metadata.json on stdout"
        )]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum AuditAction {
    /// Verify an exported audit chain offline: every hash, link, head, and
    /// audit-row record is re-checked without touching a database.
    ///
    /// Exit codes: 0 valid, 2 invalid/tampered, 4 malformed or unreadable
    /// export.
    Verify {
        #[arg(
            value_name = "EXPORT",
            help = "Audit-chain JSON export from GET /api/audit/chain/export"
        )]
        export: PathBuf,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    cli_dispatch::run().await
}

#[cfg(test)]
mod tests {
    #[test]
    fn ai_max_retries_flag_enforces_the_documented_bound_on_every_command() {
        let accepted: &[&[&str]] = &[
            &["oxo-flow", "run", "--ai-max-retries", "100", "w.oxoflow"],
            &[
                "oxo-flow",
                "resume",
                "--ai-max-retries",
                "100",
                "checkpoint.json",
            ],
            &[
                "oxo-flow",
                "dry-run",
                "--ai-max-retries",
                "100",
                "w.oxoflow",
            ],
            &[
                "oxo-flow",
                "template",
                "--ai",
                "--ai-max-retries",
                "100",
                "x",
            ],
        ];
        for args in accepted {
            crate::cli_dispatch::parse_cli_with_stack(args)
                .unwrap_or_else(|e| panic!("{args:?} must accept the upper bound: {e}"));
        }

        let rejected: &[&[&str]] = &[
            &["oxo-flow", "run", "--ai-max-retries", "101", "w.oxoflow"],
            &[
                "oxo-flow",
                "resume",
                "--ai-max-retries",
                "101",
                "checkpoint.json",
            ],
            &[
                "oxo-flow",
                "dry-run",
                "--ai-max-retries",
                "101",
                "w.oxoflow",
            ],
            &[
                "oxo-flow",
                "template",
                "--ai",
                "--ai-max-retries",
                "101",
                "x",
            ],
            &["oxo-flow", "run", "--ai-max-retries=-1", "w.oxoflow"],
            &["oxo-flow", "run", "--ai-max-retries", "many", "w.oxoflow"],
        ];
        for args in rejected {
            let message = crate::cli_dispatch::parse_cli_with_stack(args)
                .expect_err("out-of-range or non-numeric retry budget must be rejected");
            assert!(
                message.contains("between 0 and 100"),
                "{args:?} rejection should name the bound: {message}"
            );
        }
    }
}
