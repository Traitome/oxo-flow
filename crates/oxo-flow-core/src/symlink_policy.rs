//! Symlink policy shared by archive extraction, output verification, and
//! validation/preflight diagnostics (issue #1621).
//!
//! The engine's surfaces deliberately differ on symlinks, and the difference
//! is easy to miss until a workflow moves between them:
//!
//! | Surface | Absolute target | Target containing `..` | Relative in-tree target |
//! |---|---|---|---|
//! | Local CLI / Slurm output verification | followed (`exists` / `metadata`) — passes | followed — passes | followed — passes |
//! | Bundle extraction / `oxo-flow pull` / Web remote result pull | rejected; the whole extraction fails | rejected; the whole extraction fails | extracted verbatim |
//! | Web file serving / directory zip | never followed | never followed | never followed (zip entries skipped) |
//!
//! "Relative in-tree" means a lexical target with no root/prefix component
//! and no `..` component (for example `refs/x -> data/x`). Archive link
//! validation is syntactic: a target through a pre-existing symlink could
//! still escape, which is why extraction destinations must be empty or
//! regular-file-only (see [`crate::archive::extract_tar_requiring`]).
//!
//! A fresh run cannot know that a rule will create a symlink before the rule
//! executes, so this module does not pretend to predict runtime-created
//! links. It classifies targets for the archive extractor, inspects declared
//! output paths that already exist on disk (validation / lint / dry-run
//! preflight), and supplies the one [`Diagnostic`] wording used when output
//! verification sees an escaping symlink at rule completion.

use crate::config::WorkflowConfig;
use crate::executor::checkpoint::expand_config_in_path;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// Stable warning code for an existing declared output symlink whose target
/// cannot cross the remote-transfer boundary.
pub const OUTPUT_SYMLINK_CODE: &str = "W046";

/// How a lexical symlink/hard-link target relates to the extraction root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkTargetClass {
    /// Relative target without a root/prefix or `..` component.
    RelativeInTree,
    /// Absolute target (root or prefix component).
    Absolute,
    /// Relative target containing a `..` component.
    ParentTraversal,
}

impl LinkTargetClass {
    /// Whether the archive extractor rejects this target. Relative in-tree
    /// targets remain accepted and are extracted verbatim.
    #[must_use]
    pub fn is_transfer_blocking(self) -> bool {
        matches!(self, Self::Absolute | Self::ParentTraversal)
    }

    /// Short human phrase naming the target shape.
    #[must_use]
    pub fn describe(self) -> &'static str {
        match self {
            Self::RelativeInTree => "relative in-tree",
            Self::Absolute => "absolute",
            Self::ParentTraversal => "'..' path",
        }
    }
}

/// Classify a link target with the same syntactic rules the archive
/// extractor enforces.
#[must_use]
pub fn classify_link_target(target: &Path) -> LinkTargetClass {
    if target.is_absolute()
        || target
            .components()
            .any(|c| matches!(c, Component::RootDir | Component::Prefix(_)))
    {
        return LinkTargetClass::Absolute;
    }
    if target.components().any(|c| c == Component::ParentDir) {
        return LinkTargetClass::ParentTraversal;
    }
    LinkTargetClass::RelativeInTree
}

/// One declared output that currently exists on disk as a symlink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputSymlinkFinding {
    /// Rule that declares the output.
    pub rule: String,
    /// Expanded declared output path (relative to the workdir where possible).
    pub path: String,
    /// Lexical link target as returned by `read_link`.
    pub target: PathBuf,
    /// Target classification under the archive/transfer policy.
    pub target_class: LinkTargetClass,
}

impl OutputSymlinkFinding {
    /// Whether the target is rejected by transferred-result extraction
    /// (absolute or containing `..`).
    #[must_use]
    pub fn transfer_blocking(&self) -> bool {
        self.target_class.is_transfer_blocking()
    }

