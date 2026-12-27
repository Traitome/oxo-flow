use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::executor::checkpoint::ClusterImageRecord;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// One verified file's outcome, machine-readable for `--json`.
#[derive(Debug, Serialize)]
struct VerifyEntry {
    file: String,
    /// `matched`, `mismatched`, `missing`, or `cleaned`.
    status: &'static str,
    /// The checksum recorded in the checkpoint at run time.
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<String>,
    /// The checksum recomputed from disk (absent for missing files).
    #[serde(skip_serializing_if = "Option::is_none")]
    actual: Option<String>,
    /// Free-form detail (e.g. a checksum computation error).
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

impl VerifyEntry {
    fn matched(file: &str, expected: &str, actual: &str) -> Self {
        Self {
            file: file.to_string(),
            status: "matched",
            expected: Some(expected.to_string()),
            actual: Some(actual.to_string()),
            note: None,
        }
    }
    fn mismatched(file: &str, expected: &str, actual: &str) -> Self {
        Self {
            file: file.to_string(),
            status: "mismatched",
            expected: Some(expected.to_string()),
            actual: Some(actual.to_string()),
            note: None,
        }
    }
    fn error(file: &str, expected: &str, note: &str) -> Self {
        Self {
            file: file.to_string(),
            status: "mismatched",
            expected: Some(expected.to_string()),
            actual: None,
            note: Some(note.to_string()),
        }
    }
    fn missing(file: &str, expected: &str) -> Self {
        Self {
            file: file.to_string(),
            status: "missing",
            expected: Some(expected.to_string()),
            actual: None,
            note: None,
        }
    }
    fn cleaned(file: &str, expected: &str) -> Self {
        Self {
            file: file.to_string(),
            status: "cleaned",
            expected: Some(expected.to_string()),
            actual: None,
            note: None,
        }
    }
}

/// Outcome of re-hashing the workflow file named in the checkpoint against
/// the recorded `workflow_content_hash` (issue #1350: the digest was
/// recorded but never verified). Machine-readable for `--json`.
#[derive(Debug, Serialize)]
struct WorkflowContentCheck {
    /// `matched` (file re-hashes to the recorded digest), `changed` (the
    /// file's bytes moved since the run — a verification finding), or
    /// `unverifiable` (the file is missing/unreadable at its recorded path,
    /// e.g. a relocated checkpoint — reported, not failed).
    status: &'static str,
    /// The digest recorded at run start.
    recorded: String,
    /// The digest recomputed from disk (absent for unverifiable files).
    #[serde(skip_serializing_if = "Option::is_none")]
    actual: Option<String>,
}

impl WorkflowContentCheck {
    fn changed(recorded: &str, actual: &str) -> Self {
        Self {
            status: "changed",
            recorded: recorded.to_string(),
            actual: Some(actual.to_string()),
        }
    }
}

/// Parse the checkpoint's `cluster_images` map (issue #1388). An absent or
/// malformed map is empty — checksum verification is unaffected either way.
fn parse_cluster_images(checkpoint: &serde_json::Value) -> BTreeMap<String, ClusterImageRecord> {
    checkpoint
        .get("cluster_images")
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

/// Re-hash the workflow file the checkpoint names and compare it with the
/// recorded content digest (issue #1350). `None` when the checkpoint
/// records no digest (legacy checkpoints, or the best-effort read failed at
/// run start) — nothing to check.
///
/// The RESOLVED fingerprint (`workflow_resolved_hash`) is deliberately NOT
/// re-derived here: reproducing it needs the full invocation context (the
/// exact `--arg` overrides, profile, and sample selection), which a
/// checkpoint alone cannot supply. It is a run-to-run identity label, and
/// the docs say so; the RAW bytes digest is the claim verify re-checks.
fn check_workflow_content(checkpoint: &serde_json::Value) -> Option<WorkflowContentCheck> {
    let recorded = checkpoint
        .get("workflow_content_hash")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;
    let workflow_path = checkpoint
        .get("workflow_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)?;
    match oxo_flow_core::executor::checkpoint::compute_file_checksum(&workflow_path) {
        Ok(actual) if actual == recorded => Some(WorkflowContentCheck {
            status: "matched",
            recorded: recorded.to_string(),
            actual: Some(actual),
        }),
        Ok(actual) => Some(WorkflowContentCheck::changed(recorded, &actual)),
        Err(_) => Some(WorkflowContentCheck {
            status: "unverifiable",
            recorded: recorded.to_string(),
            actual: None,
        }),
    }
}

/// Add the workflow-lock digest to a `provenance verify --json` document
/// only when the checkpoint recorded one (issue #1399). A legacy checkpoint
/// has no `lock_digest` field, so its document keeps exactly the keys it had
/// before — the key is absent, never `null`.
fn with_lock_digest(
    mut output: serde_json::Value,
    checkpoint: &serde_json::Value,
) -> serde_json::Value {
    if let Some(digest) = checkpoint
        .get("lock_digest")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        && let Some(verify) = output.get_mut("verify").and_then(|v| v.as_object_mut())
    {
        verify.insert(
            "lock_digest".to_string(),
            serde_json::Value::String(digest.to_string()),
        );
    }
    output
}

/// Add the schema-additive `ignored` / `ignored_files` pair to a
/// `provenance verify --json` document when the caller supplied `--ignore`
/// (issue #1463 F3, issue #1745). A verify without the flag keeps its exact
/// prior bytes. Applied on every JSON emission path — the normal path with
/// the computed exclusions, and both no-checksum fallbacks with `0` / `[]`.
fn with_ignored_outputs(
    mut output: serde_json::Value,
    supplied: bool,
    ignored_files: &[String],
) -> serde_json::Value {
    if !supplied {
        return output;
    }
    if let Some(verify) = output.get_mut("verify").and_then(|v| v.as_object_mut()) {
        verify.insert(
            "ignored".to_string(),
            serde_json::json!(ignored_files.len()),
        );
        verify.insert(
            "ignored_files".to_string(),
            serde_json::json!(ignored_files),
        );
    }
    output
}

/// Pure classification of recorded checksums against disk (unit-testable).
///
/// `cleaned` entries are outputs the engine deleted by design at the end
/// of a successful run (transform chunk intermediates, `cleanup = true`,
/// issue #315 F2) — reported as cleaned regardless of on-disk presence.
/// Returns `(matched, mismatched, missing, cleaned, entries)` in a
/// deterministic order: sorted `stored` files, then sorted `cleaned` files.
fn verify_files(
    stored: &HashMap<String, String>,
    cleaned: &HashMap<String, String>,
    workdir: &Path,
) -> (usize, usize, usize, usize, Vec<VerifyEntry>) {
    let mut matched = 0usize;
    let mut mismatched = 0usize;
    let mut missing = 0usize;
    let mut cleaned_count = 0usize;
    let mut entries: Vec<VerifyEntry> = Vec::new();

    // Deterministic order: HashMap iteration is arbitrary, and both the
    // human report and the JSON entries must be byte-stable (the same
    // convention report sections follow, issue #83 P1-4).
    let mut files_to_check: Vec<&String> = stored.keys().collect();
    files_to_check.sort_unstable();

    for file in files_to_check {
        let expected = &stored[file];
        let full_path = workdir.join(file);

        if !full_path.exists() {
            entries.push(VerifyEntry::missing(file, expected));
            missing += 1;
            continue;
        }

        // E6 (issue #1013): the record declares its algorithm as a prefix
        // ("sha256:<hex>" / "md5:<hex>") — recompute with the SAME
        // algorithm. An unknown prefix is reported honestly as an error
        // rather than silently re-hashed with sha256.
        let verification =
            match oxo_flow_core::executor::checkpoint::OutputChecksumAlgorithm::from_recorded_prefix(
                expected,
            ) {
                Some(algorithm) => oxo_flow_core::executor::checkpoint::hash_file_with_algorithm(
                    &full_path, algorithm,
                ),
                None => Err(oxo_flow_core::OxoFlowError::Validation {
                    rule: None,
                    message: format!("unknown checksum algorithm prefix in record '{expected}'"),
                    suggestion: None,
                }),
            };
        match verification {
            Ok(actual) if actual == *expected => {
                entries.push(VerifyEntry::matched(file, expected, &actual));
                matched += 1;
            }
            Ok(actual) => {
                entries.push(VerifyEntry::mismatched(file, expected, &actual));
                mismatched += 1;
            }
            Err(e) => {
                entries.push(VerifyEntry::error(file, expected, &e.to_string()));
                mismatched += 1;
            }
        }
    }

    let mut cleaned_files: Vec<&String> = cleaned.keys().collect();
    cleaned_files.sort_unstable();
    for file in cleaned_files {
        entries.push(VerifyEntry::cleaned(file, &cleaned[file]));
        cleaned_count += 1;
    }

    (matched, mismatched, missing, cleaned_count, entries)
}

/// One artifact's two-checkpoint hash-agreement outcome, machine-readable
/// for `--json`.
#[derive(Debug, Serialize)]
struct DiffEntry {
    artifact: String,
    /// `matched`, `differing`, `only_left`, or `only_right`.
    status: &'static str,
    /// The checksum recorded in the LEFT checkpoint (absent when `only_right`).
    #[serde(skip_serializing_if = "Option::is_none")]
    left: Option<String>,
    /// The checksum recorded in the RIGHT checkpoint (absent when `only_left`).
    #[serde(skip_serializing_if = "Option::is_none")]
    right: Option<String>,
}

/// Deterministic partition of two recorded-checksum maps.
///
/// Keys are the sorted union of both maps, so the report is byte-stable
/// (the same order-independent convention the recorded checksum maps follow,
/// issue #528). `matched` counts artifacts present in both with equal
/// checksums; `differing` present in both with unequal checksums;
/// `only_left` / `only_right` present on one side only.
#[derive(Debug, Default, Serialize)]
struct DiffSummary {
    matched: usize,
    differing: usize,
    only_left: usize,
    only_right: usize,
    entries: Vec<DiffEntry>,
}

impl DiffSummary {
    /// Nonzero (a divergence) when any artifact differs or is missing on one
    /// side — the exit-code contract of `provenance diff`.
    fn has_divergence(&self) -> bool {
        self.differing > 0 || self.only_left > 0 || self.only_right > 0
    }
}

/// Partition two merged recorded-checksum maps into agreement classes
/// (unit-testable).
fn diff_recorded_checksums(
    left: &BTreeMap<String, String>,
    right: &BTreeMap<String, String>,
) -> DiffSummary {
    let mut keys: BTreeSet<&String> = BTreeSet::new();
    keys.extend(left.keys());
    keys.extend(right.keys());

    let mut summary = DiffSummary::default();
    for key in keys {
        match (left.get(key), right.get(key)) {
            (Some(l), Some(r)) if l == r => {
                summary.matched += 1;
                summary.entries.push(DiffEntry {
                    artifact: key.clone(),
                    status: "matched",
                    left: Some(l.clone()),
                    right: Some(r.clone()),
                });
            }
            (Some(l), Some(r)) => {
                summary.differing += 1;
                summary.entries.push(DiffEntry {
                    artifact: key.clone(),
                    status: "differing",
                    left: Some(l.clone()),
                    right: Some(r.clone()),
                });
            }
            (Some(l), None) => {
                summary.only_left += 1;
                summary.entries.push(DiffEntry {
                    artifact: key.clone(),
                    status: "only_left",
                    left: Some(l.clone()),
                    right: None,
                });
            }
            (None, Some(r)) => {
                summary.only_right += 1;
                summary.entries.push(DiffEntry {
                    artifact: key.clone(),
                    status: "only_right",
                    left: None,
                    right: Some(r.clone()),
                });
            }
            (None, None) => unreachable!("key came from at least one map"),
        }
    }
    summary
}

/// Parse a `<key>: {path: checksum}` object into a key-ordered map.
///
/// A missing key yields an empty map (a checkpoint with no recorded checksums
/// is legitimate); a present-but-non-object value is a hard, named error
/// (same stance as `provenance verify`), never a silent empty map — coercing
/// `"checksums": "x"` to `{}` would report FALSE agreement (exit 0) between
/// two checkpoints whose hashes were never actually read. A non-string value
/// inside the object is likewise a hard error rather than being coerced to
/// `""`, which would falsify the audit trail without a diagnostic.
fn parse_checksum_map(
    checkpoint: &serde_json::Value,
    key: &str,
) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    let Some(value) = checkpoint.get(key) else {
        return Ok(map);
    };
    let obj = value
        .as_object()
        .with_context(|| format!("checkpoint {key} is present but not a JSON object"))?;
    for (k, v) in obj {
        let s = v
            .as_str()
            .with_context(|| format!("checkpoint {key} value for '{k}' is not a string"))?;
        map.insert(k.clone(), s.to_string());
    }
    Ok(map)
}

/// Read one checkpoint file into its merged recorded-checksum map, with a
/// clear error (never a panic) on an absent or malformed file.
///
/// The merge is the SHARED `oxo_flow_core::executor::merge_recorded_checksums`
/// (issue #315 F2 / #1320) — the same call `report --diff` makes — so the two
/// surfaces can never classify the same input pair differently.
///
/// The companion-file fallback applies ONLY when the embedded `checksums` key
/// is absent. This deliberately DIVERGES from `provenance verify` (issue
/// #1320), which also falls back to the companion when the key is present but
/// not a JSON object: `diff` hard-errors there instead (fail-closed — a
/// malformed embedded map must never read as agreement), while `verify` keeps
/// its legacy lenient companion fallback. Both sides of the divergence are
/// pinned by tests (`verify_falls_back_to_companion_on_non_object_checksums`,
/// `diff_loader_hard_errors_on_non_object_checksums_even_with_companion`).
/// Without the companion fallback `diff` would report FALSE agreement
/// (exit 0) against a checkpoint whose hashes live only in the companion file.
fn load_checkpoint_checksums(path: &Path) -> Result<BTreeMap<String, String>> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read checkpoint {}", path.display()))?;
    let checkpoint: serde_json::Value = serde_json::from_str(&content)
        .with_context(|| format!("failed to parse checkpoint JSON: {}", path.display()))?;

    // Embedded checksums first. A missing key falls back to the companion
    // file; a present-but-non-object key is a hard error (see
    // `parse_checksum_map`) and must NOT fall through to the companion.
    let checksums = match checkpoint.get("checksums") {
        Some(_) => parse_checksum_map(&checkpoint, "checksums")?,
        None => load_companion_checksums(path)?,
    };
    let cleaned = parse_checksum_map(&checkpoint, "cleaned_checksums")?;
    Ok(oxo_flow_core::executor::merge_recorded_checksums(
        &checksums, &cleaned,
    ))
}

/// Read the legacy companion `<checkpoint>.checksums.json` file if present.
/// Absent file → empty map (a checkpoint with no recorded checksums is
/// legitimate); a present but unreadable/malformed companion is a hard error
/// naming the file — the same companion handling `provenance verify` has.
/// `diff` reaches this helper only when the embedded `checksums` key is
/// absent; on a present-but-non-object key it hard-errors instead of falling
/// back (see `load_checkpoint_checksums` for the deliberate divergence from
/// `verify`).
fn load_companion_checksums(checkpoint_path: &Path) -> Result<BTreeMap<String, String>> {
    let companion = checkpoint_path.with_extension("checksums.json");
    if !companion.exists() {
        return Ok(BTreeMap::new());
    }
    let content = std::fs::read_to_string(&companion).with_context(|| {
        format!(
            "failed to read companion checksums file {}",
            companion.display()
        )
    })?;
    serde_json::from_str(&content).with_context(|| {
        format!(
            "failed to parse companion checksums file {}",
            companion.display()
        )
    })
}

/// Compare the recorded output checksums of two checkpoints (bet-4 measuring
/// primitive, issue #1320).
///
/// Emits a deterministic JSON report partitioning the merged recorded-checksum
/// maps into `matched` / `only_left` / `only_right` / `differing`. Exits
/// nonzero when any artifact differs or is missing on one side; zero when all
/// recorded artifacts agree. `--json` prints the document to stdout (the human
/// table stays on stderr, like `provenance verify`).
pub fn provenance_diff_command(left: PathBuf, right: PathBuf, json: bool) -> Result<()> {
    let left = std::path::absolute(&left).context("failed to resolve left checkpoint path")?;
    let right = std::path::absolute(&right).context("failed to resolve right checkpoint path")?;

    let left_merged = load_checkpoint_checksums(&left)?;
    let right_merged = load_checkpoint_checksums(&right)?;
    let summary = diff_recorded_checksums(&left_merged, &right_merged);

    if !json {
        eprintln!(
            "{} {} vs {}",
            "Provenance Diff".bold().cyan(),
            left.display(),
            right.display()
        );
        eprintln!();
        for entry in &summary.entries {
            match entry.status {
                "matched" => eprintln!(
                    "  {} {} {}",
                    "✓".green().bold(),
                    entry.artifact,
                    entry.left.as_deref().unwrap_or_default().dimmed()
                ),
                "differing" => eprintln!(
                    "  {} {} (left: {}, right: {})",
                    "✗".red().bold(),
                    entry.artifact,
                    entry.left.as_deref().unwrap_or_default(),
                    entry.right.as_deref().unwrap_or_default()
                ),
                "only_left" => eprintln!(
                    "  {} {} (only in left)",
                    "-".yellow().bold(),
                    entry.artifact
                ),
                "only_right" => eprintln!(
                    "  {} {} (only in right)",
                    "+".yellow().bold(),
                    entry.artifact
                ),
                _ => {}
            }
        }
        eprintln!();
        if summary.entries.is_empty() {
            eprintln!(
                "{} No recorded checksums in either checkpoint.",
                "Note:".bold().yellow()
            );
        }
        eprintln!(
            "{} {} matched, {} differing, {} only left, {} only right",
            "Summary:".bold(),
            summary.matched,
            summary.differing,
            summary.only_left,
            summary.only_right
        );
    }

    if json {
        let document = serde_json::json!({
            "command": "provenance",
            "diff": {
                "left": left.display().to_string(),
                "right": right.display().to_string(),
                "matched": summary.matched,
                "differing": summary.differing,
                "only_left": summary.only_left,
                "only_right": summary.only_right,
                "entries": summary.entries,
            },
        });
        println!("{}", serde_json::to_string_pretty(&document)?);
    }

    if summary.has_divergence() {
        std::process::exit(1);
    }

    Ok(())
}

/// One output path excluded by a `--ignore` glob (issue #1463 F3).
///
/// Exclusion is VERIFICATION-TIME ONLY: the recorded checksum stays in the
/// checkpoint (and every other consumer keeps seeing it); verify simply
/// classifies the path as `ignored` instead of matched/mismatched/missing.
/// Shell-style matching: `*` does not cross `/`, `**` matches recursively.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IgnoredOutput {
    file: String,
}

