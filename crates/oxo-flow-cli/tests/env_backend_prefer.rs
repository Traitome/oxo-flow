//! Issue #1605: explicit environment backend priority/fallback
//! (`environment.prefer`, `[cluster] environment_prefer`, `OXO_FLOW_ENV_PREFER`),
//! E026 ambiguity validation, capability preflight, and selected-backend
//! provenance.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn write(dir: &Path, name: &str, body: &str) {
    fs::write(dir.join(name), body).unwrap();
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A workflow declaring two non-equivalent backends with an explicit
/// `prefer` order (docker first, conda fallback).
const PREFER_WF: &str = r#"
[workflow]
name = "prefer"
version = "1.0"

[[rules]]
name = "align"
environment = { conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04", prefer = ["docker", "conda"] }
output = ["align.txt"]
shell = "echo aligned > align.txt"
"#;

/// Same two backends without a `prefer` order: ambiguous, E026.
const AMBIGUOUS_WF: &str = r#"
[workflow]
name = "ambiguous"
version = "1.0"

[[rules]]
name = "align"
environment = { conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04" }
output = ["align.txt"]
shell = "echo aligned > align.txt"
"#;

/// A rule whose author `prefer` selects the always-available system backend:
/// deterministic execution on every host.
const SYSTEM_FALLBACK_WF: &str = r#"
[workflow]
name = "sysfallback"
version = "1.0"

[[rules]]
name = "r"
environment = { conda = "bioconda::samtools=1.21", prefer = ["system"] }
output = ["out.txt"]
shell = "echo ok > out.txt"
"#;

/// A workflow whose author `prefer` selects pixi when usable and falls back
/// to the always-available host shell otherwise.
const PIXI_FALLBACK_WF: &str = r#"
[workflow]
name = "prefer-pixi"
version = "1.0"

[[rules]]
name = "r"
environment = { pixi = "envs/pixi.toml", prefer = ["pixi", "system"] }
output = ["out.txt"]
shell = "echo pixi > out.txt"
"#;

/// Create an executable `pixi` shim in `bin_dir` that answers `--version` /
/// `install`, and executes the wrapped `pixi run ... bash -c <cmd>` command.
#[cfg(unix)]
fn write_fake_pixi(bin_dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let path = bin_dir.join("pixi");
    fs::write(
        &path,
        "#!/bin/sh\n\
case \"$1\" in\n\
  --version) echo \"pixi 0.0-fake\"; exit 0 ;;\n\
  install) exit 0 ;;\n\
  run)\n\
    shift\n\
    while [ $# -gt 0 ]; do\n\
      case \"$1\" in\n\
        --as-is) shift ;;\n\
        --manifest-path) shift 2 ;;\n\
        *) break ;;\n\
      esac\n\
    done\n\
    exec \"$@\"\n\
    ;;\n\
  *) exit 0 ;;\n\
esac\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

/// A `docker` shim whose CLI answers `--version` but whose daemon probe
/// (`docker info`) fails — the classic "CLI installed, daemon unreachable"
/// host state.
#[cfg(unix)]
fn write_fake_docker_without_daemon(bin_dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let path = bin_dir.join("docker");
    fs::write(
        &path,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"Docker 0.0\"; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

/// A `docker` shim reproducing Docker 26.1.3 with a permission-denied socket
/// (issue #1632): `--version` succeeds and `docker info --format
/// "{{.ServerVersion}}"` exits 0 with an empty line, while every other
/// subcommand fails.
#[cfg(unix)]
fn write_fake_docker_with_empty_info(bin_dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let path = bin_dir.join("docker");
    fs::write(
        &path,
        "#!/bin/sh\n\
if [ \"$1\" = \"--version\" ]; then echo \"Docker version 26.1.3\"; exit 0; fi\n\
if [ \"$1\" = \"info\" ]; then printf '\\n'; exit 0; fi\n\
exit 1\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

/// A `conda` shim that answers `conda --version`: makes conda the only
/// usable backend on a minimal test PATH.
#[cfg(unix)]
fn write_fake_conda(bin_dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let path = bin_dir.join("conda");
    fs::write(
        &path,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"conda 0.0-fake\"; exit 0; fi\nexit 0\n",
    )
    .unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

/// Write a backend shim that either answers `--version` (usable) or always
/// exits 1 (unavailable), shadowing any real binary later on PATH.
#[cfg(unix)]
fn write_backend_shim(bin_dir: &Path, binary: &str, available: bool) {
    use std::os::unix::fs::PermissionsExt;
    let path = bin_dir.join(binary);
    let script = if available {
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"{binary} 0.0-fake\"; exit 0; fi\nexit 0\n"
        )
    } else {
        "#!/bin/sh\nexit 1\n".to_string()
    };
    fs::write(&path, script).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

/// Minimal PATH with the shim directory first, keeping `/usr/bin:/bin` for
/// the shell the executor spawns.
#[cfg(unix)]
fn shim_path(bin_dir: &Path) -> String {
    format!("{}:/usr/bin:/bin", bin_dir.display())
}

/// A backend probe shim that records every invocation in `log` and exits 1.
/// Used to assert a command performed no backend-availability probing.
#[cfg(unix)]
fn write_probe_shim(bin_dir: &Path, binary: &str, log: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let path = bin_dir.join(binary);
    let script = format!(
        "#!/bin/sh\nprintf '%s %s\\n' '{binary}' \"$*\" >> '{}'\nexit 1\n",
        log.display()
    );
    fs::write(&path, script).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
}

#[test]
fn validate_reports_selected_backend_and_candidates() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], true, "{v}");
    let envs = v["environments"].as_array().expect("environments array");
    assert_eq!(envs.len(), 1, "{v}");
    assert_eq!(envs[0]["rule"], "align");
    assert_eq!(envs[0]["backend"], "docker");
    assert_eq!(
        envs[0]["candidates"],
        serde_json::json!(["docker", "conda"])
    );

    // Human output shows the selection summary and the priority order.
    let out = oxo()
        .args(["validate", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("environments: docker=1"), "{err}");
    assert!(
        err.contains("align: docker (candidates: docker, conda)"),
        "{err}"
    );
}

#[test]
fn ambiguous_multi_backend_without_prefer_fails_validate_dry_run_and_run() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", AMBIGUOUS_WF);

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "validate must reject E026");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], false, "{v}");
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["code"] == "E026"),
        "E026 must be reported: {v}"
    );

    // The same gate fails closed at plan time for dry-run and run — never
    // silently pick a backend by source order.
    for cmd in ["dry-run", "run"] {
        let out = oxo()
            .args([cmd, "w.oxoflow"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{cmd} must reject the ambiguous spec"
        );
        let err = stderr(&out);
        assert!(
            err.contains("ambiguous environment backend"),
            "{cmd}: {err}"
        );
        assert!(err.contains("prefer"), "{cmd}: {err}");
    }
    assert!(!dir.path().join("align.txt").exists());
}

#[test]
#[cfg(unix)]
fn dry_run_shows_resolver_selected_backend_and_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_fake_pixi(fake_bin.path());
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    write(dir.path(), "envs/pixi.toml", "[project]\nname = \"live\"\n");
    write(dir.path(), "w.oxoflow", PIXI_FALLBACK_WF);
    let path_with = format!("{}:/usr/bin:/bin", fake_bin.path().display());
    let path_without = "/usr/bin:/bin";

    // With a usable pixi on PATH the resolver selects pixi.
    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", &path_with)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "pixi", "{v}");
    assert_eq!(
        v["plan"][0]["environment_candidates"],
        serde_json::json!(["pixi", "system"]),
        "{v}"
    );
    assert!(v["plan"][0].get("environment_unavailable").is_none(), "{v}");
    assert_eq!(v["rules"][0]["environment"], "pixi", "{v}");

    // Without pixi the resolver falls back to the next usable candidate.
    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", path_without)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "system", "{v}");
    assert!(v["plan"][0].get("environment_unavailable").is_none(), "{v}");

    // Human listing names the selected backend and candidate order.
    let out = oxo()
        .args(["dry-run", "w.oxoflow"])
        .env("PATH", &path_with)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("env=pixi (candidates: pixi, system)"), "{err}");
}

