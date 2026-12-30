//! AGENTS.md fact-coverage gate.
//!
//! The root `AGENTS.md` is auto-loaded into every Claude Code session, so it
//! is kept lean: long reference blocks live in `docs/guide/src/` with
//! one-line pointers. That restructure must never silently drop a fact. The
//! token baseline below was extracted mechanically from the pre-restructure
//! AGENTS.md (git `a8831788`) — every diagnostic/error code family, every
//! environment-variable name, every audit tag, and every issue number it
//! carried must remain reachable in `AGENTS.md` itself or in the linked
//! documentation tree (`docs/guide/src/**` plus the root docs).
//!
//! The `make ci` gate names are the self-sufficiency half: they are parsed
//! from the `ci:` target of the `Makefile` (the single source of truth) and
//! must stay IN AGENTS.md and in both contributing guides, not just somewhere
//! in the docs.
//!
//! When a fact legitimately retires, remove its token from the baseline in
//! the same change — never delete a token to make a red gate green while the
//! doc that should carry the fact is missing.

use std::fs;
use std::path::{Path, PathBuf};

/// Fact tokens extracted from the pre-restructure AGENTS.md.
const TOKENS: &[&str] = &[
    "#1013",
    "#1015",
    "#1018",
    "#1040",
    "#1078",
    "#1089",
    "#1090",
    "#1108",
    "#1120",
    "#1123",
    "#1129",
    "#1130",
    "#1131",
    "#1141",
    "#1144",
    "#1152",
    "#1171",
    "#1173",
    "#1233",
    "#1241",
    "#1277",
    "#1289",
    "#1302",
    "#1305",
    "#1308",
    "#1311",
    "#1312",
    "#1315",
    "#1350",
    "#1368",
    "#1371",
    "#1372",
    "#1388",
    "#1395",
    "#1399",
    "#1400",
    "#1401",
    "#1402",
    "#1412",
    "#1426",
    "#1445",
    "#1463",
    "#1471",
    "#1477",
    "#1486",
    "#1520",
    "#1526",
    "#203",
    "#204",
    "#207",
    "#213",
    "#342",
    "#518",
    "#843",
    "#904",
    "#907",
    "#935",
    "#948",
    "#976",
    "AES-256",
    "AI-05",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_MODEL",
    "GITHUB_CLIENT_ID",
    "GITHUB_CLIENT_SECRET",
    "E005",
    "E024",
    "W041",
    "W044",
    "D002",
    "D003",
    "D004",
    "D005",
    "D006",
    "SCI-REF-NAMING",
    "SCI-BAM-M5",
    "SCI-COUNTS-INT",
    "SCI-DB-LOAD",
    "SCI-REPLICATES",
    "DATABASE_URL",
    "NO_COLOR",
    "RUST_LOG",
    "FRONTEND_DIR",
    "TENCENTBATCH_ENV_ID",
    "TENCENTBATCH_INSTANCE_TYPE",
    "AWS_ENDPOINT_URL",
    "ORCID",
    "LOCK-001",
    "LOCK-002",
    "LOCK-006",
    "LOCK-008",
    "META-001",
    "META-009",
    "META-010",
    "META-011",
    "META-012",
    "OLLAMA_HOST",
    "OLLAMA_MODEL",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENAI_MODEL",
    "OPT-01",
    "OPT-02",
    "OPT-05",
    "OPT-06",
    "OPT-08",
    "OPT-10",
    "ORCID_CLIENT_ID",
    "ORCID_CLIENT_SECRET",
    "ORCID_SANDBOX",
    "OXO_ENV_LOCK_TIMEOUT_SECS",
    "OXO_FLOW_ADMIN_PASSWORD",
    "OXO_FLOW_AI_API_KEY",
    "OXO_FLOW_AI_API_URL",
    "OXO_FLOW_AI_CONFIG",
    "OXO_FLOW_AI_CONTEXT_TOKENS",
    "OXO_FLOW_AI_FALLBACK",
    "OXO_FLOW_AI_FETCH_ALLOW",
    "OXO_FLOW_AI_FETCH_TRUSTED_ORIGINS",
    "OXO_FLOW_AI_MAX_TOKENS",
    "OXO_FLOW_AI_MODEL",
    "OXO_FLOW_AI_PROVIDER",
    "OXO_FLOW_AI_SESSION_DIR",
    "OXO_FLOW_AI_TIMEOUT_SECS",
    "OXO_FLOW_ALLOWED_ORIGINS",
    "OXO_FLOW_BASE_PATH",
    "OXO_FLOW_BIN",
    "OXO_FLOW_CHECKPOINT_MAX_BYTES",
    "OXO_FLOW_CLUSTER_BACKEND",
    "OXO_FLOW_DEV_MODE",
    "OXO_FLOW_DISABLE_RATE_LIMIT",
    "OXO_FLOW_DISK_HOLD_ROUNDS",
    "OXO_FLOW_DISK_TICK_SECS",
    "OXO_FLOW_ENV_PASSTHROUGH",
    "OXO_FLOW_ENV_STORE",
    "OXO_FLOW_FRONTEND_DIR",
    "OXO_FLOW_HOOK_TIMEOUT_SECS",
    "OXO_FLOW_HOST",
    "OXO_FLOW_K8S_DOCKER_SOCKET",
    "OXO_FLOW_K8S_IMAGE_RENDER",
    "OXO_FLOW_MANIFEST_HASH_MAX_BYTES",
    "OXO_FLOW_MASTER_KEY",
    "OXO_FLOW_MAX_GPUS",
    "OXO_FLOW_MCP_TOKEN",
    "OXO_FLOW_MCP_TOKEN_",
    "OXO_FLOW_MCP_TOKEN_FS_GDRIVE",
    "OXO_FLOW_MCP_TRUSTED_ORIGINS",
    "OXO_FLOW_MODE",
    "OXO_FLOW_MODULE_CACHE",
    "OXO_FLOW_OAUTH_REDIRECT_URI",
    "OXO_FLOW_OUTPUT_TAIL_BYTES",
    "OXO_FLOW_PORT",
    "OXO_FLOW_PUBLIC_URL",
    "OXO_FLOW_PULL_MAX_BYTES",
    "OXO_FLOW_RUNS_RATE_LIMIT",
    "OXO_FLOW_SANDBOX_READ_PATHS",
    "OXO_FLOW_SANDBOX_WRITE_PATHS",
    "OXO_FLOW_SECRET_REFS",
    "OXO_FLOW_SENSITIVE_",
    "OXO_FLOW_SENSITIVE_0",
    "OXO_FLOW_SESSION_TTL_HOURS",
    "OXO_FLOW_STRICT_PLACEHOLDERS",
    "OXO_FLOW_TAIL_EXCERPT_BYTES",
    "OXO_FLOW_TMPDIR",
    "OXO_FLOW_TRUSTED_PROXY",
    "OXO_FLOW_UNSAFE_WILDCARDS",
    "OXO_FLOW_USER_PASSWORD",
    "OXO_FLOW_VIEWER_PASSWORD",
    "OXO_FLOW_WEB_ISOLATION",
    "OXO_FLOW_WEB_RLIMIT_CPU_SECS",
    "OXO_FLOW_WEB_RLIMIT_NPROC",
    "OXO_FLOW_WEB_SANDBOX",
    "OXO_FLOW_WEB_SANDBOX_NET",
    "OXO_FLOW_WORKSPACE",
    "OXO_PG_TEST_URL",
    "OXO_REGISTRY_MIRRORS",
    "OXO_S3_FORCE_PATH_STYLE",
    "PR-05",
    "RB-01",
    "RB-02",
    "RB-03",
    "RB-04",
    "RB-12",
    "RB-15",
    "SHA-256",
    "TYPE-008",
    "TYPE-009",
    "TYPE-010",
    "UX-02",
    "UX-09",
    "WEB-15",
    "WEB-17",
];