    /// The shared `W046` diagnostic for this finding.
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        let target_desc = match self.target_class {
            LinkTargetClass::Absolute => format!("absolute target '{}'", self.target.display()),
            LinkTargetClass::ParentTraversal => {
                format!("target '{}' containing '..'", self.target.display())
            }
            LinkTargetClass::RelativeInTree => {
                format!("relative in-tree target '{}'", self.target.display())
            }
        };
        let what = match self.target_class {
            LinkTargetClass::Absolute => {
                "transferred result trees (bundle extraction and Web remote result pulls) reject \
                 absolute symlink targets and fail the whole extraction"
            }
            LinkTargetClass::ParentTraversal => {
                "transferred result trees (bundle extraction and Web remote result pulls) reject \
                 any '..' in symlink targets and fail the whole extraction"
            }
            LinkTargetClass::RelativeInTree => {
                "transferred result trees extract this relative in-tree target verbatim"
            }
        };
        Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "declared output '{}' of rule '{}' is a symlink with {target_desc} — local CLI \
                 and Slurm output verification follow symlinks and pass it only when the target \
                 exists (a dangling target fails verification as a missing declared output), but \
                 {what}, and Web file serving never follows symlinks (directory zips skip \
                 symlink entries)",
                self.path, self.rule
            ),
            rule: Some(self.rule.clone()),
            code: OUTPUT_SYMLINK_CODE.to_string(),
            suggestion: Some(
                "replace the symlink output with a regular file (copy or reflink the target); \
                 if only archive transfer matters, a relative in-tree symlink target with no '..' \
                 component is extracted verbatim (but is still not served by the Web API); see \
                 how-to/run-on-cluster.md (Symlink outputs policy)"
                    .to_string(),
            ),
            coercion_rule: None,
        }
    }
}

/// Lexically normalize `expanded` and require it to stay inside `workdir`
/// without traversing any symlink.
///
/// Returns `None` for absolute paths, any `..` component, an empty path, or a
/// path whose intermediate component is a symlink or not a real directory.
/// The final component is not `lstat`'ed here; the caller inspects it with
/// `symlink_metadata` (which does not follow a terminal symlink). All checks
/// happen BEFORE any filesystem access on the candidate path, so an output
/// path outside the sandboxed base can never probe host files or disclose a
/// link target (issue #1621 review).
fn contained_output_path(workdir: &Path, expanded: &str) -> Option<PathBuf> {
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for component in Path::new(expanded).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let mut current = workdir.to_path_buf();
    let last = parts.len() - 1;
    for (index, part) in parts.iter().enumerate() {
        current.push(part.as_os_str());
        if index == last {
            return Some(current);
        }
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return None,
            Ok(meta) if meta.is_dir() => {}
            _ => return None,
        }
    }
    None
}