#[test]
fn dry_run_marks_unavailable_when_no_candidate_is_usable() {
    let dir = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);
    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", empty.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment_unavailable"], true, "{v}");
    assert_eq!(v["rules"][0]["environment_unavailable"], true, "{v}");
}

#[test]
fn operator_exclusion_fails_validate_dry_run_and_run() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("OXO_FLOW_ENV_PREFER", "venv")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "validate must fail on exclusion");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], false, "{v}");
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["code"] == "E026"
                && e["message"]
                    .as_str()
                    .unwrap()
                    .contains("operator backend preference")),
        "{v}"
    );

    for cmd in ["dry-run", "run"] {
        let out = oxo()
            .args([cmd, "w.oxoflow"])
            .env("OXO_FLOW_ENV_PREFER", "venv")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{cmd} must fail on exclusion");
        assert!(
            stderr(&out).contains("operator backend preference"),
            "{cmd}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn modules_combined_with_prefer_still_fails_every_surface() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "mods"
version = "1.0"

[[rules]]
name = "r"
environment = { modules = ["gcc/11.2"], conda = "bioconda::samtools=1.21", prefer = ["conda"] }
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "modules+conda must fail validate");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], false, "{v}");
    assert!(
        v["errors"].as_array().unwrap().iter().any(|e| {
            e["code"] == "E026"
                && e["message"]
                    .as_str()
                    .unwrap()
                    .contains("environment.modules is combined")
        }),
        "{v}"
    );
    for cmd in ["dry-run", "run"] {
        let out = oxo()
            .args([cmd, "w.oxoflow"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{cmd} must fail modules+conda");
        assert!(
            stderr(&out).contains("environment.modules is combined"),
            "{cmd}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn env_check_accepts_environmentless_rule_under_operator_preference() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "plain"
version = "1.0"

[[rules]]
name = "r"
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("OXO_FLOW_ENV_PREFER", "pixi")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], true, "{v}");
    assert_eq!(v["rules"][0]["backend"], "system", "{v}");
}

#[test]
fn operator_override_reorders_and_restricts_validation_and_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("OXO_FLOW_ENV_PREFER", "conda")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["environments"][0]["backend"], "conda", "{v}");
    assert_eq!(
        v["environments"][0]["candidates"],
        serde_json::json!(["conda"]),
        "{v}"
    );

    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("OXO_FLOW_ENV_PREFER", "conda")
        .env("PATH", empty.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "conda", "{v}");
    assert!(v["plan"][0].get("environment_candidates").is_none(), "{v}");

    // An invalid operator list is rejected with the variable named.
    let out = oxo()
        .args(["dry-run", "w.oxoflow"])
        .env("OXO_FLOW_ENV_PREFER", "bogus")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("OXO_FLOW_ENV_PREFER"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn run_preflight_fails_closed_when_no_candidate_is_usable() {
    let dir = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", empty.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "run must fail before executing rules"
    );
    let err = stderr(&out);
    assert!(
        err.contains("no usable environment backend among [docker, conda]"),
        "{err}"
    );
    assert!(err.contains("docker: docker is not installed"), "{err}");
    assert!(err.contains("conda: conda is not installed"), "{err}");
    assert!(err.contains("no rules were run"), "{err}");
    assert!(err.contains("candidates = [docker, conda]"), "{err}");
    assert!(!dir.path().join("align.txt").exists());
}