/// Parse the `make ci` gate names from the `ci:` target of the Makefile.
///
/// The Makefile is the single source of truth for the gate list; deriving it
/// here instead of copying it keeps this test in lockstep automatically. A
/// hand-maintained copy is exactly what drifted (docs-i18n-check was missing
/// from AGENTS.md and the contributing guides for several releases).
fn makefile_ci_gates() -> Vec<String> {
    let makefile = fs::read_to_string(repo_root().join("Makefile")).expect("Makefile is readable");
    let lines: Vec<&str> = makefile.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.starts_with("ci:"))
        .expect("Makefile defines a ci: target");
    let mut recipe = String::new();
    for line in &lines[start..] {
        let trimmed = line.trim_end();
        if let Some(chunk) = trimmed.strip_suffix('\\') {
            recipe.push_str(chunk);
            recipe.push(' ');
        } else {
            recipe.push_str(trimmed);
            break;
        }
    }
    let gates: Vec<String> = recipe
        .trim_start_matches("ci:")
        .split_whitespace()
        .map(str::to_string)
        .collect();
    assert!(!gates.is_empty(), "Makefile ci: target lists no gates");
    gates
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn collect_markdown(dir: &Path, out: &mut String) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_markdown(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "md")
            && let Ok(text) = fs::read_to_string(&path)
        {
            out.push_str(&text);
            out.push('\n');
        }
    }
}