/// Inspect a rule's concrete declared outputs and return every path that is
/// currently a symlink.
///
/// Paths that still contain wildcard placeholders after `{config.*}` and
/// instance-binding expansion are skipped: they cannot name a concrete file
/// here (the same contract as `validate_outputs`). `output_pattern` rules
/// declare no concrete outputs up front and are likewise not inspected.
/// Paths that are absolute, contain `..`, or whose intermediate components
/// are symlinks are skipped before any filesystem access (they cannot be
/// inspected without escaping the workdir/sandbox; other validation reports
/// them as E009/W017).
#[must_use]
pub fn inspect_declared_output_symlinks(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Vec<OutputSymlinkFinding> {
    let mut findings = Vec::new();
    // `to_vec` is key-sorted for map-form patterns, so diagnostics are
    // deterministic across runs (HashMap iteration order is not).
    for output in rule.output.to_vec() {
        let expanded = expand_config_in_path(&output, wildcard_values);
        if crate::wildcard::has_wildcards(&expanded) || expanded.contains('{') {
            continue;
        }
        let Some(path) = contained_output_path(workdir, &expanded) else {
            continue;
        };
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_symlink() {
            continue;
        }
        let Ok(target) = std::fs::read_link(&path) else {
            continue;
        };
        findings.push(OutputSymlinkFinding {
            rule: rule.name.clone(),
            path: expanded,
            target_class: classify_link_target(&target),
            target,
        });
    }
    findings
}

/// `W046` diagnostics for one rule's existing, transfer-blocking symlink
/// outputs under `base_dir`.
#[must_use]
pub fn rule_output_symlink_diagnostics(
    rule: &Rule,
    base_dir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Vec<Diagnostic> {
    if rule.scratch {
        // A scratch rule's relative outputs are anchored to its run-time
        // scratch directory, not the workflow base — unknown here.
        return Vec::new();
    }
    inspect_declared_output_symlinks(rule, base_dir, wildcard_values)
        .into_iter()
        .filter(OutputSymlinkFinding::transfer_blocking)
        .map(|finding| finding.diagnostic())
        .collect()
}

/// `W046` diagnostics for every rule whose declared output already exists as
/// an absolute/`..` symlink under `base_dir` (or `config.base_dir()`).
///
/// Inspection is honest about what is decidable: a fresh run's runtime-created
/// symlink does not exist yet and produces no warning; rule completion output
/// verification and the transfer boundary report it instead. Rules that
/// cannot run in this configuration (`when` false, empty scatter) are skipped,
/// matching the input-existence gate.
#[must_use]
pub fn output_symlink_diagnostics(
    config: &WorkflowConfig,
    base_dir: Option<&Path>,
) -> Vec<Diagnostic> {
    let Some(base_dir) = base_dir.or_else(|| config.base_dir()) else {
        return Vec::new();
    };
    let config_values = config.config_placeholder_values();
    let mut diagnostics = Vec::new();
    for rule in &config.rules {
        if config.scatter_fan_out_is_empty(rule)
            || config.when_condition_false_with_workdir(rule, &config_values, Some(base_dir))
        {
            continue;
        }
        diagnostics.extend(rule_output_symlink_diagnostics(
            rule,
            base_dir,
            &config_values,
        ));
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule_from(toml: &str, name: &str) -> Rule {
        let config = WorkflowConfig::parse(toml).expect("test TOML parses");
        config.get_rule(name).expect("rule exists").clone()
    }

    #[test]
    fn classify_link_target_matches_archive_policy() {
        assert_eq!(
            classify_link_target(Path::new("data/ref.fa")),
            LinkTargetClass::RelativeInTree
        );
        assert_eq!(
            classify_link_target(Path::new("./sub/link")),
            LinkTargetClass::RelativeInTree
        );
        assert_eq!(
            classify_link_target(Path::new("/data/ref.fa")),
            LinkTargetClass::Absolute
        );
        assert_eq!(
            classify_link_target(Path::new("../ref.fa")),
            LinkTargetClass::ParentTraversal
        );
        assert_eq!(
            classify_link_target(Path::new("refs/../data/ref.fa")),
            LinkTargetClass::ParentTraversal
        );
        // Absolute wins over `..`: both are rejected, but the reason named
        // is the absolute target (mirroring the extractor's check order).
        assert_eq!(
            classify_link_target(Path::new("/data/../ref.fa")),
            LinkTargetClass::Absolute
        );
    }

    #[cfg(unix)]
    #[test]
    fn inspect_declared_output_symlinks_classifies_every_existing_symlink() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("regular.txt"), b"ok").expect("write regular");
        symlink("regular.txt", dir.path().join("inside.txt")).expect("symlink in-tree");
        symlink("/data/genome/ref.fa", dir.path().join("abs.txt")).expect("symlink absolute");
        symlink("../outside.txt", dir.path().join("up.txt")).expect("symlink parent");

        let rule = rule_from(
            r#"
[workflow]
name = "t"
[[rules]]
name = "r"
output = ["abs.txt", "up.txt", "inside.txt", "regular.txt", "missing.txt"]
shell = "true"
"#,
            "r",
        );
        let findings = inspect_declared_output_symlinks(&rule, dir.path(), &HashMap::new());

        assert_eq!(
            findings.len(),
            3,
            "three symlinks, regular/missing ignored: {findings:?}"
        );
        let by_path = |path: &str| {
            findings
                .iter()
                .find(|f| f.path == path)
                .unwrap_or_else(|| panic!("missing finding for {path}"))
        };
        assert_eq!(by_path("abs.txt").target_class, LinkTargetClass::Absolute);
        assert_eq!(
            by_path("up.txt").target_class,
            LinkTargetClass::ParentTraversal
        );
        assert_eq!(
            by_path("inside.txt").target_class,
            LinkTargetClass::RelativeInTree
        );
        assert!(by_path("abs.txt").transfer_blocking());
        assert!(by_path("up.txt").transfer_blocking());
        assert!(
            !by_path("inside.txt").transfer_blocking(),
            "relative in-tree symlinks are accepted by archive extraction"
        );
    }

    #[cfg(unix)]
    #[test]
    fn output_symlink_diagnostics_emits_w046_with_policy_and_remediation() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("refs")).expect("mkdir");
        symlink("/data/genome/ref.fa", dir.path().join("refs/abs.fa")).expect("abs symlink");
        symlink("../outside.fa", dir.path().join("refs/up.fa")).expect("up symlink");
        symlink("regular.fa", dir.path().join("refs/inside.fa")).expect("inside symlink");
        std::fs::write(dir.path().join("refs/regular.fa"), b">x\n").expect("write regular");

        let config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
[[rules]]
name = "refs"
output = ["refs/abs.fa", "refs/up.fa", "refs/inside.fa", "refs/regular.fa"]
shell = "true"
"#,
        )
        .expect("parse");

        let diagnostics = output_symlink_diagnostics(&config, Some(dir.path()));
        assert_eq!(
            diagnostics.len(),
            2,
            "only absolute and '..' targets warn: {diagnostics:?}"
        );
        for d in &diagnostics {
            assert_eq!(d.code, OUTPUT_SYMLINK_CODE);
            assert_eq!(d.severity, Severity::Warning);
            assert_eq!(d.rule.as_deref(), Some("refs"));
            assert!(d.message.contains("Web remote result"), "{}", d.message);
            assert!(
                d.message.contains("never follows symlinks"),
                "{}",
                d.message
            );
            assert!(
                d.suggestion
                    .as_deref()
                    .is_some_and(|s| s.contains("regular file") && s.contains("relative in-tree")),
                "suggestion must be actionable: {d:?}"
            );
        }
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("refs/abs.fa")
                    && d.message.contains("/data/genome/ref.fa")),
            "absolute finding names the output and target: {diagnostics:?}"
        );
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("refs/up.fa") && d.message.contains("../outside.fa")),
            "parent-traversal finding names the output and target: {diagnostics:?}"
        );
        assert!(
            diagnostics
                .iter()
                .all(|d| !d.message.contains("refs/inside.fa")),
            "relative in-tree symlinks are not W046 findings: {diagnostics:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn output_symlink_diagnostics_skips_scratched_and_gated_rules() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        symlink("/abs/ref.fa", dir.path().join("a.fa")).expect("symlink a");
        symlink("/abs/ref.fa", dir.path().join("b.fa")).expect("symlink b");
        symlink("/abs/ref.fa", dir.path().join("c.fa")).expect("symlink c");

        let config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
[[rules]]
name = "scratch_rule"
scratch = true
output = ["a.fa"]
shell = "true"
[[rules]]
name = "gated_rule"
when = "false"
output = ["b.fa"]
shell = "true"
[[rules]]
name = "live_rule"
output = ["c.fa"]
shell = "true"
"#,
        )
        .expect("parse");

        let diagnostics = output_symlink_diagnostics(&config, Some(dir.path()));
        assert_eq!(
            diagnostics.len(),
            1,
            "only the live rule warns: {diagnostics:?}"
        );
        assert_eq!(diagnostics[0].rule.as_deref(), Some("live_rule"));
        assert!(
            output_symlink_diagnostics(&config, None).is_empty(),
            "no base directory means no existing-output inspection"
        );
    }

    #[cfg(unix)]
    #[test]
    fn lint_format_emits_w046_only_with_a_base_dir() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        symlink("/abs/ref.fa", dir.path().join("out.fa")).expect("symlink");
        let config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