#[test]
fn run_records_selected_backend_in_checkpoint_and_report() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", SYSTEM_FALLBACK_WF);

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path().join("out.txt").exists());

    let ck_path = dir.path().join(".oxo-flow/checkpoint.json");
    let ck: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&ck_path).unwrap()).unwrap();
    assert_eq!(ck["rule_runs"]["r"]["selected_backend"], "system", "{ck}");

    // The report's provenance section names the actually selected backend.
    let out = oxo()
        .args(["report", "w.oxoflow", "-f", "json", "-o", "-"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let report = stdout(&out);
    assert!(
        report.contains("Selected backend r"),
        "report must record the selected backend: {report}"
    );
}

#[test]
#[cfg(unix)]
fn host_capability_backend_switch_invalidates_completed_rule() {
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_fake_pixi(fake_bin.path());
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    write(dir.path(), "envs/pixi.toml", "[project]\nname = \"live\"\n");
    write(dir.path(), "w.oxoflow", PIXI_FALLBACK_WF);
    let path_with = format!("{}:/usr/bin:/bin", fake_bin.path().display());
    let path_without = "/usr/bin:/bin";

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path_with)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let ck_path = dir.path().join(".oxo-flow/checkpoint.json");
    let ck: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&ck_path).unwrap()).unwrap();
    assert_eq!(ck["rule_runs"]["r"]["selected_backend"], "pixi", "{ck}");

    let dry = |path: &str| -> serde_json::Value {
        let out = oxo()
            .args(["dry-run", "w.oxoflow", "--json"])
            .env("PATH", path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        serde_json::from_str(&stdout(&out)).unwrap()
    };

    // Same host capability: the completed rule is reused.
    let same = dry(&path_with);
    assert_eq!(same["plan"][0]["status"], "skip", "{same}");
    assert_eq!(same["plan"][0]["environment"], "pixi", "{same}");

    // pixi disappears from PATH: the resolver selects `system` instead, so
    // the completed rule is invalidated like any other environment change.
    let changed = dry(path_without);
    assert_eq!(changed["plan"][0]["environment"], "system", "{changed}");
    assert!(
        changed["plan"][0]["status"] != "skip",
        "host backend switch must invalidate the completed rule: {changed}"
    );

    // Executing under the new backend updates the recorded selection.
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", path_without)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let ck: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&ck_path).unwrap()).unwrap();
    assert_eq!(ck["rule_runs"]["r"]["selected_backend"], "system", "{ck}");
}

#[test]
#[cfg(unix)]
fn lock_identity_tracks_selected_backend_and_run_locked_fails_on_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_fake_pixi(fake_bin.path());
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    write(dir.path(), "envs/pixi.toml", "[project]\nname = \"live\"\n");
    write(dir.path(), "envs/pixi.lock", "version: 6\n");
    write(dir.path(), "w.oxoflow", PIXI_FALLBACK_WF);
    let path_with = format!("{}:/usr/bin:/bin", fake_bin.path().display());
    let path_without = "/usr/bin:/bin";

    // Lock generated with pixi usable pins a pixi-attributed identity.
    let out = oxo()
        .args(["lock", "w.oxoflow"])
        .env("PATH", &path_with)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let lock = fs::read_to_string(dir.path().join("oxo-flow.lock")).unwrap();
    assert!(
        lock.contains("pixi|sha256:"),
        "lock must pin a resolved pixi identity: {lock}"
    );
    assert!(!lock.contains("system|unavailable"), "{lock}");

    // Same host capability: lock --check passes.
    let out = oxo()
        .args(["lock", "--check", "w.oxoflow"])
        .env("PATH", &path_with)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    // A host where pixi is missing would fall back to system: run --locked
    // must fail closed instead of silently executing a different backend.
    let out = oxo()
        .args(["run", "--locked", "w.oxoflow"])
        .env("PATH", path_without)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "fallback under --locked must fail");
    let err = stderr(&out);
    assert!(err.contains("LOCK-"), "{err}");
    assert!(!dir.path().join("out.txt").exists());
}

