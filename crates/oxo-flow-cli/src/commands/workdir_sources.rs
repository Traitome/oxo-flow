//! Workdir source linking — issue #837.
//!
//! In the two-directory usage mode (shared workflow repo + separate data
//! workdir) every rule executes with `CWD = workdir`, so a relative path a
//! rule reads — a declared input or a `python scripts/tool.py` interpreter
//! argument — resolves against the WORKDIR copy of the file, not the repo.
//! Historically operators hand-synced those copies; nothing verified them,
//! so a drifted script executed silently.
//!
//! The engine now closes that gap with ZERO content duplication: at run
//! start it materializes each referenced repo file inside the workdir as a
//! **symlink** into the repo. The repo stays the single source of truth and
//! the workdir accumulates no copied bytes. Pre-existing workdir files are
//! honored, never silently discarded:
//!
//! - absent in workdir → create a symlink to the repo file;
//! - already a symlink resolving to the same repo file → idempotent no-op;
//! - a regular file byte-identical to the repo file → converted to a symlink
//!   (the duplicate copy is removed — content is preserved in the repo);
//! - a regular file that DIFFERS → loud warning, the workdir copy wins for
//!   this run (it may be a deliberate per-cohort override) and the drift is
//!   impossible to miss.
//!
//! Two reference classes are linked, both read-by-contract so a write
//! through the link can never corrupt the repo from a rule side effect:
//! declared rule inputs (the DAG owns them) and interpreter script
//! arguments (`python scripts/x.py`) already recognized by the D001 deep
//! check. Any OTHER repo path a shell command mentions is reported as an
//! undeclared-reference note telling the operator to declare it as an input
//! — declaring is what makes it linked and tracked.
//!
//! A third class is invisible to shell-text analysis entirely: companion
//! index files that tools auto-derive from a declared file's path by
//! convention (`samtools faidx`/picard read `ref.fa.fai`/`ref.fa.dict`,
//! `bwa mem ref.fa` reads `ref.fa.amb/.ann/.bwt/.pac/.sa`, bgzip/tabix
//! read `.gzi`/`.tbi`, …). Those paths never appear in the shell text, so
//! after collecting the classes above the pass also links every such
//! SIDECAR that exists beside a linked repo file — unless the DAG itself
//! produces the sidecar (e.g. a dedicated `samtools faidx` indexing rule),
//! in which case it is a generated intermediate and the run builds it in
//! the workdir as usual.

use crate::commands::compute_sha256;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::deep_check::{interpreter_script_candidates, rendered_shell_text};
use oxo_flow_core::executor::checkpoint::{
    is_glob_pattern, is_valid_glob_pattern, rendered_input_patterns, resolve_pattern_files,
};
use oxo_flow_core::rule::Rule;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

/// Outcome of the linking pass, one entry per touched path (relative to the
/// workdir / repo root), in deterministic order.
#[derive(Debug, Default)]
pub(crate) struct SourceLinkReport {
    /// Repo files newly materialized in the workdir as symlinks.
    pub linked: Vec<String>,
    /// Subset of `linked` that are tool-convention index sidecars
    /// (`ref.fa.fai`, `ref.fa.bwt`, …) rather than declared repo files.
    pub sidecars: Vec<String>,
    /// Workdir copies that were byte-identical duplicates and became symlinks.
    pub converted: Vec<String>,
    /// Workdir copies that differ from the repo file — left in place, warned.
    pub conflicts: Vec<String>,
    /// Repo paths mentioned by shell commands but never declared as inputs.
    pub undeclared: Vec<String>,
    /// Per-path filesystem failures (the run continues without them).
    pub errors: Vec<String>,
    /// Why the pass did not run at all (single-directory mode etc.).
    pub skipped_note: Option<String>,
}

impl SourceLinkReport {
    /// True when the pass did nothing worth narrating.
    pub(crate) fn is_empty(&self) -> bool {
        self.linked.is_empty()
            && self.converted.is_empty()
            && self.conflicts.is_empty()
            && self.undeclared.is_empty()
            && self.errors.is_empty()
    }
}

/// Companion index suffixes that bioinformatics tools auto-derive from a
/// file's own path by convention — never spelled out in the shell text:
/// htslib/samtools/picard/GATK (`.fai`, `.dict`, bgzip/tabix/htsfile index
/// forms), bwa index (`ref.fa` → `.amb/.ann/.bwt/.pac/.sa`), minimap2
/// (`.mmi`). Only ever linked when the sidecar actually exists in the repo
/// beside a file that is being linked anyway, so there are no false
/// positives; tools with a bare-index-prefix convention (bowtie2 `-x
/// index`) declare their index files as inputs instead.
const SIDECAR_SUFFIXES: &[&str] = &[
    ".fai", ".dict", ".gzi", ".csi", ".crai", ".tbi", ".bai", ".amb", ".ann", ".bwt", ".pac",
    ".sa", ".mmi",
];

/// Whether the #837 workdir source-linking pass applies to a
/// workflow-directory / workdir pair.
enum SourceLinkingMode {
    Active,
    SingleDirectory,
    WorkdirInsideRepo,
}

/// Absolutize `path` lexically (`.` dropped, `..` popped) without requiring
/// it to exist, so relative and absolute spellings compare identically.
fn lexical_absolute(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
        }
    }
    normalized
}

/// Absolute containment path: resolve symlinks for the longest existing
/// prefix and append the not-yet-created tail lexically, so the same
/// comparison works for a fresh workdir and an existing one.
fn containment_path(path: &Path) -> PathBuf {
    let lexical = lexical_absolute(path);
    let mut existing = lexical.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return lexical;
        };
        tail.push(name.to_os_string());
        existing.pop();
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    resolved
}

/// Normalize a relative link target (`.` dropped) and reject any target
/// containing `..`, absolute paths, or root/prefix components.
///
/// Repo-relative input targets containing `..` are deliberately not linked:
/// the literal path is what rule shells and the missing-source gate resolve,
/// so normalizing (e.g. `sub/../data/S1.fq` -> `data/S1.fq`) would create a
/// link the run never reads; use the normalized path instead. Rejecting every
/// `..` also keeps symlinked-parent resolution identical to the kernel's
/// literal path semantics.
fn safe_relative_target(path: &Path) -> Option<String> {
    if path.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    Some(clean.to_string_lossy().replace('\\', "/"))
}

