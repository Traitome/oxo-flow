//! Observation of a resolved workflow — the fields a lock pins (issue #1399).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::config::WorkflowConfig;
use crate::env_lock::{EnvSpecDigestCache, compute_env_lock_identity_resolved_with_cache};
use crate::executor::checkpoint::compute_workflow_resolved_hash;

use super::document::{LockedInclude, LockedRule, LockedScript};

/// The current on-disk state a lock is verified against: exactly the fields
/// a lock pins, derived once from the freshly parsed (and resolved) config.
///
/// Generation and verification both build this struct from the same
/// observation function, so a lock can never pin a quantity the verifier
/// computes differently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockState {
    /// `[workflow] name` of the observed workflow.
    pub workflow_name: String,
    /// `[workflow] version` of the observed workflow.
    pub workflow_version: String,
    /// `sha256:<hex>` of the workflow file's raw bytes.
    pub workflow_content_sha256: String,
    /// Override-aware workflow identity (computed WITHOUT the lock digest).
    pub workflow_resolved_hash: String,
    /// Canonical metadata-contract digest, when the workflow declares one.
    pub metadata_digest: Option<String>,
    /// Canonical `[config]` snapshot (sensitive values already digested).
    pub config: BTreeMap<String, String>,
    /// The current include graph, keyed like the lock document.
    pub includes: BTreeMap<String, LockedInclude>,
    /// The current per-rule environment identities and declared software.
    pub rules: BTreeMap<String, LockedRule>,
}

impl LockState {
    /// Observe a resolved workflow: `config` must already be post-defaults,
    /// post-override/profile, and post-wildcard-expansion — the state a run
    /// executes. `workflow_content_sha256` is the digest of the workflow
    /// file's raw bytes. Entirely offline: environment identities are what
    /// the local runtime can report without pulling anything.
    #[must_use]
    pub fn observe(
        config: &WorkflowConfig,
        workflow_path: Option<&Path>,
        workflow_content_sha256: &str,
    ) -> Self {
        Self::observe_with_prefer(config, workflow_path, workflow_content_sha256, None)
    }

    /// [`Self::observe`] with an explicit operator backend preference list
    /// (`OXO_FLOW_ENV_PREFER` / `[cluster] environment_prefer`, issue #1605):
    /// the per-rule environment identity is attributed to the backend that
    /// selection resolves under `operator_prefer`, so changing the operator
    /// preference invalidates a lock generated under another backend.
    #[must_use]
    pub fn observe_with_prefer(
        config: &WorkflowConfig,
        workflow_path: Option<&Path>,
        workflow_content_sha256: &str,
        operator_prefer: Option<&[String]>,
    ) -> Self {
        let mut digest_cache = EnvSpecDigestCache::new();
        Self::observe_with_prefer_and_cache(
            config,
            workflow_path,
            workflow_content_sha256,
            operator_prefer,
            &mut digest_cache,
        )
    }

    /// Pass-sharing core of [`Self::observe_with_prefer`] (issue #1611): one
    /// digest cache is threaded through environment-lock identity, declared
    /// software collection, and script pinning, so a spec file shared by N
    /// rules is read and hashed once per observation instead of N times (and
    /// not again for declared software).
    pub(super) fn observe_with_prefer_and_cache(
        config: &WorkflowConfig,
        workflow_path: Option<&Path>,
        workflow_content_sha256: &str,
        operator_prefer: Option<&[String]>,
        digest_cache: &mut EnvSpecDigestCache<'_>,
    ) -> Self {
        let config_snapshot = crate::config_impact::canonical_config_snapshot(config);
        let resolved_hash = compute_workflow_resolved_hash(
            workflow_content_sha256,
            &config_snapshot,
            config.metadata_digest.as_deref(),
        );
        // The lock is a committed artifact, so a credential-shaped key is
        // stored as a SHA-256 digest even when the workflow failed to declare
        // it `sensitive = true` (issue #1399 review I3). Declared sensitive
        // keys are already digested by `canonical_config_snapshot`; this only
        // adds the conservative name heuristic. Verification observes the
        // same way, so equality semantics are unchanged — only the stored
        // form is.
        let sensitive = config.sensitive_config_keys();
        let config_snapshot: BTreeMap<String, String> = config_snapshot
            .into_iter()
            .map(|(key, value)| {
                if sensitive.contains(&key) || !is_credential_key(&key) {
                    (key, value)
                } else {
                    (key, crate::config_impact::digest_config_value(&value))
                }
            })
            .collect();
        let env_identity = compute_env_lock_identity_resolved_with_cache(
            config,
            workflow_path,
            operator_prefer,
            digest_cache,
        );
        let software = crate::software_versions::collect_software_versions_with_cache(
            config,
            None,
            workflow_path,
            operator_prefer,
            digest_cache,
        );
        // Declared software per rule, shaped for canonical comparison. The
        // environment map is the authoritative rule set (it is built from
        // the same config), so the two halves can never disagree about
        // which rules exist.
        let declared_software: BTreeMap<String, BTreeMap<String, String>> = software
            .entries
            .iter()
            .map(|entry| {
                let mut declared: BTreeMap<String, String> = entry.specs.iter().cloned().collect();
                if !entry.modules.is_empty() {
                    let modules: Vec<String> = entry
                        .modules
                        .iter()
                        .map(|(name, version)| match version {
                            Some(version) => format!("{name}/{version}"),
                            None => name.clone(),
                        })
                        .collect();
                    declared.insert("modules".to_string(), modules.join(","));
                }
                (entry.rule.clone(), declared)
            })
            .collect();

        // Fan-out instances share one script file; hash each distinct path
        // once per observation through the same pass cache that already
        // memoized the shared environment-spec digests. `{config.*}` expands
        // first — the same values the executor bakes into a config-routed
        // script path.
        let config_vars = config.config_placeholder_values();
        let rules: BTreeMap<String, LockedRule> = env_identity
            .into_iter()
            .map(|(rule, environment)| {
                let declared = declared_software.get(&rule).cloned().unwrap_or_default();
                let script = config
                    .rules
                    .iter()
                    .find(|candidate| candidate.name == rule)
                    .and_then(|candidate| {
                        // A scratch rule's relative scripts anchor to the run
                        // workdir (executor semantics), which a lock has no
                        // way to know; pin nothing rather than unresolved.
                        if candidate.scratch {
                            None
                        } else {
                            candidate.script.as_deref()
                        }
                    })
                    .and_then(|declared| {
                        locked_script(declared, workflow_path, &config_vars, digest_cache)
                    });
                (
                    rule,
                    LockedRule {
                        environment,
                        declared_software: declared,
                        script,
                    },
                )
            })
            .collect();

        let includes: BTreeMap<String, LockedInclude> = config
            .include_sources
            .iter()
            .map(|source| (source.lock_key(), LockedInclude::from_source(source)))
            .collect();

        Self {
            workflow_name: config.workflow.name.clone(),
            workflow_version: config.workflow.version.clone(),
            workflow_content_sha256: workflow_content_sha256.to_string(),
            workflow_resolved_hash: resolved_hash,
            metadata_digest: config.metadata_digest.clone(),
            config: config_snapshot,
            includes,
            rules,
        }
    }
}