/// Writer for a fake `docker` shim placed on a test `PATH`.
#[cfg(unix)]
type DockerShimWriter = fn(&Path);

#[test]
#[cfg(unix)]
fn docker_daemon_unreachable_falls_back_to_declared_candidate() {
    let shims: [(&str, DockerShimWriter); 2] = [
        ("non-zero info", write_fake_docker_without_daemon),
        ("empty info stdout", write_fake_docker_with_empty_info),
    ];
    for (label, write_shim) in shims {
        let dir = tempfile::tempdir().unwrap();
        let fake_bin = tempfile::tempdir().unwrap();
        write_shim(fake_bin.path());
        write(
            dir.path(),
            "w.oxoflow",
            r#"
[workflow]
name = "docker-down"
version = "1.0"

[[rules]]
name = "r"
environment = { docker = "ubuntu:22.04", prefer = ["docker", "system"] }
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
        );
        let path = format!("{}:/usr/bin:/bin", fake_bin.path().display());
        let out = oxo()
            .args(["dry-run", "w.oxoflow", "--json"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}: {}", stderr(&out));
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(
            v["plan"][0]["environment"], "system",
            "{label}: a docker CLI without a reachable daemon must not be selected as usable: {v}"
        );
        assert!(
            v["plan"][0].get("environment_unavailable").is_none(),
            "{label}: {v}"
        );
    }
}

#[test]
#[cfg(unix)]
fn docker_empty_server_version_marks_environment_unavailable() {
    // Issue #1632: `docker info --format "{{.ServerVersion}}"` can exit 0
    // with empty stdout on a permission-denied socket. env list/check and
    // dry-run must agree that docker is unavailable and run must fail before
    // executing `docker run`.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_fake_docker_with_empty_info(fake_bin.path());
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "docker-empty-info"
version = "1.0"

[[rules]]
name = "r"
environment = { docker = "ubuntu:22.04" }
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    let path = format!("{}:/usr/bin:/bin", fake_bin.path().display());

    // Global `env list` must not advertise docker as available.
    let out = oxo()
        .args(["env", "list", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        !v["backends"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["name"] == "docker"),
        "docker with an empty ServerVersion must not be listed available: {v}"
    );

    // dry-run marks the docker-only rule unavailable.
    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment_unavailable"], true, "{v}");
    assert_eq!(v["rules"][0]["environment_unavailable"], true, "{v}");

    // env check fails with the daemon-unreachable diagnosis.
    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "env check must fail");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], false, "{v}");
    assert_eq!(v["rules"][0]["ok"], false, "{v}");
    assert!(
        v["rules"][0]["error"]
            .as_str()
            .unwrap()
            .contains("daemon is not reachable"),
        "{v}"
    );

    // run preflight fails closed before spawning `docker run`.
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "run must fail before executing rules"
    );
    assert!(
        stderr(&out).contains("daemon is not reachable"),
        "{}",
        stderr(&out)
    );
    assert!(!dir.path().join("out.txt").exists());
}

#[test]
fn hook_container_env_follows_resolver_selection() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "hook-env"
version = "1.0"

[[rules]]
name = "r"
environment = { docker = "ubuntu:22.04", prefer = ["docker", "system"] }
output = ["out.txt"]
shell = "echo hi > out.txt"
on_success = "if [ -n \"$DOCKER_HOST\" ]; then echo set > hook.txt; else echo unset > hook.txt; fi"
"#,
    );
    // Operator forces the non-container backend: the hook must not receive
    // container-daemon ambient variables (issue #1605).
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("OXO_FLOW_ENV_PREFER", "system")
        .env("DOCKER_HOST", "tcp://sentinel.example:2376")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(dir.path().join("hook.txt"))
            .unwrap()
            .trim(),
        "unset"
    );
}

#[test]
fn gpu_passthrough_rejected_when_effective_selection_is_not_docker() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "gpu-prefer"
version = "1.0"

[[rules]]
name = "r"
environment = { docker = "ubuntu:22.04", gpus = "all", prefer = ["docker", "system"] }
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("OXO_FLOW_ENV_PREFER", "system")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "validate must reject gpus on system");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], false, "{v}");
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| { e["code"] == "E002" && e["message"].as_str().unwrap().contains("gpus") }),
        "{v}"
    );
    for cmd in ["dry-run", "run"] {
        let out = oxo()
            .args([cmd, "w.oxoflow"])
            .env("OXO_FLOW_ENV_PREFER", "system")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{cmd} must reject gpus on system");
        assert!(
            stderr(&out).contains("selected backend is 'system'"),
            "{cmd}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn excluded_pixi_manifest_does_not_fail_validate_dry_run_or_run() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "excluded-pixi"
version = "1.0"

[[rules]]
name = "r"
environment = { pixi = "envs/missing.toml", prefer = ["system"] }
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], true, "{v}");
    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["env_manifest_issues"].as_array().unwrap().len(), 0, "{v}");
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn lock_generation_and_check_fail_closed_on_operator_exclusion() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "lock-exclusion"
version = "1.0"