/// Whether every existing ancestor of `path` is a directory (following
/// symlinks; a dangling symlink or non-directory ancestor returns false).
/// Absent tail components are creatable and stop the walk.
fn ancestors_are_creatable_directories(path: &Path) -> bool {
    let mut current = PathBuf::new();
    for component in lexical_absolute(path).components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                current.push(component.as_os_str());
                continue;
            }
            Component::Normal(part) => current.push(part),
            Component::CurDir | Component::ParentDir => continue,
        }
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                let is_dir = if meta.file_type().is_symlink() {
                    std::fs::canonicalize(&current).is_ok_and(|target| target.is_dir())
                } else {
                    meta.is_dir()
                };
                if !is_dir {
                    return false;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        }
    }
    true
}

/// Whether `link_one` can materialize a link at relative target `rel` under
/// `workdir`: every existing ancestor down from `workdir` must be a real
/// directory (or a symlink resolving to one), and any absent tail can be
/// created. A dangling symlink or non-directory ancestor (for example
/// `workdir/data` is a file or dangling link) would make `create_dir_all`
/// fail, so the source view must not promise the link either.
fn workdir_parent_creatable(workdir: &Path, rel: &str) -> bool {
    if !ancestors_are_creatable_directories(workdir) {
        return false;
    }
    let check = |path: &Path| -> Option<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    Some(std::fs::canonicalize(path).is_ok_and(|target| target.is_dir()))
                } else {
                    Some(meta.is_dir())
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(false),
        }
    };
    if check(workdir) == Some(false) {
        return false;
    }
    let mut current = workdir.to_path_buf();
    if let Some(parent) = Path::new(rel).parent() {
        for component in parent.components() {
            let Component::Normal(part) = component else {
                return false;
            };
            current.push(part);
            match check(&current) {
                Some(true) => {}
                Some(false) => return false,
                None => return true,
            }
        }
    }
    true
}

fn source_linking_mode(workflow_dir: &Path, workdir: &Path) -> SourceLinkingMode {
    let repo = containment_path(workflow_dir);
    let workdir_path = containment_path(workdir);
    if repo == workdir_path {
        return SourceLinkingMode::SingleDirectory;
    }
    // A workdir NESTED inside the repo (example directories, docs) would
    // sprout symlinks inside the git tree — leave those runs alone. Compare
    // containment paths so relative/absolute and symlinked spellings agree.
    if workdir_path.starts_with(&repo) {
        return SourceLinkingMode::WorkdirInsideRepo;
    }
    SourceLinkingMode::Active
}

/// The workflow directory whose repository files a run will materialize into
/// `workdir` as symlinks, or `None` when relative paths already resolve
/// directly (single-directory mode) or linking is skipped because `workdir`
/// lives inside the workflow repository (#837).
///
/// Shared by sample readiness (issue #1644) and [`link_workflow_sources`] so
/// `--samples ready` judges external inputs against the same source view the
/// run will execute with. The containment comparison handles relative workdir
/// spellings and a not-yet-created workdir (nearest existing ancestor).
pub(crate) fn linked_source_dir<'a>(workflow_dir: &'a Path, workdir: &Path) -> Option<&'a Path> {
    match source_linking_mode(workflow_dir, workdir) {
        SourceLinkingMode::Active => Some(workflow_dir),
        SourceLinkingMode::SingleDirectory | SourceLinkingMode::WorkdirInsideRepo => None,
    }
}

/// Outputs the `[[references]]` machinery creates during the run — never
/// source-link targets (shared by the linker, the missing-source gate, and
/// the readiness source view).
pub(crate) fn reference_outputs(
    config: &WorkflowConfig,
    wildcard_values: &HashMap<String, String>,
) -> HashSet<String> {
    config
        .references
        .iter()
        .map(|r| {
            oxo_flow_core::executor::checkpoint::expand_config_in_path(&r.output, wildcard_values)
        })
        .collect()
}

/// Whether the #837 linking pass considers `rule` runnable under `config`:
/// the same rule stances as [`source_link_candidates`] and the missing-source
/// gate (non-optional, `when` not statically false, non-empty fan-out).
fn rule_source_linkable(
    rule: &Rule,
    config: &WorkflowConfig,
    wildcard_values: &HashMap<String, String>,
    when_base_dir: Option<&Path>,
    workdir: Option<&Path>,
) -> bool {
    !rule.optional.is_optional()
        && !config.when_condition_false_with_paths(rule, wildcard_values, when_base_dir, workdir)
        && !config.scatter_fan_out_is_empty(rule)
}

/// Config-expanded input patterns of `rule` that the #837 source-linking
/// pass may materialize from the workflow repository: the linker's
/// [`rendered_input_patterns`] skip classes (empty, `cleanup_chunks`,
/// `.oxo-flow/chunks`, ancient, remote, `expand_inputs_baked`) minus
/// `[[references]]` outputs. Producers are evaluated by the caller (the
/// linker has the DAG; readiness uses its expanded producer set).
fn linkable_input_patterns(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    reference_outputs: &HashSet<String>,
) -> Vec<String> {
    rendered_input_patterns(rule, wildcard_values)
        .into_iter()
        .filter(|pattern| !reference_outputs.contains(pattern))
        .collect()
}

/// The run's source view for declared inputs (issue #1644): the workdir
/// itself plus workflow-repo files the #837 source-linking pass will
/// actually materialize into it.
///
/// Shared by sample readiness and dry-run's per-rule input status so both
/// agree with `run` and the missing-source gate on every rule/input skip
/// class.
pub(crate) struct SourceView<'a> {
    pub(crate) config: &'a WorkflowConfig,
    pub(crate) workdir: &'a Path,
    pub(crate) linked_source_dir: Option<&'a Path>,
    pub(crate) wildcard_values: &'a HashMap<String, String>,
    pub(crate) reference_outputs: &'a HashSet<String>,
    /// Per-view directory/glob presence memo shared across rules (issue
    /// #1670).
    presence: std::cell::RefCell<oxo_flow_core::dag::InputPresenceCache>,
}