/// Pin a rule's declared `script` file (issue #1486 A1).
///
/// `{config.*}` expands first — the same values the executor bakes into a
/// config-routed path (`{config.scripts_dir}/gen.py`) at run time — and the
/// shared resolver picks the file the declaration executes: a bare first
/// token, or the script argument after an interpreter (`python x.py`,
/// `bash x.sh`, `/usr/bin/env python x.py`). Unsupported forms (`python -m
/// module`, inline `bash -c`) and dynamic tokens (`$PWD/…`, `~/…`, quotes,
/// wildcards) pin **nothing** — the shell resolves them at execution and the
/// workflow content hash still covers the declaration, so an unpinnable
/// script must not become a permanently unresolved lock. A statically
/// declared-but-unreadable file pins the `unresolved` sentinel rather than
/// nothing, so verification never reads unknown as a match.
/// `cache` memoizes the digest per resolved path across the rule set (the
/// pass-scoped digest cache shared with environment-lock identity).
fn locked_script(
    declared: &str,
    workflow_path: Option<&Path>,
    config_vars: &HashMap<String, String>,
    cache: &mut EnvSpecDigestCache<'_>,
) -> Option<LockedScript> {
    let base = crate::parent_dir(workflow_path?);
    let expanded = crate::executor::checkpoint::expand_config_in_path(declared, config_vars);
    let target = crate::deep_check::script_target(&expanded)?;
    if !target.is_static() {
        return None;
    }
    let path = if Path::new(&target.path).is_absolute() {
        PathBuf::from(&target.path)
    } else {
        base.join(&target.path)
    };
    let content_sha256 = cache.digest_or_unresolved(&path);
    Some(LockedScript {
        declared: target.path,
        content_sha256,
    })
}

/// Conservative credential-name heuristic for the lock's config snapshot
/// (issue #1399 review I3): a key whose `_`/`-`/camel-case segments name a
/// credential is stored as a digest even without an explicit
/// `sensitive = true`. Segment-based equality keeps ordinary keys such as
/// `hockey` or `monkey` verbatim; `api_token`, `API_KEY`, `apiKey`,
/// `APIKey`, `apikey`, `dbPassword`, `aws_secret` and `secret_sauce` match.
#[must_use]
pub(crate) fn is_credential_key(key: &str) -> bool {
    const EXACT: &[&str] = &[
        "APIKEY",
        "KEY",
        "PWD",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "CREDENTIALS",
    ];
    const SUFFIXES: &[&str] = &[
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "CREDENTIALS",
    ];
    key.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|run| !run.is_empty())
        .flat_map(split_camel_case)
        .map(|segment| segment.to_ascii_uppercase())
        .any(|segment| {
            EXACT.contains(&segment.as_str())
                || SUFFIXES
                    .iter()
                    .any(|suffix| segment.len() > suffix.len() && segment.ends_with(suffix))
        })
}

/// Split one alphanumeric run on camel-case boundaries so `apiKey` becomes
/// `api` + `Key` and `APIKey` becomes `API` + `Key`, while all-lowercase
/// words (`hockey`, `monkey`) stay a single segment (issue #1399 review
/// R2-1). Boundaries: lower→upper, and upper→upper→lower (the end of an
/// acronym run before a capitalized word).
fn split_camel_case(run: &str) -> Vec<String> {
    let chars: Vec<char> = run.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0;
    for index in 1..chars.len() {
        let lower_upper =
            chars[index - 1].is_ascii_lowercase() && chars[index].is_ascii_uppercase();
        let acronym_end = chars[index - 1].is_ascii_uppercase()
            && chars[index].is_ascii_uppercase()
            && index + 1 < chars.len()
            && chars[index + 1].is_ascii_lowercase();
        if lower_upper || acronym_end {
            parts.push(chars[start..index].iter().collect());
            start = index;
        }
    }
    if start < chars.len() {
        parts.push(chars[start..].iter().collect());
    }
    parts
}