[[rules]]
name = "r"
environment = { conda = "bioconda::samtools=1.21" }
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    for args in [
        vec!["lock", "w.oxoflow"],
        vec!["lock", "--check", "w.oxoflow"],
    ] {
        let out = oxo()
            .args(&args)
            .env("OXO_FLOW_ENV_PREFER", "pixi")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?} must fail on exclusion");
        assert!(
            stderr(&out).contains("operator backend preference"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
}

#[test]
fn env_group_missing_pixi_manifest_fails_consistently() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "group-pixi"
version = "1.0"

[env_groups.g]
pixi = "envs/missing.toml"

[[rules]]
name = "r"
env_group = "g"
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "validate must fail on env_group pixi"
    );
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["code"] == "E019"),
        "{v}"
    );
    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "dry-run must fail on env_group pixi");
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail on env_group pixi");
}

#[test]
fn preflight_dedup_does_not_skip_distinct_specs_sharing_selected_backend() {
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_fake_conda(fake_bin.path());
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    write(
        dir.path(),
        "envs/a.yaml",
        "name: a\ndependencies:\n  - samtools=1.21\n",
    );
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "dedup"
version = "1.0"

[[rules]]
name = "r1"
environment = { conda = "envs/a.yaml", prefer = ["conda", "system"] }
output = ["a.txt"]
shell = "echo a > a.txt"

[[rules]]
name = "r2"
depends_on = ["r1"]
environment = { conda = "envs/missing.yaml", prefer = ["conda", "system"] }
output = ["b.txt"]
shell = "echo b > b.txt"
"#,
    );
    let path = format!("{}:/usr/bin:/bin", fake_bin.path().display());
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "run must validate every distinct spec even when the selected backend matches"
    );
    let err = stderr(&out);
    assert!(err.contains("missing.yaml"), "{err}");
    assert!(err.contains("create the environment file"), "{err}");
}

#[test]
fn validate_gpu_selection_is_static_while_host_fallback_gates_execution() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "gpu-host"
version = "1.0"

[[rules]]
name = "r"
environment = { docker = "ubuntu:22.04", conda = "bioconda::samtools=1.21", gpus = "all", prefer = ["docker", "conda"] }
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    let fake_bin = tempfile::tempdir().unwrap();
    write_fake_conda(fake_bin.path());
    let conda_only_path = format!("{}", fake_bin.path().display());

    // Static validate: author prefer selects docker, no host probing → clean,
    // even though only conda is usable on this host.
    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("PATH", &conda_only_path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], true, "{v}");
    assert_eq!(v["environments"][0]["backend"], "docker", "{v}");

    // Host-aware gates fail closed: the resolver would fall back to conda,
    // which cannot honor gpus.
    for cmd in ["dry-run", "run"] {
        let out = oxo()
            .args([cmd, "w.oxoflow"])
            .env("PATH", &conda_only_path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{cmd} must reject host conda fallback for gpus"
        );
        assert!(
            stderr(&out).contains("selected backend is 'conda'"),
            "{cmd}: {}",
            stderr(&out)
        );
    }
    let out = oxo()
        .args([
            "cluster",
            "submit",
            "w.oxoflow",
            "-b",
            "slurm",
            "-o",
            "sched",
            "--dry-run",
        ])
        .env("PATH", &conda_only_path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "cluster submit must reject host conda fallback for gpus"
    );
    assert!(
        stderr(&out).contains("selected backend is 'conda'"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn cluster_submit_and_lock_reject_gpus_under_operator_non_docker_selection() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "gpu-ops"
version = "1.0"

[[rules]]
name = "r"
environment = { docker = "ubuntu:22.04", gpus = "all", prefer = ["docker", "system"] }
output = ["out.txt"]
shell = "echo hi > out.txt"
"#,
    );
    let out = oxo()
        .args([
            "cluster",
            "submit",
            "w.oxoflow",
            "-b",
            "slurm",
            "-o",
            "sched",
            "--dry-run",
        ])
        .env("OXO_FLOW_ENV_PREFER", "system")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "cluster submit must reject gpus when operator selects system"
    );
    assert!(
        stderr(&out).contains("selected backend is 'system'"),
        "{}",
        stderr(&out)
    );

    // Lock generation and `--check` both fail closed under the operator
    // selection that cannot honor gpus.
    for args in [
        vec!["lock", "w.oxoflow"],
        vec!["lock", "--check", "w.oxoflow"],
    ] {
        let out = oxo()
            .args(&args)
            .env("OXO_FLOW_ENV_PREFER", "system")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "lock must reject gpus under operator system: {args:?}"
        );
        assert!(
            stderr(&out).contains("selected backend is 'system'"),
            "{args:?}: {}",
            stderr(&out)
        );
    }
}

