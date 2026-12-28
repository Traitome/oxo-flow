//! CI release-graph contract: `publish-vsix` must consume the VSIX artifact
//! the `extension` job built and tested, never publish a second, untested
//! package. The workflow is checked as text so this gate runs without a YAML
//! dependency.

use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_ci_workflow() -> String {
    let path = repo_root().join(".github/workflows/ci.yml");
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// Lines belonging to a top-level job: from its two-space `  <job>:` header
/// up to (but not including) the next two-space YAML key, or EOF.
fn job_lines<'a>(workflow: &'a str, job: &str) -> Vec<&'a str> {
    let header = format!("  {job}:");
    let mut lines = workflow.lines();
    let mut started = false;
    let mut block = Vec::new();
    for line in lines.by_ref() {
        if !started {
            if line == header {
                started = true;
                block.push(line);
            }
            continue;
        }
        if is_top_level_key(line) {
            break;
        }
        block.push(line);
    }
    assert!(started, "job `{job}` not found in .github/workflows/ci.yml");
    block
}

/// A two-space-indented YAML mapping key (`  changes:`) — job headers,
/// trigger names, and top-level keys all have this shape.
fn is_top_level_key(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("  ") else {
        return false;
    };
    if rest.starts_with(' ') || rest.is_empty() {
        return false;
    }
    let Some(key) = rest.strip_suffix(':') else {
        return false;
    };
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Continuation text of a mapping key (`needs:` / `if:` / `name:`), following
/// indented continuation lines until the indentation drops back.
fn mapping_value(block: &[&str], key: &str) -> String {
    let needle = format!("{key}:");
    let Some(start) = block
        .iter()
        .position(|line| line.trim_start().starts_with(&needle))
    else {
        return String::new();
    };
    let indent = block[start].len() - block[start].trim_start().len();
    let mut value = block[start].trim_start()[needle.len()..].trim().to_string();
    for line in &block[start + 1..] {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_indent = line.len() - line.trim_start().len();
        if line_indent <= indent {
            break;
        }
        value.push(' ');
        value.push_str(trimmed);
    }
    value
}

#[test]
fn publish_vsix_depends_on_the_extension_job_and_reuses_its_vsix() {
    let workflow = read_ci_workflow();
    let publish = job_lines(&workflow, "publish-vsix");

    let needs = mapping_value(&publish, "needs");
    let needed: Vec<&str> = needs
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    assert!(
        needed.contains(&"extension"),
        "publish-vsix must list `extension` in needs, got {needed:?}"
    );
    assert!(
        needed.contains(&"release"),
        "publish-vsix must still wait for the release job, got {needed:?}"
    );

    let condition = mapping_value(&publish, "if");
    assert!(
        condition.contains("needs.extension.result == 'success'"),
        "publish-vsix `if` must require the extension job to succeed, got: {condition}"
    );
    assert!(
        condition.contains("always()"),
        "publish-vsix must keep the always() guard so release outcomes still gate it"
    );

    let download = publish
        .iter()
        .position(|line| line.contains("actions/download-artifact@"))
        .expect("publish-vsix downloads the extension job's VSIX artifact");
    let tail = publish[download..].join("\n");
    assert!(
        tail.contains("name: vscode-extension"),
        "publish-vsix must download the `vscode-extension` artifact"
    );
}

#[test]
fn extension_job_uploads_the_vsix_artifact_fail_closed() {
    let workflow = read_ci_workflow();
    let extension = job_lines(&workflow, "extension");
    let upload = extension
        .iter()
        .position(|line| line.contains("actions/upload-artifact@"))
        .expect("extension job uploads the packaged VSIX");
    let step = extension[upload..].join("\n");
    assert!(
        step.contains("name: vscode-extension"),
        "extension job must upload the `vscode-extension` artifact"
    );
    assert!(
        step.contains("path: editors/vscode/oxo-flow-*.vsix"),
        "extension job must upload the packaged VSIX glob"
    );
    assert!(
        step.contains("if-no-files-found: error"),
        "extension job must fail closed when the VSIX is missing"
    );
}