/// AGENTS.md plus every doc surface a pointer can legitimately target.
fn documented_tree(root: &Path) -> String {
    let mut tree = String::new();
    for name in [
        "AGENTS.md",
        "README.md",
        "ROADMAP.md",
        "LIMITATIONS.md",
        "CONTRIBUTING.md",
    ] {
        let path = root.join(name);
        if let Ok(text) = fs::read_to_string(&path) {
            tree.push_str(&text);
            tree.push('\n');
        }
    }
    collect_markdown(&root.join("docs/guide/src"), &mut tree);
    tree
}

/// `docs/guide/src/...` paths referenced from AGENTS.md must exist — a
/// pointer to a page that was renamed or never created is a dangling
/// instruction.
fn referenced_doc_paths(agents: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut rest = agents;
    while let Some(pos) = rest.find("docs/guide/") {
        let tail = &rest[pos..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '`' | ')' | ',' | ';' | ':' | '\'' | '"')
            })
            .unwrap_or(tail.len());
        let candidate = tail[..end]
            .trim_end_matches(['.', ')', ',', ';', ':'])
            .to_string();
        paths.push(candidate);
        rest = &tail[end..];
    }
    paths
}

#[test]
fn every_agents_md_fact_token_is_reachable() {
    let root = repo_root();
    let tree = documented_tree(&root);
    let missing: Vec<&str> = TOKENS
        .iter()
        .copied()
        .filter(|t| !tree.contains(t))
        .collect();
    assert!(
        missing.is_empty(),
        "fact tokens from the pre-restructure AGENTS.md are no longer reachable in AGENTS.md or docs/guide/src: {missing:?}"
    );
}

#[test]
fn agents_md_keeps_every_make_ci_gate_name() {
    let agents = fs::read_to_string(repo_root().join("AGENTS.md")).expect("AGENTS.md is readable");
    let missing: Vec<String> = makefile_ci_gates()
        .into_iter()
        .filter(|g| !agents.contains(&format!("`{g}`")))
        .collect();
    assert!(
        missing.is_empty(),
        "AGENTS.md no longer names these make-ci gates: {missing:?}"
    );
}

#[test]
fn contributing_guides_name_every_make_ci_gate() {
    let root = repo_root();
    let gates = makefile_ci_gates();
    for rel in [
        "docs/guide/src/development/contributing.md",
        "docs/guide/src-zh/development/contributing.md",
    ] {
        let text = fs::read_to_string(root.join(rel)).expect("contributing guide is readable");
        let missing: Vec<&String> = gates
            .iter()
            .filter(|g| {
                let prefix = format!("- [x] `{g}`");
                !text.lines().any(|line| line.starts_with(&prefix))
            })
            .collect();
        assert!(
            missing.is_empty(),
            "{rel} no longer has a '- [x] `<gate>`' checklist row for these make-ci gates (keep its checklist in lockstep with the Makefile ci: target): {missing:?}"
        );
    }
}

#[test]
fn agents_md_doc_pointers_resolve() {
    let root = repo_root();
    let agents = fs::read_to_string(root.join("AGENTS.md")).expect("AGENTS.md is readable");
    let missing: Vec<String> = referenced_doc_paths(&agents)
        .into_iter()
        // Glob patterns ("docs/guide/src/**/*.md") describe a set, not a page.
        .filter(|p| !p.contains('*'))
        .filter(|p| !root.join(p).exists())
        .collect();
    assert!(
        missing.is_empty(),
        "AGENTS.md points at missing documentation paths: {missing:?}"
    );
}