/// Workflow whose preferred conda candidate points at a missing YAML and
/// falls back (or not) to the next candidate. Used by the issue #1649 tests.
const MISSING_CONDA_FALLBACK_WF: &str = r#"
[workflow]
name = "missing-conda-fallback"
version = "1.0"

[[rules]]
name = "r"
environment = { conda = "envs/missing.yaml", prefer = ["conda", "system"] }
output = ["out.txt"]
shell = "echo ok > out.txt"
"#;

#[test]
#[cfg(unix)]
fn unselected_conda_fallback_manifest_does_not_fail_any_surface() {
    // Issue #1649: conda is preferred but unavailable on this host, so
    // `system` is the candidate in contention and the missing conda YAML
    // would never be used. validate, dry-run, env check, and run must agree
    // and select `system`.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_backend_shim(fake_bin.path(), "conda", false);
    write(dir.path(), "w.oxoflow", MISSING_CONDA_FALLBACK_WF);
    let path = shim_path(fake_bin.path());

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], true, "{v}");

    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "system", "{v}");
    assert_eq!(v["env_manifest_issues"].as_array().unwrap().len(), 0, "{v}");

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], true, "{v}");
    assert_eq!(v["rules"][0]["backend"], "system", "{v}");

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path().join("out.txt").exists());
}

#[test]
#[cfg(unix)]
fn selected_conda_manifest_defect_fails_closed_on_every_surface() {
    // Issue #1649: with conda usable it is the selected candidate, so its
    // missing YAML must fail closed on validate, dry-run, env check, and run
    // rather than silently falling back.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_backend_shim(fake_bin.path(), "conda", true);
    write(dir.path(), "w.oxoflow", MISSING_CONDA_FALLBACK_WF);
    let path = shim_path(fake_bin.path());

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "validate must fail on selected conda"
    );
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], false, "{v}");
    assert!(
        v["errors"].as_array().unwrap().iter().any(|e| {
            e["code"] == "E019"
                && e["message"].as_str().unwrap().contains("envs/missing.yaml")
                && e["message"]
                    .as_str()
                    .unwrap()
                    .contains("conda environment file")
        }),
        "{v}"
    );

    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "dry-run must fail on selected conda");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    let issues = v["env_manifest_issues"].as_array().unwrap();
    assert_eq!(issues.len(), 1, "{v}");
    assert_eq!(issues[0]["backend"], "conda", "{v}");
    assert!(
        issues[0]["spec"]
            .as_str()
            .unwrap()
            .contains("envs/missing.yaml"),
        "{v}"
    );
    assert!(
        stderr(&out).contains("missing or invalid"),
        "{}",
        stderr(&out)
    );

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "env check must fail on selected conda"
    );
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], false, "{v}");
    assert_eq!(v["rules"][0]["ok"], false, "{v}");
    assert!(
        v["rules"][0]["error"]
            .as_str()
            .unwrap()
            .contains("envs/missing.yaml"),
        "{v}"
    );

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail on selected conda");
    let err = stderr(&out);
    assert!(err.contains("envs/missing.yaml"), "{err}");
    assert!(err.contains("create the environment file"), "{err}");
    assert!(!dir.path().join("out.txt").exists());
}

#[test]
#[cfg(unix)]
fn missing_conda_manifest_falls_back_to_usable_mamba() {
    // Issue #1649: conda is unavailable and its YAML is missing; mamba is the
    // candidate actually in contention and its valid YAML must let
    // validate/dry-run/env check proceed.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_backend_shim(fake_bin.path(), "conda", false);
    write_backend_shim(fake_bin.path(), "mamba", true);
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    write(
        dir.path(),
        "envs/tools.yaml",
        "name: tools\ndependencies:\n  - samtools=1.21\n",
    );
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "conda-mamba-fallback"
version = "1.0"

[[rules]]
name = "r"
environment = { conda = "envs/missing.yaml", mamba = "envs/tools.yaml", prefer = ["conda", "mamba"] }
output = ["out.txt"]
shell = "echo ok > out.txt"
"#,
    );
    let path = shim_path(fake_bin.path());

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], true, "{v}");

    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "mamba", "{v}");
    assert_eq!(v["env_manifest_issues"].as_array().unwrap().len(), 0, "{v}");

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], true, "{v}");
    assert_eq!(v["rules"][0]["backend"], "mamba", "{v}");
}