impl<'a> SourceView<'a> {
    /// Construct a source view; the per-view presence cache starts empty.
    pub(crate) fn new(
        config: &'a WorkflowConfig,
        workdir: &'a Path,
        linked_source_dir: Option<&'a Path>,
        wildcard_values: &'a HashMap<String, String>,
        reference_outputs: &'a HashSet<String>,
    ) -> Self {
        Self {
            config,
            workdir,
            linked_source_dir,
            wildcard_values,
            reference_outputs,
            presence: std::cell::RefCell::new(oxo_flow_core::dag::InputPresenceCache::default()),
        }
    }

    /// Whether `input` (a config-expanded input path of `rule`) is available
    /// to the run: present in the workdir, or a workflow-repo file the
    /// source-linking pass will materialize.
    ///
    /// Workdir entries follow the plain readiness view (`exists`, following
    /// symlinks; globs resolve their matches). The repo fallback applies only
    /// when linking is active for the rule and input: the rule is
    /// non-optional with a live `when` and non-empty fan-out, the input is
    /// not `cleanup_chunks`/chunks/remote/ancient/`expand_inputs_baked`, and
    /// it is not a `[[references]]` output. Repo targets must be safe
    /// relative paths whose canonical target stays under the workflow repo.
    /// A dangling workdir symlink that `link_one` leaves alone does not make
    /// a source available; a symlink resolving to an existing file does
    /// (the workdir existence check follows it, matching direct reads).
    pub(crate) fn input_available(&self, rule: &Rule, input: &str) -> bool {
        if input.is_empty() {
            return false;
        }
        let mut presence = self.presence.borrow_mut();
        match oxo_flow_core::dag::InputPathKind::of_with_config(rule, self.wildcard_values) {
            kind @ oxo_flow_core::dag::InputPathKind::Dir { .. } => {
                let dir = self.workdir.join(input);
                if kind
                    .dir_path_matches_cached(&dir, &mut presence)
                    .unwrap_or(false)
                {
                    return true;
                }
            }
            kind @ oxo_flow_core::dag::InputPathKind::Plain => {
                let direct = self.workdir.join(input);
                if input.ends_with('/') {
                    // A trailing-slash plain input is a literal directory even
                    // when its name contains glob metacharacters (`qc[1]/`):
                    // `resolve_pattern_files` skips trailing-slash patterns,
                    // which made readiness disagree with validate/run
                    // (issue #1668 eighth review).
                    if oxo_flow_core::dag::input_path_present_cached(
                        &kind,
                        input,
                        &direct,
                        &mut presence,
                    ) {
                        return true;
                    }
                } else if is_glob_pattern(input) {
                    if is_valid_glob_pattern(input)
                        && !resolve_pattern_files(input, self.workdir).is_empty()
                    {
                        return true;
                    }
                } else if oxo_flow_core::dag::input_path_present_cached(
                    &kind,
                    input,
                    &direct,
                    &mut presence,
                ) {
                    return true;
                }
            }
        }
        drop(presence);
        let Some(source_dir) = self.linked_source_dir else {
            return false;
        };
        let when_base_dir = self.config.base_dir().unwrap_or(self.workdir);
        if !rule_source_linkable(
            rule,
            self.config,
            self.wildcard_values,
            Some(when_base_dir),
            Some(self.workdir),
        ) {
            return false;
        }
        let patterns = linkable_input_patterns(rule, self.wildcard_values, self.reference_outputs);
        if !patterns.iter().any(|pattern| pattern == input) {
            return false;
        }
        let workdir_root = containment_path(self.workdir);
        for (rel, _target) in safe_repo_link_targets(input, source_dir) {
            let wd_path = self.workdir.join(&rel);
            if let Ok(meta) = std::fs::symlink_metadata(&wd_path)
                && meta.file_type().is_symlink()
                && !wd_path.exists()
            {
                continue;
            }
            let Some(parent) = wd_path.parent() else {
                continue;
            };
            if !containment_path(parent).starts_with(&workdir_root) {
                continue;
            }
            if !workdir_parent_creatable(self.workdir, &rel) {
                continue;
            }
            return true;
        }
        false
    }
}