description = "d"
author = "a"
[[rules]]
name = "r"
description = "d"
output = ["out.fa"]
log = "r.log"
shell = "true"
"#,
        )
        .expect("parse");

        let with_base = crate::format::lint_format(&config, Some(dir.path()));
        assert!(
            with_base.iter().any(|d| d.code == OUTPUT_SYMLINK_CODE),
            "lint must report W046 when the output exists as a symlink: {with_base:?}"
        );
        let without_base = crate::format::lint_format(&config, None);
        assert!(
            without_base.iter().all(|d| d.code != OUTPUT_SYMLINK_CODE),
            "lint without a workflow base dir cannot inspect outputs: {without_base:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn inspect_skips_outputs_outside_workdir_without_target_disclosure() {
        use std::os::unix::fs::symlink;

        let parent = tempfile::tempdir().expect("tempdir");
        let work = parent.path().join("work");
        std::fs::create_dir(&work).expect("mkdir work");
        let secret = parent.path().join("host-secret-target.txt");
        std::fs::write(&secret, b"HOST-SECRET-TARGET-MARKER").expect("write secret");
        // A symlink outside the workdir pointing at a host file.
        let outside_link = parent.path().join("outside-link");
        symlink(&secret, &outside_link).expect("symlink outside");
        // An intermediate symlink inside the workdir leading outside.
        let outside_dir = parent.path().join("outside-dir");
        std::fs::create_dir(&outside_dir).expect("mkdir outside");
        symlink(&secret, outside_dir.join("nested-link")).expect("symlink nested");
        symlink(&outside_dir, work.join("linkdir")).expect("symlink linkdir");

        let absolute = outside_link.to_string_lossy().into_owned();
        let rule = Rule {
            name: "r".to_string(),
            output: vec![
                absolute.clone(),
                "../outside-link".to_string(),
                "linkdir/nested-link".to_string(),
            ]
            .into(),
            shell: Some("true".to_string()),
            ..Default::default()
        };

        let findings = inspect_declared_output_symlinks(&rule, &work, &HashMap::new());
        assert!(
            findings.is_empty(),
            "out-of-root and intermediate-symlink outputs must not be inspected: {findings:?}"
        );

        // Same through the config-level preflight entry point (Web validate /
        // CLI validate path): no diagnostic and no host target disclosure.
        let escaped_absolute = absolute.replace('\\', "\\\\").replace('"', "\\\"");
        let toml = format!(
            r#"
[workflow]
name = "t"
[[rules]]
name = "r"
output = ["{escaped_absolute}", "../outside-link", "linkdir/nested-link"]
shell = "true"
"#
        );
        let config = WorkflowConfig::parse(&toml).expect("parse");
        let diagnostics = output_symlink_diagnostics(&config, Some(&work));
        assert!(
            diagnostics.is_empty(),
            "out-of-root outputs must not produce W046: {diagnostics:?}"
        );
        let rendered = format!("{diagnostics:?}");
        assert!(
            !rendered.contains("host-secret-target")
                && !rendered.contains(&secret.to_string_lossy().into_owned()),
            "diagnostics must not disclose a host symlink target: {rendered}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn diagnostic_mentions_dangling_target_semantics() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        symlink("/nonexistent/ref.fa", dir.path().join("out.fa")).expect("dangling symlink");
        let config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
[[rules]]
name = "r"
output = ["out.fa"]
shell = "true"
"#,
        )
        .expect("parse");
        let diagnostics = output_symlink_diagnostics(&config, Some(dir.path()));
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        let message = &diagnostics[0].message;
        assert!(
            message.contains("dangling target fails verification as a missing declared output"),
            "the warning must not claim a dangling symlink passes local verification: {message}"
        );
        assert!(
            message.contains("out.fa") && message.contains("/nonexistent/ref.fa"),
            "the warning must still name the output and target: {message}"
        );
    }
}