#[test]
#[cfg(unix)]
fn operator_override_excludes_candidate_with_bad_manifest() {
    // Issue #1649: conda is usable but its YAML is bad; an operator
    // preference that excludes it (mamba or system) must succeed on every
    // surface because the bad candidate is never in contention.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_backend_shim(fake_bin.path(), "conda", true);
    write_backend_shim(fake_bin.path(), "mamba", true);
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    write(
        dir.path(),
        "envs/tools.yaml",
        "name: tools\ndependencies:\n  - samtools=1.21\n",
    );
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "operator-exclude-bad"
version = "1.0"

[[rules]]
name = "r"
environment = { conda = "envs/missing.yaml", mamba = "envs/tools.yaml", prefer = ["conda", "mamba"] }
output = ["out.txt"]
shell = "echo ok > out.txt"
"#,
    );
    let path = shim_path(fake_bin.path());

    for override_list in ["mamba", "system"] {
        let out = oxo()
            .args(["validate", "--json", "w.oxoflow"])
            .env("PATH", &path)
            .env("OXO_FLOW_ENV_PREFER", override_list)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{override_list} validate: {}",
            stderr(&out)
        );

        let out = oxo()
            .args(["dry-run", "w.oxoflow", "--json"])
            .env("PATH", &path)
            .env("OXO_FLOW_ENV_PREFER", override_list)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{override_list} dry-run: {}",
            stderr(&out)
        );
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(v["plan"][0]["environment"], override_list, "{v}");
        assert_eq!(v["env_manifest_issues"].as_array().unwrap().len(), 0, "{v}");

        let out = oxo()
            .args(["env", "check", "w.oxoflow", "--json"])
            .env("PATH", &path)
            .env("OXO_FLOW_ENV_PREFER", override_list)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{override_list} env check: {}",
            stderr(&out)
        );
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(v["all_ok"], true, "{v}");
        assert_eq!(v["rules"][0]["backend"], override_list, "{v}");
    }

    // `system` executes deterministically with the fake binaries present.
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_ENV_PREFER", "system")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path().join("out.txt").exists());
}

#[test]
#[cfg(unix)]
fn no_usable_fallback_still_reports_the_static_defect() {
    // Issue #1649: when no candidate is host-usable, the static defect still
    // wins over the bare "no usable backend" diagnosis on every surface.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_backend_shim(fake_bin.path(), "conda", false);
    write_backend_shim(fake_bin.path(), "mamba", false);
    write_backend_shim(fake_bin.path(), "micromamba", false);
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    write(
        dir.path(),
        "envs/tools.yaml",
        "name: tools\ndependencies:\n  - samtools=1.21\n",
    );
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "no-usable-fallback"
version = "1.0"

[[rules]]
name = "r"
environment = { conda = "envs/missing.yaml", mamba = "envs/tools.yaml", prefer = ["conda", "mamba"] }
output = ["out.txt"]
shell = "echo ok > out.txt"
"#,
    );
    let path = shim_path(fake_bin.path());

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "validate must fail on static defect");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["errors"].as_array().unwrap().iter().any(|e| {
            e["code"] == "E019" && e["message"].as_str().unwrap().contains("envs/missing.yaml")
        }),
        "{v}"
    );

    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "dry-run must fail on static defect");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["env_manifest_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["spec"].as_str().unwrap().contains("envs/missing.yaml")),
        "{v}"
    );

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "env check must fail on static defect"
    );
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["rules"][0]["error"]
            .as_str()
            .unwrap()
            .contains("envs/missing.yaml"),
        "{v}"
    );

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail on static defect");
    let err = stderr(&out);
    assert!(err.contains("envs/missing.yaml"), "{err}");
    assert!(!dir.path().join("out.txt").exists());
}