/// Link every workflow-repo file that rules in `order` reference (declared
/// inputs without a producer + interpreter script paths + tool-convention
/// index sidecars) into `workdir` as symlinks. Returns an empty report for
/// the single-directory mode (`workdir == workflow_dir`), where paths
/// already resolve to the repo.
pub(crate) fn link_workflow_sources(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workflow_dir: &Path,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> SourceLinkReport {
    let mut report = SourceLinkReport::default();
    match source_linking_mode(workflow_dir, workdir) {
        SourceLinkingMode::SingleDirectory => {
            return report; // single-directory mode: paths already resolve to the repo
        }
        SourceLinkingMode::WorkdirInsideRepo => {
            report.skipped_note = Some(format!(
                "workdir {} is inside the workflow repo; source linking skipped",
                workdir.display()
            ));
            return report;
        }
        SourceLinkingMode::Active => {}
    }

    // Outputs the [[references]] machinery creates during the run — not
    // repo files, never link targets (mirrors the missing-source gate).
    let reference_outputs = reference_outputs(config, wildcard_values);

    let (linkable, sidecars, undeclared) = source_link_candidates(
        config,
        dag,
        order,
        workflow_dir,
        workdir,
        wildcard_values,
        &reference_outputs,
    );
    report.undeclared = undeclared;

    for rel in &linkable {
        match link_one(rel, workflow_dir, workdir) {
            Ok(outcome @ (LinkOutcome::Created | LinkOutcome::Converted)) => {
                if sidecars.contains(rel) {
                    report.sidecars.push(rel.clone());
                }
                if outcome == LinkOutcome::Created {
                    report.linked.push(rel.clone());
                } else {
                    report.converted.push(rel.clone());
                }
            }
            Ok(LinkOutcome::Idempotent | LinkOutcome::LeftAlone) => {}
            Ok(LinkOutcome::Conflict) => report.conflicts.push(rel.clone()),
            Err(e) => report.errors.push(format!("{}: {e}", rel)),
        }
    }
    report
}

/// Collect the paths to link: the linked-file set (repo-relative, sorted),
/// the tool-convention index sidecars among them, and the undeclared shell
/// references ("`path` (rule 'x')").
#[allow(clippy::type_complexity)]
fn source_link_candidates(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workflow_dir: &Path,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    reference_outputs: &HashSet<String>,
) -> (BTreeSet<String>, BTreeSet<String>, Vec<String>) {
    let mut linkable = BTreeSet::new();
    // Same rule stances as the missing-source gate: rules that cannot run
    // in this configuration contribute no requirements (issues #493/#616).
    let mut rules = Vec::new();
    for name in order {
        let Some(rule) = config.get_rule(name) else {
            continue;
        };
        if !rule_source_linkable(
            rule,
            config,
            wildcard_values,
            config.base_dir(),
            Some(workdir),
        ) {
            continue;
        }
        rules.push(rule);
    }

    for rule in &rules {
        let input_kind = oxo_flow_core::dag::InputPathKind::of_with_config(rule, wildcard_values);
        let patterns = linkable_input_patterns(rule, wildcard_values, reference_outputs);
        for pattern in patterns {
            if dag.input_has_producer(&pattern, input_kind.clone(), Some(rule.name.as_str())) {
                continue; // generated intermediate, owned by the DAG
            }
            for (rel, _) in safe_repo_link_targets(&pattern, workflow_dir) {
                linkable.insert(rel);
            }
        }
        // Interpreter script arguments (`python scripts/tool.py`) are
        // read-by-contract and already vetted by the D001 deep check.
        let shell = rendered_shell_text(rule, config);
        for token in interpreter_script_candidates(&shell) {
            if dag.input_has_producer(
                &token,
                oxo_flow_core::dag::InputPathKind::Plain,
                Some(rule.name.as_str()),
            ) || reference_outputs.contains(&token)
            {
                continue;
            }
            for (rel, _) in safe_repo_link_targets(&token, workflow_dir) {
                linkable.insert(rel);
            }
        }
    }

    // Tools that auto-derive companion indexes from a declared file's path
    // (`bwa mem ref.fa` reads `ref.fa.bwt`; `samtools faidx`-style `.fai`;
    // picard's `.dict`) never mention those paths in the shell text, so no
    // token analysis can see them. Link every sidecar that exists in the
    // repo beside a linked file — unless the DAG produces the sidecar
    // itself (e.g. a dedicated `samtools faidx` indexing rule), in which
    // case it is a generated intermediate like any other.
    let mut sidecars = BTreeSet::new();
    for rel in &linkable {
        for suffix in SIDECAR_SUFFIXES {
            let candidate = format!("{rel}{suffix}");
            if linkable.contains(&candidate)
                || sidecars.contains(&candidate)
                || dag.input_has_producer(
                    &candidate,
                    oxo_flow_core::dag::InputPathKind::Plain,
                    None,
                )
                || reference_outputs.contains(&candidate)
            {
                continue;
            }
            if !safe_repo_link_targets(&candidate, workflow_dir).is_empty() {
                sidecars.insert(candidate);
            }
        }
    }
    linkable.extend(sidecars.iter().cloned());

    // Everything else a shell command mentions as a repo path is reported,
    // not linked: with no input declaration there is no read contract, and
    // linking a path the command later writes would write through into the
    // repo.
    let mut undeclared = BTreeSet::new();
    for rule in &rules {
        let shell = rendered_shell_text(rule, config);
        for token in shell.split_whitespace() {
            let token = token.trim_matches(|c: char| {
                matches!(c, '\'' | '"' | ';' | '&' | ')' | ']')
                    || c.is_ascii_punctuation() && !matches!(c, '/' | '.' | '-' | '_' | '+')
            });
            if !is_path_like_token(token) {
                continue;
            }
            if linkable.contains(token)
                || reference_outputs.contains(token)
                || dag.input_has_producer(
                    token,
                    oxo_flow_core::dag::InputPathKind::Plain,
                    Some(rule.name.as_str()),
                )
            {
                continue;
            }
            if !safe_repo_link_targets(token, workflow_dir).is_empty() {
                undeclared.insert(format!("{} (rule '{}')", token, rule.name));
            }
        }
    }
    (linkable, sidecars, undeclared.into_iter().collect())
}

/// Path-like shell token worth checking against the repo: has a directory
/// component, no guard characters, no flags/placeholders (mirrors
/// `deep_check::is_script_candidate`'s conservatism).
fn is_path_like_token(token: &str) -> bool {
    token.len() > 1
        && token.contains('/')
        && !token.starts_with('-')
        && !token.contains([
            '{', '}', '$', '=', '`', '\'', '"', '(', ')', '?', ';', '|', '<', '>', '*',
        ])
        && !token.starts_with(".oxo-flow")
}

fn rel_under(file: &Path, workflow_dir: &Path) -> Option<String> {
    let relative = oxo_flow_core::strip_prefix_normalized(file, workflow_dir)?;
    safe_relative_target(&relative)
}

/// Repo-relative link targets `pattern` resolves to under `workflow_dir`.
/// The lexical relative target is normalized and must stay inside the
/// repository root (in-tree `..` normalized, escapes and absolute targets
/// rejected). Repo-child symlinks that resolve outside the repository are
/// allowed: operator-created links are a supported input feature. Shared by
/// candidate collection, the readiness source view, and sidecar/undeclared
/// checks.
fn safe_repo_link_targets(pattern: &str, workflow_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut targets = BTreeMap::new();
    for file in resolve_pattern_files(pattern, workflow_dir) {
        let Some(rel) = rel_under(&file, workflow_dir) else {
            continue;
        };
        let target = std::fs::canonicalize(&file).unwrap_or(file);
        targets.entry(rel).or_insert(target);
    }
    targets.into_iter().collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum LinkOutcome {
    Created,
    Converted,
    Idempotent,
    LeftAlone,
    Conflict,
}

/// Materialize one repo file at its relative path inside the workdir.
fn link_one(rel: &str, workflow_dir: &Path, workdir: &Path) -> anyhow::Result<LinkOutcome> {
    let Some(rel) = safe_relative_target(Path::new(rel)) else {
        anyhow::bail!("refusing source link target with escaping components: {rel}");
    };
    let rel = rel.as_str();
    let workdir_root = containment_path(workdir);
    let repo_path = workflow_dir.join(rel);
    if !repo_path.is_file() {
        return Ok(LinkOutcome::LeftAlone);
    }
    let repo_target = std::fs::canonicalize(&repo_path)?;
    let wd_path = workdir.join(rel);
    if let Some(parent) = wd_path.parent()
        && !containment_path(parent).starts_with(&workdir_root)
    {
        anyhow::bail!(
            "refusing source link for '{}': target directory is outside the workdir",
            wd_path.display()
        );
    }
    if !workdir_parent_creatable(workdir, rel) {
        anyhow::bail!(
            "refusing source link for '{}': a workdir parent is not a directory",
            wd_path.display()
        );
    }
    if wd_path.is_symlink() {
        // Idempotent when the link (whatever its textual form) resolves to
        // the same repo file; a link aimed elsewhere is operator state.
        if std::fs::canonicalize(&wd_path).is_ok_and(|resolved| resolved == repo_target) {
            return Ok(LinkOutcome::Idempotent);
        }
        return Ok(LinkOutcome::LeftAlone);
    }
    if wd_path.exists() {
        if wd_path.is_dir() {
            // Never displace an operator-owned directory.
            return Ok(LinkOutcome::LeftAlone);
        }
        // An identical regular file is a redundant duplicate (#837's exact
        // complaint) — replace it with the link its content already is.
        let identical = match (compute_sha256(&wd_path), compute_sha256(&repo_target)) {
            (Ok(wd_hash), Ok(repo_hash)) => wd_hash == repo_hash,
            _ => false,
        };
        if identical {
            std::fs::remove_file(&wd_path)?;
            make_symlink(&repo_target, &wd_path)?;
            return Ok(LinkOutcome::Converted);
        }
        // A diverging workdir copy may be a deliberate override: keep it
        // and let the caller warn — silent staleness was the #837 hazard.
        return Ok(LinkOutcome::Conflict);
    }
    make_symlink(&repo_target, &wd_path)?;
    Ok(LinkOutcome::Created)
}

fn make_symlink(repo_target: &Path, wd_path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = wd_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(repo_target, wd_path)?;
    }
    #[cfg(not(unix))]
    {
        std::fs::symlink(repo_target, wd_path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(content: &str) -> WorkflowConfig {
        WorkflowConfig::parse(content).expect("workflow parses")
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    const WF: &str = r#"
[workflow]
name = "t"
version = "1"

[config]
tools = "scripts"

[[rules]]
name = "report"
input = ["notes/source.txt"]
output = ["out.txt"]
shell = "python {config.tools}/tool.py --in notes/source.txt > out.txt"
"#;

    fn setup_repo(root: &Path) -> WorkflowConfig {
        write(&root.join("notes/source.txt"), "source-of-truth\n");
        write(&root.join("scripts/tool.py"), "print('hi')\n");
        parse(WF)
    }

    #[test]
    fn candidates_cover_declared_inputs_and_scripts() {
        let tmp = tempfile::tempdir().unwrap();
        let config = setup_repo(tmp.path());
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let (linkable, sidecars, undeclared) = source_link_candidates(
            &config,
            &dag,
            &order,
            tmp.path(),
            tmp.path(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert_eq!(
            linkable.into_iter().collect::<Vec<_>>(),
            vec!["notes/source.txt", "scripts/tool.py"]
        );
        assert!(sidecars.is_empty());
        // `--in notes/source.txt` is declared, so it is not an undeclared ref.
        assert!(undeclared.is_empty());
    }

    /// Issue #1671: `rel_under` must tolerate `./`-spelled bases (glob
    /// matches drop the leading `.`), while still rejecting `..` targets
    /// instead of normalizing them into a link the run never reads.
    #[test]
    fn rel_under_normalizes_dot_spellings_and_preserves_parent_segments() {
        assert_eq!(
            rel_under(Path::new("sub/data/a.txt"), Path::new("./sub")),
            Some("data/a.txt".to_string())
        );
        assert_eq!(
            rel_under(Path::new("./sub/data/a.txt"), Path::new("sub")),
            Some("data/a.txt".to_string())
        );
        assert_eq!(
            rel_under(Path::new("sub/data/a.txt"), Path::new("sub/.")),
            Some("data/a.txt".to_string())
        );
        assert_eq!(
            rel_under(Path::new("sub/../data/S1.fq"), Path::new("sub")),
            None
        );
    }

    #[test]
    fn undeclared_shell_reference_is_reported_not_linked() {
        let repo = tempfile::tempdir().unwrap();
        write(&repo.path().join("extra/pairs.tsv"), "pairs\n");
        write(&repo.path().join("notes/source.txt"), "source\n");
        write(&repo.path().join("scripts/tool.py"), "print('hi')\n");
        // `extra/pairs.tsv` is referenced by the shell but declared nowhere.
        let wf = WF.replace(
            "--in notes/source.txt > out.txt",
            "--in notes/source.txt --pairs extra/pairs.tsv > out.txt",
        );
        let config = parse(&wf);
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let (linkable, sidecars, undeclared) = source_link_candidates(
            &config,
            &dag,
            &order,
            repo.path(),
            repo.path(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert!(!linkable.contains("extra/pairs.tsv"));
        assert!(sidecars.is_empty());
        assert_eq!(undeclared, vec!["extra/pairs.tsv (rule 'report')"]);
    }

    #[test]
    fn tool_convention_index_sidecars_are_linked_without_declaration() {
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        // `reference/ref.fa` is the only declared input; the bwa/picard/
        // samtools companion indexes exist beside it but appear in no shell.
        write(&repo.path().join("reference/ref.fa"), "ACGT\n");
        write(&repo.path().join("reference/ref.fa.amb"), "amb\n");
        write(&repo.path().join("reference/ref.fa.bwt"), "bwt\n");
        write(&repo.path().join("reference/ref.fa.fai"), "fai\n");
        write(&repo.path().join("reference/ref.fa.dict"), "dict\n");
        write(&repo.path().join("scripts/tool.py"), "print('hi')\n");
        let wf = r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "align"
input = ["reference/ref.fa"]
output = ["out.txt"]
shell = "python3 scripts/tool.py --ref reference/ref.fa > out.txt"
"#;
        let config = parse(wf);
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &HashMap::new(),
        );
        // ref.fa itself + 4 sidecars + the interpreter script.
        assert_eq!(report.linked.len(), 6, "{report:?}");
        assert_eq!(
            report.sidecars,
            vec![
                "reference/ref.fa.amb",
                "reference/ref.fa.bwt",
                "reference/ref.fa.dict",
                "reference/ref.fa.fai",
            ],
            "{report:?}"
        );
        for rel in &report.sidecars {
            assert!(wd.path().join(rel).is_symlink(), "{rel} not linked");
        }
    }

    #[test]
    fn dag_produced_sidecar_stays_a_generated_intermediate() {
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        write(&repo.path().join("notes/source.txt"), "source\n");
        // The DAG builds `notes/source.txt.fai` itself — the linker must
        // not displace it with a repo-side link.
        write(&repo.path().join("notes/source.txt.fai"), "stale\n");
        let wf = r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "report"
input = ["notes/source.txt"]
output = ["out.txt"]
shell = "cat notes/source.txt > out.txt"

[[rules]]
name = "index"
input = ["notes/source.txt"]
output = ["notes/source.txt.fai"]
shell = "printf idx > notes/source.txt.fai"
"#;
        let config = parse(wf);
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &HashMap::new(),
        );
        assert_eq!(report.linked, vec!["notes/source.txt"], "{report:?}");
        assert!(report.sidecars.is_empty(), "{report:?}");
    }

    #[test]
    fn directory_input_produced_upstream_is_not_linked_as_repo_source() {
        // Issue #1633 review: shared directory-aware producer lookup applies
        // to source linking too. A directory input (`qc`) produced upstream
        // is a generated intermediate, not a repo source file to link even
        // when the repo happens to contain a file with that exact name.
        let repo = tempfile::tempdir().unwrap();
        write(&repo.path().join("qc"), "collision\n");
        let wf = r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "prep"
output = ["qc/a.txt"]
shell = "mkdir -p qc && touch qc/a.txt"

[[rules]]
name = "summary"
input = ["qc"]
output = ["out.txt"]
shell = "true"
"#;
        let config = parse(wf);
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let (linkable, sidecars, undeclared) = source_link_candidates(
            &config,
            &dag,
            &order,
            repo.path(),
            repo.path(),
            &HashMap::new(),
            &HashSet::new(),
        );
        assert!(
            !linkable.contains("qc"),
            "directory input produced upstream must not be linked as a source: {linkable:?}"
        );
        assert!(sidecars.is_empty(), "{sidecars:?}");
        assert!(undeclared.is_empty(), "{undeclared:?}");
    }

    #[test]
    fn linking_creates_symlinks_and_converts_identical_copies() {
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        let config = setup_repo(repo.path());
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();

        // Fresh workdir: both repo files appear as symlinks.
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &HashMap::new(),
        );
        assert_eq!(report.linked.len(), 2, "{report:?}");
        assert!(report.conflicts.is_empty() && report.errors.is_empty());
        assert!(wd.path().join("notes/source.txt").is_symlink());
        assert!(wd.path().join("scripts/tool.py").is_symlink());

        // Re-run is a no-op.
        let again = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &HashMap::new(),
        );
        assert!(again.is_empty(), "{again:?}");

        // A byte-identical duplicate becomes a symlink; content survives.
        std::fs::remove_file(wd.path().join("notes/source.txt")).unwrap();
        write(&wd.path().join("notes/source.txt"), "source-of-truth\n");
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &HashMap::new(),
        );
        assert_eq!(report.converted, vec!["notes/source.txt"], "{report:?}");
        assert_eq!(
            std::fs::read_to_string(wd.path().join("notes/source.txt")).unwrap(),
            "source-of-truth\n"
        );

        // A diverging copy is left in place and reported as a conflict.
        std::fs::remove_file(wd.path().join("scripts/tool.py")).unwrap();
        write(&wd.path().join("scripts/tool.py"), "print('local edit')\n");
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &HashMap::new(),
        );
        assert_eq!(report.conflicts, vec!["scripts/tool.py"], "{report:?}");
        assert_eq!(
            std::fs::read_to_string(wd.path().join("scripts/tool.py")).unwrap(),
            "print('local edit')\n"
        );
    }

    #[test]
    fn single_directory_mode_is_a_no_op() {
        let tmp = tempfile::tempdir().unwrap();
        let config = setup_repo(tmp.path());
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            tmp.path(),
            tmp.path(),
            &HashMap::new(),
        );
        assert!(report.is_empty());
    }

    #[test]
    fn workdir_inside_repo_is_skipped() {
        let repo = tempfile::tempdir().unwrap();
        let config = setup_repo(repo.path());
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let wd = repo.path().join("scratch-run");
        std::fs::create_dir_all(&wd).unwrap();
        let report =
            link_workflow_sources(&config, &dag, &order, repo.path(), &wd, &HashMap::new());
        assert!(report.skipped_note.is_some());
        assert!(report.linked.is_empty());
    }

    #[test]
    fn path_like_token_filter_rejects_flags_and_placeholders() {
        assert!(is_path_like_token("scripts/tool.py"));
        assert!(is_path_like_token("config/pairs.tsv"));
        assert!(!is_path_like_token("--output"));
        assert!(!is_path_like_token("{config.data_dir}"));
        assert!(!is_path_like_token("$HOME/data/x.tsv"));
        assert!(!is_path_like_token("KEY=value"));
        assert!(!is_path_like_token(".oxo-flow/state.json"));
        assert!(!is_path_like_token("python"));
    }

    fn view_available(
        config: &WorkflowConfig,
        workdir: &Path,
        linked: Option<&Path>,
        rule_name: &str,
        input: &str,
    ) -> bool {
        let wildcard_values = config.config_placeholder_values();
        let reference_outputs = reference_outputs(config, &wildcard_values);
        let view = SourceView::new(
            config,
            workdir,
            linked,
            &wildcard_values,
            &reference_outputs,
        );
        let rule = config.get_rule(rule_name).expect("rule exists");
        view.input_available(rule, input)
    }

    #[test]
    fn linked_source_dir_matches_the_linking_gate() {
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        assert_eq!(linked_source_dir(repo.path(), wd.path()), Some(repo.path()));
        // Single-directory mode and a workdir inside the repo skip linking.
        assert_eq!(linked_source_dir(repo.path(), repo.path()), None);
        let nested = repo.path().join("scratch");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(linked_source_dir(repo.path(), &nested), None);
    }

    #[test]
    fn relative_workdir_containment_matches_the_absolute_spelling() {
        // Issue #1644 review: run passes a normalized absolute workflow dir
        // and the raw relative --workdir; `repo/scratch` must still be seen
        // as inside the repo (and a not-yet-created workdir too).
        let cwd = std::env::current_dir().unwrap();
        let repo_rel = Path::new("target/oxo-flow-wt-rel-gate-repo");
        let repo_abs = cwd.join(repo_rel);
        let nested_rel = repo_rel.join("scratch");
        let nested_abs = repo_abs.join("scratch");

        assert_eq!(linked_source_dir(&repo_abs, &nested_rel), None);
        assert_eq!(linked_source_dir(&repo_abs, &nested_abs), None);
        assert_eq!(linked_source_dir(repo_rel, &nested_rel), None);
        assert_eq!(
            linked_source_dir(&repo_abs, Path::new("target/oxo-flow-wt-rel-gate-outside")),
            Some(repo_abs.as_path())
        );
    }

    #[test]
    fn input_available_models_the_run_source_view() {
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        write(&repo.path().join("data/S1.fq"), "reads\n");
        let config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "use"
input = ["data/S1.fq"]
output = ["out.txt"]
shell = "cat data/S1.fq > out.txt"
"#,
        );
        let linked = linked_source_dir(repo.path(), wd.path());

        // Present in the workflow repo and linking is active: available.
        assert!(view_available(
            &config,
            wd.path(),
            linked,
            "use",
            "data/S1.fq"
        ));
        // No fallback when linking is inactive (single-directory / nested).
        assert!(!view_available(
            &config,
            wd.path(),
            None,
            "use",
            "data/S1.fq"
        ));
        // Absent from both views: genuinely unavailable.
        assert!(!view_available(
            &config,
            wd.path(),
            linked,
            "use",
            "data/S2.fq"
        ));

        // Workdir copy always wins, even with linking inactive.
        write(&wd.path().join("data/S1.fq"), "local\n");
        assert!(view_available(
            &config,
            wd.path(),
            None,
            "use",
            "data/S1.fq"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn input_available_ignores_dangling_workdir_symlink_like_link_one() {
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        write(&repo.path().join("data/S1.fq"), "reads\n");
        std::fs::create_dir_all(wd.path().join("data")).unwrap();
        // link_one leaves a dangling workdir symlink alone, so the run still
        // cannot read the repo file through it — readiness must not either.
        std::os::unix::fs::symlink(
            wd.path().join("data/missing-target"),
            wd.path().join("data/S1.fq"),
        )
        .unwrap();
        let config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "use"
input = ["data/S1.fq"]
output = ["out.txt"]
shell = "cat data/S1.fq > out.txt"
"#,
        );
        let linked = linked_source_dir(repo.path(), wd.path());
        assert!(!view_available(
            &config,
            wd.path(),
            linked,
            "use",
            "data/S1.fq"
        ));
    }

    #[test]
    fn source_view_skips_linker_excluded_input_classes() {
        // Issue #1644 review: ancient, baked, chunk, cleanup, and reference
        // inputs are never linked, so the repo copies must not make them
        // appear available in a fresh workdir.
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        for rel in [
            "ref/old.fa",
            "data/baked.fq",
            ".oxo-flow/chunks/x.bam",
            "data/cleanup.txt",
            "ref/index.fai",
        ] {
            write(&repo.path().join(rel), "src\n");
        }
        let mut config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[references]]
name = "idx"
source = "ref/old.fa"
output = "ref/index.fai"
build = "touch ref/index.fai"

[[rules]]
name = "ancient"
ancient = ["ref/old.fa"]
input = ["ref/old.fa", "data/baked.fq", ".oxo-flow/chunks/x.bam", "ref/index.fai"]
output = ["out.txt"]
shell = "cat ref/old.fa > out.txt"

[[rules]]
name = "cleanup"
input = ["data/cleanup.txt"]
output = ["clean.txt"]
shell = "cp data/cleanup.txt clean.txt"
"#,
        );
        let ancient_idx = config
            .rules
            .iter()
            .position(|r| r.name == "ancient")
            .unwrap();
        config.rules[ancient_idx]
            .expand_inputs_baked
            .insert("data/baked.fq".to_string());
        let cleanup_idx = config
            .rules
            .iter()
            .position(|r| r.name == "cleanup")
            .unwrap();
        config.rules[cleanup_idx].cleanup_chunks = true;

        let linked = linked_source_dir(repo.path(), wd.path());
        for input in [
            "ref/old.fa",
            "data/baked.fq",
            ".oxo-flow/chunks/x.bam",
            "ref/index.fai",
        ] {
            assert!(
                !view_available(&config, wd.path(), linked, "ancient", input),
                "skipped input class must not be repo-backed: {input}"
            );
        }
        assert!(!view_available(
            &config,
            wd.path(),
            linked,
            "cleanup",
            "data/cleanup.txt"
        ));

        // The linker agrees: nothing in these classes is materialized.
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &config.config_placeholder_values(),
        );
        assert!(report.linked.is_empty(), "{report:?}");
    }

    #[test]
    fn source_linking_rejects_parent_dir_escapes() {
        // Issue #1644 review: `../repo/...` targets must never be deleted or
        // turned into self-referential symlinks; containment is enforced in
        // candidate collection, link_one, and the readiness source view.
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let outside = root.path().join("outside");
        let wd = root.path().join("work/deep");
        write(&repo.join("data/S1.fq"), "repo\n");
        write(&outside.join("secret.fq"), "secret\n");
        std::fs::create_dir_all(&wd).unwrap();
        let config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "escape"
input = ["../repo/data/S1.fq", "../outside/secret.fq"]
output = ["out.txt"]
shell = "cat ../repo/data/S1.fq > out.txt"
"#,
        );
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(&config, &dag, &order, &repo, &wd, &HashMap::new());
        assert!(report.linked.is_empty(), "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(
            std::fs::symlink_metadata(repo.join("data/S1.fq"))
                .unwrap()
                .file_type()
                .is_file(),
            "repo source must stay a regular file"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("data/S1.fq")).unwrap(),
            "repo\n"
        );

        let linked = linked_source_dir(&repo, &wd);
        assert!(!view_available(
            &config,
            &wd,
            linked,
            "escape",
            "../repo/data/S1.fq"
        ));
        assert!(!view_available(
            &config,
            &wd,
            linked,
            "escape",
            "../outside/secret.fq"
        ));

        let err = link_one("../repo/data/S1.fq", &repo, &wd).unwrap_err();
        assert!(err.to_string().contains("escaping"), "{err}");
        assert!(
            std::fs::symlink_metadata(repo.join("data/S1.fq"))
                .unwrap()
                .file_type()
                .is_file()
        );
    }

    #[cfg(unix)]
    #[test]
    fn repo_child_symlink_to_external_file_is_linked_and_available() {
        // Issue #1644 re-review: an operator-created repo symlink pointing
        // outside the repository is a supported input feature and must still
        // be materialized into the workdir (not rejected by containment).
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let outside = root.path().join("outside");
        let wd = root.path().join("work");
        write(&repo.join("data/S1.fq"), "repo\n");
        write(&outside.join("secret.fq"), "secret\n");
        std::fs::create_dir_all(&wd).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.fq"), repo.join("data/ref.fq")).unwrap();
        let config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "use"
input = ["data/ref.fq"]
output = ["out.txt"]
shell = "cat data/ref.fq > out.txt"
"#,
        );
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(&config, &dag, &order, &repo, &wd, &HashMap::new());
        assert_eq!(report.linked, vec!["data/ref.fq"], "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(
            std::fs::read_to_string(wd.join("data/ref.fq")).unwrap(),
            "secret\n",
            "the workdir link must resolve through the repo symlink to its target"
        );
        let linked = linked_source_dir(&repo, &wd);
        assert!(view_available(&config, &wd, linked, "use", "data/ref.fq"));
    }

    #[test]
    fn in_tree_parent_dir_input_is_rejected_not_normalized() {
        // Issue #1644 re-review: any repo-relative target containing `..` is
        // rejected (not normalized) so readiness/linking never disagree with
        // the literal path shells and the missing-source gate resolve.
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let wd = root.path().join("work");
        write(&repo.join("data/S1.fq"), "reads\n");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::create_dir_all(&wd).unwrap();
        let config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "use"
input = ["sub/../data/S1.fq"]
output = ["out.txt"]
shell = "cat sub/../data/S1.fq > out.txt"
"#,
        );
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(&config, &dag, &order, &repo, &wd, &HashMap::new());
        assert!(report.linked.is_empty(), "{report:?}");
        assert!(report.errors.is_empty(), "{report:?}");
        let linked = linked_source_dir(&repo, &wd);
        assert!(!view_available(
            &config,
            &wd,
            linked,
            "use",
            "sub/../data/S1.fq"
        ));
    }

    #[test]
    fn source_view_rejects_non_directory_workdir_ancestor() {
        // Issue #1644 re-review: link_one cannot create a link under a
        // non-directory workdir ancestor, so readiness must not promise it.
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        write(&repo.path().join("data/S1.fq"), "reads\n");
        write(&wd.path().join("data"), "not a directory\n");
        let config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "use"
input = ["data/S1.fq"]
output = ["out.txt"]
shell = "cat data/S1.fq > out.txt"
"#,
        );
        let linked = linked_source_dir(repo.path(), wd.path());
        assert!(!view_available(
            &config,
            wd.path(),
            linked,
            "use",
            "data/S1.fq"
        ));
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &HashMap::new(),
        );
        assert!(report.linked.is_empty(), "{report:?}");
        assert!(!report.errors.is_empty(), "{report:?}");
    }

    #[cfg(unix)]
    #[test]
    fn source_view_rejects_dangling_workdir_ancestor() {
        let repo = tempfile::tempdir().unwrap();
        let wd = tempfile::tempdir().unwrap();
        write(&repo.path().join("data/S1.fq"), "reads\n");
        std::os::unix::fs::symlink(wd.path().join("missing-dir"), wd.path().join("data")).unwrap();
        let config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "use"
input = ["data/S1.fq"]
output = ["out.txt"]
shell = "cat data/S1.fq > out.txt"
"#,
        );
        let linked = linked_source_dir(repo.path(), wd.path());
        assert!(!view_available(
            &config,
            wd.path(),
            linked,
            "use",
            "data/S1.fq"
        ));
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(
            &config,
            &dag,
            &order,
            repo.path(),
            wd.path(),
            &HashMap::new(),
        );
        assert!(report.linked.is_empty(), "{report:?}");
        assert!(!report.errors.is_empty(), "{report:?}");
    }
    #[cfg(unix)]
    #[test]
    fn source_view_rejects_dangling_higher_workdir_ancestor() {
        // A dangling symlink above a not-yet-created workdir must be caught
        // too (create_dir_all would fail there).
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        write(&repo.join("data/S1.fq"), "reads\n");
        std::os::unix::fs::symlink(root.path().join("missing"), root.path().join("link")).unwrap();
        let wd = root.path().join("link/work");
        let config = parse(
            r#"
[workflow]
name = "t"
version = "1"

[[rules]]
name = "use"
input = ["data/S1.fq"]
output = ["out.txt"]
shell = "cat data/S1.fq > out.txt"
"#,
        );
        let linked = linked_source_dir(&repo, &wd);
        assert!(!view_available(&config, &wd, linked, "use", "data/S1.fq"));
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let report = link_workflow_sources(&config, &dag, &order, &repo, &wd, &HashMap::new());
        assert!(report.linked.is_empty(), "{report:?}");
        assert!(!report.errors.is_empty(), "{report:?}");
    }
}