/// Partition recorded checksums into (verified, ignored) by the caller's
/// `--ignore` globs. Deterministic: the caller sorts keys before calling, and
/// patterns are matched in the order given.
fn partition_ignored(
    stored: &HashMap<String, String>,
    patterns: &[glob::Pattern],
) -> (HashMap<String, String>, Vec<IgnoredOutput>) {
    let options = glob::MatchOptions {
        case_sensitive: true,
        require_literal_separator: true,
        require_literal_leading_dot: false,
    };
    let mut kept = HashMap::new();
    let mut ignored = Vec::new();
    let mut files: Vec<&String> = stored.keys().collect();
    files.sort_unstable();
    for file in files {
        if patterns
            .iter()
            .any(|pattern| pattern.matches_with(file, options))
        {
            ignored.push(IgnoredOutput { file: file.clone() });
        } else {
            kept.insert(file.clone(), stored[file].clone());
        }
    }
    (kept, ignored)
}

/// Verify output file checksums stored in a checkpoint file.
///
/// Reads the checkpoint JSON, looks for stored checksums (either embedded
/// in the checkpoint under a `"checksums"` key or in a companion file),
/// re-hashes the referenced output files, and reports match/mismatch per
/// file. `ignore` globs (verification-time only) exclude non-deterministic
/// outputs from the verdict and are reported as ignored.
pub fn provenance_verify_command(
    checkpoint_path: PathBuf,
    json: bool,
    ignore: &[String],
) -> Result<()> {
    // Compile the globs before any IO: a malformed pattern is a usage
    // error, and silently ignoring it would leave CI red for the very
    // files the caller tried to exclude.
    let ignore_patterns: Vec<glob::Pattern> = ignore
        .iter()
        .map(|pattern| {
            glob::Pattern::new(pattern)
                .with_context(|| format!("invalid --ignore glob pattern '{pattern}'"))
        })
        .collect::<Result<Vec<_>>>()?;
    let checkpoint_path =
        std::path::absolute(&checkpoint_path).context("failed to resolve checkpoint path")?;

    eprintln!(
        "{} {}",
        "Provenance Verify".bold().cyan(),
        checkpoint_path.display()
    );
    eprintln!();

    // Load checkpoint as generic JSON so we can flexibly look for checksums
    let checkpoint_content = std::fs::read_to_string(&checkpoint_path)
        .with_context(|| format!("failed to read {}", checkpoint_path.display()))?;

    let checkpoint: serde_json::Value =
        serde_json::from_str(&checkpoint_content).with_context(|| {
            format!(
                "failed to parse checkpoint JSON: {}",
                checkpoint_path.display()
            )
        })?;

    // Re-hash the workflow file against the recorded content digest
    // (issue #1350): the digest was recorded but never verified, so an
    // operator running verify got no signal that the workflow bytes moved
    // since the run. Checked on EVERY path (checksum-verified or fallback)
    // with the same exit semantics — a changed workflow is a finding, an
    // unverifiable one (missing/unreadable at its recorded path, e.g. a
    // relocated checkpoint) is reported without failing.
    let workflow_content_check = check_workflow_content(&checkpoint);

    // Workflow provenance: the git HEAD SHA recorded at run start
    // (issue #115 pillar 1) — which workflow version produced these
    // results.
    if let Some(sha) = checkpoint
        .get("workflow_git_sha")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        eprintln!("  {} workflow git HEAD: {}", "•".dimmed(), sha);
    }
    if let Some(path) = checkpoint.get("workflow_path").and_then(|v| v.as_str()) {
        eprintln!("  {} workflow path: {}", "•".dimmed(), path);
    }

    // Environment-lock identity (issue #1274, design bet 4): the per-rule
    // resolved container digest / env lock hash / explicit sentinel recorded
    // at run start. Surfaced so a cross-arch comparison can read it and assert
    // (or deny) environment-lock equality instead of assuming it. Read-only —
    // verification of the checksums below is unaffected.
    let env_lock_identity: BTreeMap<String, String> = checkpoint
        .get("env_lock_identity")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();
    if !env_lock_identity.is_empty() {
        let resolved = env_lock_identity
            .values()
            .filter(|v| oxo_flow_core::env_lock::env_lock_is_resolved(v))
            .count();
        eprintln!(
            "  {} environment-lock identity: {}/{} rule(s) resolved",
            "•".dimmed(),
            resolved,
            env_lock_identity.len()
        );
        for (rule, value) in &env_lock_identity {
            let mark = if oxo_flow_core::env_lock::env_lock_is_resolved(value) {
                "•".dimmed()
            } else {
                "!".yellow()
            };
            eprintln!("    {mark} {rule}: {value}");
        }
    }

    // Cluster-rendered container images (issue #1388): the image each
    // planned rule was to run as on an image-rendering cluster backend, an
    // explicit `wrapper-fallback` entry, or `system` for a rule that declares
    // no environment. Present only on checkpoints written by the Kubernetes
    // cluster path. A missing `resolved_digest` is reported as exactly that —
    // the submit host's local runtime did not have the image; it is never a
    // claim about what a node pulled.
    let cluster_images = parse_cluster_images(&checkpoint);
    if !cluster_images.is_empty() {
        eprintln!(
            "  {} cluster images: {} rule(s)",
            "•".dimmed(),
            cluster_images.len()
        );
        for (rule, record) in &cluster_images {
            match record.render.as_str() {
                ClusterImageRecord::IMAGE => eprintln!(
                    "    {} {}: image {} ({}) — {}",
                    "•".dimmed(),
                    rule,
                    record.image,
                    record.spec,
                    record
                        .resolved_digest
                        .as_deref()
                        .unwrap_or("digest not resolved on the submit host")
                ),
                ClusterImageRecord::SYSTEM => eprintln!(
                    "    {} {}: system environment (no wrapper), pod base image {}",
                    "•".dimmed(),
                    rule,
                    record.image
                ),
                _ => eprintln!(
                    "    {} {}: wrapper-fallback ({}), pod base image {}",
                    "!".yellow(),
                    rule,
                    record.kind,
                    record.image
                ),
            }
        }
    }

    // Content digest of the workflow file as read at run start (issue
    // #1324): the authoritative record when the tree is dirty; HEAD alone
    // cannot distinguish two runs of the same uncommitted file. Covers the
    // top-level file only; include identity lives in include_resolutions.
    let workflow_content_hash = checkpoint
        .get("workflow_content_hash")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let workflow_git_dirty = checkpoint
        .get("workflow_git_dirty")
        .and_then(|v| v.as_bool());
    if let Some(hash) = workflow_content_hash {
        eprintln!("  {} workflow content hash: {}", "•".dimmed(), hash);
    }
    // Canonical metadata-contract digest recorded at run start (issue
    // #1368): which typed metadata table the results were produced from.
    // Reporting only — like `workflow_resolved_hash`, re-deriving it needs
    // the exact workflow + table bytes as loaded, so verify does not
    // recompute it.
    if let Some(digest) = checkpoint
        .get("metadata_digest")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        eprintln!("  {} metadata digest: {}", "•".dimmed(), digest);
    }
    // Workflow lock in effect for this run (issue #1399): the digest of the
    // `oxo-flow.lock` document verified before execution. Absent for every
    // run without an enforced lock — reporting only, verification is
    // unaffected.
    if let Some(digest) = checkpoint
        .get("lock_digest")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        eprintln!("  {} workflow lock digest: {}", "•".dimmed(), digest);
    }
    match workflow_git_dirty {
        Some(true) => eprintln!(
            "  {} workflow git tree: {}",
            "•".dimmed(),
            "uncommitted changes present — recorded content hash is authoritative".yellow()
        ),
        Some(false) => eprintln!("  {} workflow git tree: clean", "•".dimmed()),
        None => {}
    }
    // The verification verdict itself (issue #1350): narrated after the
    // recorded values so the human report reads record → verdict.
    if let Some(check) = &workflow_content_check {
        match check.status {
            "matched" => eprintln!(
                "  {} workflow content check: {}",
                "•".dimmed(),
                format!("verified ({})", check.actual.as_deref().unwrap_or_default()).dimmed()
            ),
            "changed" => eprintln!(
                "  {} workflow content check: {}",
                "✗".red().bold(),
                format!(
                    "workflow changed since the run (recorded: {}, actual: {})",
                    check.recorded,
                    check.actual.as_deref().unwrap_or_default()
                )
                .red()
            ),
            _ => eprintln!(
                "  {} workflow content check: {}",
                "!".yellow(),
                "unverifiable (workflow file not readable at its recorded path)".yellow()
            ),
        }
    }
    eprintln!();

    // Try embedded checksums first, then companion file. Non-string values
    // are a hard parse error — silently coercing them to "" would falsify
    // the audit trail without a diagnostic.
    let mut stored_checksums: HashMap<String, String> = HashMap::new();
    if let Some(checksums) = checkpoint.get("checksums").and_then(|v| v.as_object()) {
        for (k, v) in checksums {
            let s = v
                .as_str()
                .with_context(|| format!("checkpoint checksums value for '{k}' is not a string"))?;
            stored_checksums.insert(k.clone(), s.to_string());
        }
    } else {
        // Try companion file: checkpoint.checksums.json
        let companion = checkpoint_path.with_extension("checksums.json");
        if companion.exists() {
            let content = std::fs::read_to_string(&companion)
                .context("failed to read companion checksums file")?;
            stored_checksums = serde_json::from_str(&content)
                .context("failed to parse companion checksums file")?;
        }
    }

    // Chunk outputs deleted by design at the end of a successful run
    // (transform `cleanup = true`, issue #315 F2) — embedded under their
    // own key, never in the companion file (which predates the
    // cleaned/missing distinction).
    let mut cleaned_checksums: HashMap<String, String> = HashMap::new();
    if let Some(checksums) = checkpoint
        .get("cleaned_checksums")
        .and_then(|v| v.as_object())
    {
        for (k, v) in checksums {
            let s = v.as_str().with_context(|| {
                format!("checkpoint cleaned_checksums value for '{k}' is not a string")
            })?;
            cleaned_checksums.insert(k.clone(), s.to_string());
        }
    }

    // Output paths resolve against the workdir the run recorded in the
    // checkpoint (issue #68), NOT against the checkpoint's own directory:
    // `.oxo-flow/` is a sibling of the data files, and resolving against
    // it reported every intact output as "file missing" while the actual
    // file sat untouched next to it (issue #142 H7). Legacy checkpoints
    // without a recorded workdir fall back to the checkpoint's parent.
    let workdir = checkpoint
        .get("workdir")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            checkpoint_path
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf()
        });
    if json {
        eprintln!("  {} workdir: {}", "•".dimmed(), workdir.display());
    }

    // Determine which files to verify
    if stored_checksums.is_empty() && cleaned_checksums.is_empty() {
        // Fallback: try to discover output files from completed rules
        // Look for files matching rule output patterns in the workdir
        if let Some(completed) = checkpoint.get("completed_rules").and_then(|v| v.as_array()) {
            eprintln!(
                "  {} No stored checksums found. Run workflow with --provenance to enable tracking.",
                "Note:".bold().yellow()
            );
            eprintln!(
                "  {} completed rules: {}\n",
                "Found".bold(),
                completed.len()
            );
            // Just show completed rules as a summary
            for rule_val in completed {
                if let Some(rule) = rule_val.as_str() {
                    eprintln!("  {} {}", "✓".green(), rule);
                }
            }
            eprintln!(
                "\n{} To verify integrity, provide a checksums file.",
                "Hint:".bold().cyan()
            );
            if json {
                let output = serde_json::json!({
                    "command": "provenance",
                    "verify": {
                        "checkpoint": checkpoint_path.display().to_string(),
                        "matched": 0,
                        "mismatched": 0,
                        "missing": 0,
                        "cleaned": 0,
                        "entries": [],
                        "env_lock_identity": env_lock_identity,
                        "cluster_images": &cluster_images,
                        "workflow_git_sha": checkpoint.get("workflow_git_sha").cloned(),
                        "workflow_content_hash": checkpoint.get("workflow_content_hash").cloned(),
                        "workflow_resolved_hash": checkpoint.get("workflow_resolved_hash").cloned(),
                        "metadata_digest": checkpoint.get("metadata_digest").cloned(),
                        "workflow_content_check": workflow_content_check,
                        "workflow_git_dirty": checkpoint.get("workflow_git_dirty").cloned(),
                        "note": "No stored checksums found. Run workflow with --provenance to enable tracking.",
                    },
                });
                let output = with_ignored_outputs(output, !ignore.is_empty(), &[]);
                let output = with_lock_digest(output, &checkpoint);
                println!("{}", serde_json::to_string_pretty(&output)?);
            }
            // Uniform exit semantics (issue #1350): a workflow whose bytes
            // no longer match the recorded digest is a finding on every
            // path, checksum coverage or not.
            if workflow_content_check
                .as_ref()
                .is_some_and(|c| c.status == "changed")
            {
                std::process::exit(1);
            }
            return Ok(());
        }
        eprintln!(
            "  {} No completed rules or checksums found.",
            "✗".red().bold()
        );
        if json {
            let output = serde_json::json!({
                "command": "provenance",
                "verify": {
                    "checkpoint": checkpoint_path.display().to_string(),
                    "matched": 0,
                    "mismatched": 0,
                    "missing": 0,
                    "cleaned": 0,
                    "entries": [],
                    "env_lock_identity": env_lock_identity,
                    "cluster_images": &cluster_images,
                    "workflow_git_sha": checkpoint.get("workflow_git_sha").cloned(),
                    "workflow_content_hash": checkpoint.get("workflow_content_hash").cloned(),
                    "workflow_resolved_hash": checkpoint.get("workflow_resolved_hash").cloned(),
                    "metadata_digest": checkpoint.get("metadata_digest").cloned(),
                    "workflow_content_check": workflow_content_check,
                    "workflow_git_dirty": checkpoint.get("workflow_git_dirty").cloned(),
                    "note": "No completed rules or checksums found in the checkpoint.",
                },
            });
            let output = with_ignored_outputs(output, !ignore.is_empty(), &[]);
            let output = with_lock_digest(output, &checkpoint);
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
        if workflow_content_check
            .as_ref()
            .is_some_and(|c| c.status == "changed")
        {
            std::process::exit(1);
        }
        return Ok(());
    }

    // Issue #1463 F3: exclude caller-declared non-deterministic outputs
    // (fastp HTML embeds timestamps, …) from the verdict. Verification-time
    // only — the checkpoint keeps the recorded digests untouched.
    let (stored_checksums, ignored_outputs) =
        partition_ignored(&stored_checksums, &ignore_patterns);
    for ignored in &ignored_outputs {
        eprintln!("  {} {} (ignored by --ignore)", "-".dimmed(), ignored.file);
    }

    let (matched, mismatched, missing, cleaned, entries) =
        verify_files(&stored_checksums, &cleaned_checksums, &workdir);

    for entry in &entries {
        match entry.status {
            "matched" => eprintln!(
                "  {} {} {}",
                "✓".green().bold(),
                entry.file,
                entry.actual.as_deref().unwrap_or_default().dimmed()
            ),
            "missing" => eprintln!("  {} {} (file missing)", "✗".red().bold(), entry.file),
            "cleaned" => eprintln!(
                "  {} {} {} (cleaned by design)",
                "✓".cyan().bold(),
                entry.file,
                entry.expected.as_deref().unwrap_or_default().dimmed()
            ),
            _ => match (&entry.expected, &entry.actual, &entry.note) {
                (Some(expected), Some(actual), None) => eprintln!(
                    "  {} {} (expected: {}, actual: {})",
                    "✗".red().bold(),
                    entry.file,
                    expected,
                    actual
                ),
                (_, _, Some(note)) => {
                    eprintln!(
                        "  {} {} (checksum error: {})",
                        "✗".red().bold(),
                        entry.file,
                        note
                    )
                }
                _ => eprintln!("  {} {} (mismatched)", "✗".red().bold(), entry.file),
            },
        }
    }

    eprintln!();
    let ignored_suffix = if ignored_outputs.is_empty() {
        String::new()
    } else {
        format!(", {} ignored by --ignore", ignored_outputs.len())
    };
    if cleaned > 0 {
        eprintln!(
            "{} {} matched, {} mismatched, {} missing, {} cleaned (by design){}",
            "Summary:".bold(),
            matched,
            mismatched,
            missing,
            cleaned,
            ignored_suffix
        );
    } else {
        eprintln!(
            "{} {} matched, {} mismatched, {} missing{}",
            "Summary:".bold(),
            matched,
            mismatched,
            missing,
            ignored_suffix
        );
    }

    // Machine-readable verify result — stdout carries ONLY this document
    // in --json mode (the human report above stays on stderr).
    if json {
        let output = serde_json::json!({
            "command": "provenance",
            "verify": {
                "checkpoint": checkpoint_path.display().to_string(),
                "matched": matched,
                "mismatched": mismatched,
                "missing": missing,
                "cleaned": cleaned,
                "entries": entries,
                "env_lock_identity": env_lock_identity,
                "cluster_images": &cluster_images,
                "workflow_git_sha": checkpoint.get("workflow_git_sha").cloned(),
                "workflow_content_hash": checkpoint.get("workflow_content_hash").cloned(),
                "workflow_resolved_hash": checkpoint.get("workflow_resolved_hash").cloned(),
                "metadata_digest": checkpoint.get("metadata_digest").cloned(),
                "workflow_content_check": workflow_content_check,
                "workflow_git_dirty": checkpoint.get("workflow_git_dirty").cloned(),
            },
        });
        // Schema-additive, only when the caller supplied --ignore (same
        // convention as the cost-budget block): a verify without the flag
        // keeps its exact prior bytes.
        let ignored_files: Vec<String> = ignored_outputs
            .iter()
            .map(|ignored| ignored.file.clone())
            .collect();
        let output = with_ignored_outputs(output, !ignore.is_empty(), &ignored_files);
        let output = with_lock_digest(output, &checkpoint);
        println!("{}", serde_json::to_string_pretty(&output)?);
    }

    // Missing files are a verification failure too: a vanished output is
    // exactly what integrity verification must catch. Exiting 0 there made
    // the path-resolution false-negative fully silent (issue #142 H7).
    // The workflow content check joins the same policy (issue #1350): a
    // workflow whose bytes moved since the run is a finding; an
    // unverifiable one (missing/unreadable at the recorded path) is not.
    let workflow_content_changed = workflow_content_check
        .as_ref()
        .is_some_and(|c| c.status == "changed");
    if mismatched > 0 || missing > 0 || workflow_content_changed {
        std::process::exit(1);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_file(dir: &Path, name: &str, content: &str) -> String {
        let path = dir.join(name);
        fs::write(&path, content).unwrap();
        oxo_flow_core::executor::checkpoint::compute_file_checksum(&path).unwrap()
    }

    #[test]
    fn verify_files_classifies_matched_missing_and_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let good_sha = write_file(dir.path(), "good.txt", "hello\n");

        let mut stored = HashMap::new();
        stored.insert("good.txt".to_string(), good_sha);
        stored.insert("gone.txt".to_string(), "sha256:dead".to_string());
        let mut cleaned = HashMap::new();
        cleaned.insert(
            ".oxo-flow/chunks/chr/chr1.out".to_string(),
            "sha256:beef".to_string(),
        );

        let (matched, mismatched, missing, cleaned_n, entries) =
            verify_files(&stored, &cleaned, dir.path());
        assert_eq!((matched, mismatched, missing, cleaned_n), (1, 0, 1, 1));
        assert_eq!(entries.len(), 3);
        let statuses: Vec<&str> = entries.iter().map(|e| e.status).collect();
        assert!(statuses.contains(&"cleaned"));
        assert!(statuses.contains(&"matched"));
        assert!(statuses.contains(&"missing"));
    }

    #[test]
    fn ignore_globs_partition_outputs_deterministically() {
        // Issue #1463 F3: non-deterministic outputs (fastp HTML embeds
        // timestamps) can be excluded at verification time; everything
        // else keeps being verified, and the ignored paths are reported.
        let stored: HashMap<String, String> = [
            ("qc/A.fastp.html", "sha256:aa"),
            ("qc/B.fastp.html", "sha256:bb"),
            ("qc/docs/report.html", "sha256:cc"),
            ("P1/matrix.tsv", "sha256:dd"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let patterns = vec![
            glob::Pattern::new("qc/*.fastp.html").unwrap(),
            glob::Pattern::new("P1/*.tsv").unwrap(),
        ];
        let (kept, ignored) = partition_ignored(&stored, &patterns);

        // `*` does not cross `/` (shell-style), so the nested report is
        // still verified.
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(kept.contains_key("qc/docs/report.html"));
        let files: Vec<&str> = ignored.iter().map(|i| i.file.as_str()).collect();
        assert_eq!(
            files,
            vec!["P1/matrix.tsv", "qc/A.fastp.html", "qc/B.fastp.html"],
            "ignored paths are sorted for byte-stable output"
        );

        // No patterns → nothing is excluded.
        let (kept, ignored) = partition_ignored(&stored, &[]);
        assert_eq!(kept.len(), stored.len());
        assert!(ignored.is_empty());
    }

    #[test]
    fn ignore_glob_matching_is_literal_separator_aware() {
        let stored: HashMap<String, String> =
            [("qc/sub/A.fastp.html".to_string(), "sha256:aa".to_string())]
                .into_iter()
                .collect();
        // `qc/*.fastp.html` must NOT match a nested path ...
        let (kept, ignored) =
            partition_ignored(&stored, &[glob::Pattern::new("qc/*.fastp.html").unwrap()]);
        assert_eq!(kept.len(), 1);
        assert!(ignored.is_empty());
        // ... while `**` is explicitly recursive.
        let (kept, ignored) = partition_ignored(
            &stored,
            &[glob::Pattern::new("qc/**/*.fastp.html").unwrap()],
        );
        assert!(kept.is_empty());
        assert_eq!(ignored.len(), 1);
    }

    #[test]
    fn cleaned_entries_report_cleaned_even_when_file_still_exists() {
        // A chunk whose file survived (e.g. the run failed before cleanup)
        // is still "cleaned", never "matched" — its lifecycle is
        // engine-governed either way (issue #315 F2).
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join(".oxo-flow/chunks");
        fs::create_dir_all(&sub).unwrap();
        let sha = write_file(&sub, "chr1.out", "data\n");

        let mut cleaned = HashMap::new();
        cleaned.insert(".oxo-flow/chunks/chr1.out".to_string(), sha);
        let (matched, mismatched, missing, cleaned_n, entries) =
            verify_files(&HashMap::new(), &cleaned, dir.path());
        assert_eq!((matched, mismatched, missing, cleaned_n), (0, 0, 0, 1));
        assert_eq!(entries[0].status, "cleaned");
    }

    #[test]
    fn cluster_images_parse_from_the_checkpoint_and_never_fabricate_a_digest() {
        // Issue #1388: the cluster-image record survives into `provenance
        // verify` as recorded — a missing digest stays missing (the output
        // says "not resolved on the submit host"), never a sentinel that
        // could read as a resolved identity.
        let checkpoint = serde_json::json!({
            "cluster_images": {
                "align": {
                    "render": "image",
                    "kind": "docker",
                    "spec": "busybox:1.36",
                    "image": "mirror.example.com/busybox:1.36",
                    "resolved_digest": "busybox@sha256:feedface"
                },
                "qc": {
                    "render": "wrapper-fallback",
                    "kind": "conda",
                    "spec": "",
                    "image": "ubuntu:latest"
                }
            }
        });
        let parsed = parse_cluster_images(&checkpoint);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed["align"].render, ClusterImageRecord::IMAGE);
        assert_eq!(
            parsed["align"].resolved_digest.as_deref(),
            Some("busybox@sha256:feedface")
        );
        assert_eq!(parsed["qc"].render, ClusterImageRecord::WRAPPER_FALLBACK);
        assert_eq!(parsed["qc"].resolved_digest, None);

        // Absent (local/HPC checkpoint) and malformed maps are both empty;
        // checksum verification is unaffected.
        assert!(parse_cluster_images(&serde_json::json!({})).is_empty());
        assert!(parse_cluster_images(&serde_json::json!({"cluster_images": "junk"})).is_empty());
        assert!(
            parse_cluster_images(&serde_json::json!({"cluster_images": {"x": {"render": 1}}}))
                .is_empty(),
            "a record with the wrong shape must not be guessed at"
        );
    }

    #[test]
    fn workflow_content_check_classifies_matched_changed_and_unverifiable() {
        // Issue #1350: the recorded content digest must be re-checked on
        // verify. Same classification logic every --json consumer sees.
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        fs::write(&wf, "bytes").unwrap();
        let recorded = oxo_flow_core::executor::checkpoint::compute_file_checksum(&wf).unwrap();
        let checkpoint = serde_json::json!({
            "workflow_path": wf.display().to_string(),
            "workflow_content_hash": recorded,
        });
        let matched = check_workflow_content(&checkpoint).unwrap();
        assert_eq!(matched.status, "matched");
        assert_eq!(matched.recorded, recorded);
        assert_eq!(matched.actual.as_deref(), Some(recorded.as_str()));

        // Post-run mutation.
        fs::write(&wf, "edited").unwrap();
        let changed = check_workflow_content(&checkpoint).unwrap();
        assert_eq!(changed.status, "changed");
        assert_ne!(changed.actual.as_deref(), Some(recorded.as_str()));

        // Missing file at the recorded path (relocated checkpoint).
        fs::remove_file(&wf).unwrap();
        let unverifiable = check_workflow_content(&checkpoint).unwrap();
        assert_eq!(unverifiable.status, "unverifiable");
        assert!(unverifiable.actual.is_none());

        // No recorded digest / no recorded path → nothing to check (legacy
        // checkpoints stay check-free, not failed).
        assert!(check_workflow_content(&serde_json::json!({})).is_none());
        assert!(
            check_workflow_content(&serde_json::json!({
                "workflow_path": wf.display().to_string(),
            }))
            .is_none()
        );
        // The serialized shape is fixed: status/recorded always present,
        // actual only when recomputed — deterministic JSON for consumers.
        let doc = serde_json::to_value(&unverifiable).unwrap();
        assert_eq!(
            doc.as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["recorded", "status"]
        );
        let doc = serde_json::to_value(&changed).unwrap();
        assert_eq!(
            doc.as_object().unwrap().keys().collect::<Vec<_>>(),
            vec!["actual", "recorded", "status"]
        );
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn diff_recorded_checksums_partitions_agreement_classes() {
        let left = map(&[
            ("a.txt", "sha256:1"),
            ("b.txt", "sha256:2"),
            ("only_left.txt", "sha256:3"),
        ]);
        let right = map(&[
            ("a.txt", "sha256:1"),
            ("b.txt", "sha256:CHANGED"),
            ("only_right.txt", "sha256:4"),
        ]);

        let summary = diff_recorded_checksums(&left, &right);
        assert_eq!(summary.matched, 1);
        assert_eq!(summary.differing, 1);
        assert_eq!(summary.only_left, 1);
        assert_eq!(summary.only_right, 1);
        assert!(summary.has_divergence());

        // Deterministic: entries are sorted by artifact path (BTreeSet union).
        let names: Vec<&str> = summary
            .entries
            .iter()
            .map(|e| e.artifact.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["a.txt", "b.txt", "only_left.txt", "only_right.txt"]
        );
        assert_eq!(summary.entries[0].status, "matched");
        assert_eq!(summary.entries[1].status, "differing");
        assert_eq!(summary.entries[2].status, "only_left");
        assert_eq!(summary.entries[2].left.as_deref(), Some("sha256:3"));
        assert_eq!(summary.entries[2].right, None);
        assert_eq!(summary.entries[3].status, "only_right");
        assert_eq!(summary.entries[3].left, None);
    }

    #[test]
    fn diff_recorded_checksums_agreeing_maps_have_no_divergence() {
        let left = map(&[("a.txt", "sha256:1"), ("b.txt", "sha256:2")]);
        let right = map(&[("b.txt", "sha256:2"), ("a.txt", "sha256:1")]);
        let summary = diff_recorded_checksums(&left, &right);
        assert_eq!(summary.matched, 2);
        assert!(!summary.has_divergence());
    }

    #[test]
    fn merge_recorded_checksums_cleaned_wins_on_collision() {
        // A chunk recorded under both buckets (legacy vs cleaned checkpoint)
        // must diff equal: the merged map is what `provenance diff` compares,
        // sharing `merge_recorded_checksums` with `print_checkpoint_diff`
        // (issue #315 F2 / #1320).
        let checksums = map(&[("chunk", "sha256:1"), ("out.txt", "sha256:2")]);
        let cleaned = map(&[("chunk", "sha256:1")]);
        let merged = oxo_flow_core::executor::merge_recorded_checksums(&checksums, &cleaned);
        // Cleaned entries carry the shared "(cleaned by design)" annotation, so
        // the merged value is not the raw sha.
        assert_eq!(
            merged.get("chunk").map(String::as_str),
            Some("sha256:1 (cleaned by design)")
        );
        assert_eq!(merged.get("out.txt").map(String::as_str), Some("sha256:2"));
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn mixed_bucket_pair_classifies_as_differing() {
        // P1 regression (issue #1320): an artifact recorded under `checksums`
        // on one side and `cleaned_checksums` on the other is a BOOKKEEPING
        // change, not a hash agreement. Both surfaces must classify it as
        // changed/differing (the shared merge annotates the cleaned value),
        // never as a spurious `matched`.
        let left = oxo_flow_core::executor::merge_recorded_checksums(
            &map(&[("chunk", "sha256:1")]),
            &map(&[]),
        );
        let right = oxo_flow_core::executor::merge_recorded_checksums(
            &map(&[]),
            &map(&[("chunk", "sha256:1")]),
        );
        let summary = diff_recorded_checksums(&left, &right);
        assert_eq!(summary.differing, 1);
        assert_eq!(summary.matched, 0);
        assert!(summary.has_divergence());
        assert_eq!(summary.entries[0].status, "differing");
        // The two surfaces agree by construction: the merged values differ.
        assert_ne!(left.get("chunk"), right.get("chunk"));
    }

    #[test]
    fn non_object_checksums_is_a_hard_error() {
        // P3b regression (issue #1320): `"checksums": "x"` must fail loudly,
        // never coerce to an empty map (which would report false agreement).
        let checkpoint: serde_json::Value = serde_json::from_str(r#"{"checksums":"x"}"#).unwrap();
        let err = parse_checksum_map(&checkpoint, "checksums").unwrap_err();
        assert!(
            err.to_string().contains("not a JSON object"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn companion_checksums_file_is_read_when_embedded_absent() {
        // P3a regression (issue #1320): hashes living only in the legacy
        // companion file must NOT read as an empty map (false agreement).
        let dir = tempfile::tempdir().unwrap();
        let cp = dir.path().join("checkpoint.json");
        fs::write(&cp, r#"{"completed_rules":["a"]}"#).unwrap();
        let companion = dir.path().join("checkpoint.checksums.json");
        fs::write(&companion, r#"{"a.txt":"sha256:aa"}"#).unwrap();

        let merged = load_checkpoint_checksums(&cp).unwrap();
        assert_eq!(merged.get("a.txt").map(String::as_str), Some("sha256:aa"));
    }

    #[test]
    fn diff_loader_hard_errors_on_non_object_checksums_even_with_companion() {
        // Issue #1353 parity pin (diff side): with `"checksums":"x"` present,
        // `load_checkpoint_checksums` must hard-error even though a valid
        // companion file sits next to the checkpoint — fail-closed, never a
        // silent fallthrough that could read as agreement.
        let dir = tempfile::tempdir().unwrap();
        let cp = dir.path().join("checkpoint.json");
        fs::write(&cp, r#"{"checksums":"x"}"#).unwrap();
        let companion = dir.path().join("checkpoint.checksums.json");
        fs::write(&companion, r#"{"a.txt":"sha256:aa"}"#).unwrap();

        let err = load_checkpoint_checksums(&cp).unwrap_err();
        assert!(
            err.to_string().contains("not a JSON object"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn verify_falls_back_to_companion_on_non_object_checksums() {
        // Issue #1353 parity pin (verify side): `provenance verify` deliberately
        // DIVERGES from `provenance diff` here — given a present-but-non-object
        // embedded `checksums` key plus a valid companion file, verify falls
        // back to the companion (legacy lenient behavior) and proceeds, while
        // diff hard-errors (`diff_loader_hard_errors_on_non_object_checksums_even_with_companion`).
        // The comment on `load_checkpoint_checksums` documents this divergence;
        // this test keeps the verify half of it true instead of asserted.
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.txt");
        fs::write(&out, "hello\n").unwrap();
        let sha = oxo_flow_core::executor::checkpoint::compute_file_checksum(&out).unwrap();

        let cp = dir.path().join("checkpoint.json");
        fs::write(&cp, r#"{"checksums":"x"}"#).unwrap();
        let companion = dir.path().join("checkpoint.checksums.json");
        fs::write(&companion, format!(r#"{{"out.txt":"{sha}"}}"#)).unwrap();

        // No `workdir` recorded in the checkpoint, so output paths resolve
        // against the checkpoint's parent (this tempdir). The companion entry
        // matches the file on disk, so verify must return Ok — reaching it at
        // all proves the non-object embedded key did not abort the command.
        provenance_verify_command(cp, false, &[]).unwrap();
    }
}