fn pixi_fallback_wf(prefer: &[&str]) -> String {
    let prefer = prefer
        .iter()
        .map(|b| format!("\"{b}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"
[workflow]
name = "pixi-fallback"
version = "1.0"

[[rules]]
name = "r"
environment = {{ pixi = "envs/missing.toml", prefer = [{prefer}] }}
output = ["out.txt"]
shell = "echo ok > out.txt"
"#
    )
}

#[test]
#[cfg(unix)]
fn unselected_pixi_fallback_manifest_does_not_fail_any_surface() {
    // Issue #1649: pixi is an eligible candidate (author prefer or host
    // fallback) but is not the one in contention — `system` wins either
    // because it is listed first or because pixi is unavailable on this
    // host. validate/dry-run's pixi-manifest preflight must use the same
    // selection logic as run/env check and stay green.
    let cases = [
        // (prefer list, whether pixi is shadowed as unavailable)
        (vec!["system", "pixi"], None),
        (vec!["pixi", "system"], Some(false)),
    ];
    for (prefer, pixi_available) in cases {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "w.oxoflow", &pixi_fallback_wf(&prefer));
        let fake_bin = tempfile::tempdir().unwrap();
        let path = match pixi_available {
            Some(available) => {
                write_backend_shim(fake_bin.path(), "pixi", available);
                shim_path(fake_bin.path())
            }
            None => std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string()),
        };

        let out = oxo()
            .args(["validate", "--json", "w.oxoflow"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{prefer:?} validate: {}",
            stderr(&out)
        );
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(v["valid"], true, "{prefer:?}: {v}");

        let out = oxo()
            .args(["dry-run", "w.oxoflow", "--json"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{prefer:?} dry-run: {}", stderr(&out));
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(v["plan"][0]["environment"], "system", "{prefer:?}: {v}");
        assert_eq!(
            v["env_manifest_issues"].as_array().unwrap().len(),
            0,
            "{prefer:?}: {v}"
        );

        let out = oxo()
            .args(["env", "check", "w.oxoflow", "--json"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{prefer:?} env check: {}",
            stderr(&out)
        );
        let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert_eq!(v["all_ok"], true, "{prefer:?}: {v}");
        assert_eq!(v["rules"][0]["backend"], "system", "{prefer:?}: {v}");

        let out = oxo()
            .args(["run", "w.oxoflow"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{prefer:?} run: {}", stderr(&out));
        assert!(dir.path().join("out.txt").exists());
    }
}

#[test]
#[cfg(unix)]
fn selected_pixi_manifest_defect_fails_closed_on_every_surface() {
    // Issue #1649: when pixi is usable it is the selected candidate, so its
    // missing manifest fails validate, dry-run, env check, and run alike.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_backend_shim(fake_bin.path(), "pixi", true);
    write(
        dir.path(),
        "w.oxoflow",
        &pixi_fallback_wf(&["pixi", "system"]),
    );
    let path = shim_path(fake_bin.path());

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "validate must fail on selected pixi");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["errors"].as_array().unwrap().iter().any(|e| {
            e["code"] == "E019" && e["message"].as_str().unwrap().contains("envs/missing.toml")
        }),
        "{v}"
    );

    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "dry-run must fail on selected pixi");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["env_manifest_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["spec"].as_str().unwrap().contains("envs/missing.toml")),
        "{v}"
    );

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "env check must fail on selected pixi"
    );
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["rules"][0]["error"]
            .as_str()
            .unwrap()
            .contains("envs/missing.toml"),
        "{v}"
    );

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail on selected pixi");
    let err = stderr(&out);
    assert!(err.contains("envs/missing.toml"), "{err}");
    assert!(!dir.path().join("out.txt").exists());
}

#[test]
#[cfg(unix)]
fn operator_override_excluding_bad_pixi_manifest_succeeds_on_all_surfaces() {
    // Issue #1649: pixi is available and selected by author prefer, but its
    // manifest is missing. An operator override to `system` excludes it from
    // contention, so validate/dry-run/run/env check all succeed.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    write_backend_shim(fake_bin.path(), "pixi", true);
    write(
        dir.path(),
        "w.oxoflow",
        &pixi_fallback_wf(&["pixi", "system"]),
    );
    let path = shim_path(fake_bin.path());

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_ENV_PREFER", "system")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "validate: {}", stderr(&out));

    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .env("OXO_FLOW_ENV_PREFER", "system")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "dry-run: {}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "system", "{v}");
    assert_eq!(v["env_manifest_issues"].as_array().unwrap().len(), 0, "{v}");

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .env("OXO_FLOW_ENV_PREFER", "system")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "env check: {}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], true, "{v}");
    assert_eq!(v["rules"][0]["backend"], "system", "{v}");

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_ENV_PREFER", "system")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "run: {}", stderr(&out));
    assert!(dir.path().join("out.txt").exists());
}

#[test]
#[cfg(unix)]
fn validate_does_not_probe_backends_when_no_static_spec_file_is_declared() {
    // Issue #1649 review: static spec-file preflight must not make a plain
    // `validate` spawn availability probes (mamba/micromamba/apptainer from
    // resolver construction, or docker/conda from candidate contention) for
    // environments with no statically checkable file: container-only,
    // single-candidate conda with an existing YAML (no probe needed for a
    // sole contender), and multi-candidate inline conda + docker.
    let dir = tempfile::tempdir().unwrap();
    let fake_bin = tempfile::tempdir().unwrap();
    let log = dir.path().join("probes.log");
    for binary in [
        "conda",
        "mamba",
        "micromamba",
        "docker",
        "singularity",
        "apptainer",
        "pixi",
    ] {
        write_probe_shim(fake_bin.path(), binary, &log);
    }
    fs::create_dir_all(dir.path().join("envs")).unwrap();
    write(
        dir.path(),
        "envs/tools.yaml",
        "name: tools\ndependencies:\n  - samtools=1.21\n",
    );
    write(
        dir.path(),
        "w.oxoflow",
        r#"
[workflow]
name = "no-probe"
version = "1.0"

[[rules]]
name = "docker_only"
environment = { docker = "ubuntu:22.04" }
output = ["docker.txt"]
shell = "echo docker > docker.txt"

[[rules]]
name = "conda_only"
environment = { conda = "envs/tools.yaml" }
output = ["conda.txt"]
shell = "echo conda > conda.txt"

[[rules]]
name = "inline_mixed"
environment = { conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04", prefer = ["docker", "conda"] }
output = ["mixed.txt"]
shell = "echo mixed > mixed.txt"
"#,
    );
    let path = shim_path(fake_bin.path());
    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let probes = fs::read_to_string(&log).unwrap_or_default();
    assert!(
        probes.is_empty(),
        "validate must not probe backend availability for statically non-checkable specs: {probes:?}"
    );
}
