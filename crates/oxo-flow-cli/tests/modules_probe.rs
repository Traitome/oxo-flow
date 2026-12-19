//! Issue #1656: host-aware HPC module verification for `env check`, run
//! preflight, and bootstrap. Fake `module` / `modulecmd` shims on a test PATH
//! exercise resolvable modules, nonexistent modules, broken wrappers,
//! multi-module lists, and hosts without a module system.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn write_file(dir: &Path, name: &str, body: &str) {
    fs::write(dir.join(name), body).unwrap();
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[cfg(unix)]
fn write_shim(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

/// Minimal PATH with the shim directory first and `/usr/bin:/bin` for bash.
#[cfg(unix)]
fn shim_path(dir: &Path) -> String {
    format!("{}:/usr/bin:/bin", dir.display())
}

/// A fake `module` shim: answers `--version`, logs every call, and rejects any
/// module name containing `reject` on `show`/`load`.
#[cfg(unix)]
fn fake_module_body(log: &Path, reject: &str) -> String {
    format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> '{}'\n\
         if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\n\
         if [ \"$1\" = \"show\" ] || [ \"$1\" = \"load\" ]; then\n\
           shift\n\
           for m in \"$@\"; do\n\
             case \"$m\" in *{reject}*) echo \"Unable to locate a modulefile for '$m'\" >&2; exit 1;; esac\n\
           done\n\
           exit 0\n\
         fi\n\
         exit 1\n",
        log.display()
    )
}

#[cfg(unix)]
fn write_fake_module(dir: &Path, log: &Path, reject: &str) {
    write_shim(dir, "module", &fake_module_body(log, reject));
}

const MODULE_WF: &str = r#"
[workflow]
name = "modules-probe"
version = "1.0"

[[rules]]
name = "align"
environment = { modules = ["gcc/11.2", "cuda/11.7"] }
output = ["align.txt"]
shell = "echo aligned > align.txt"
"#;

const MISSING_MODULE_WF: &str = r#"
[workflow]
name = "modules-missing"
version = "1.0"

[[rules]]
name = "align"
environment = { modules = ["gcc/11.2", "missing/1"] }
output = ["align.txt"]
shell = "echo aligned > align.txt"
"#;

#[test]
#[cfg(unix)]
fn env_check_and_run_accept_resolvable_modules() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = dir.path().join("module-calls.log");
    write_fake_module(bin.path(), &log, "missing/");
    write_file(dir.path(), "w.oxoflow", MODULE_WF);
    let path = shim_path(bin.path());

    // Global listing advertises a working module system.
    let out = oxo()
        .args(["env", "list", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        v["backends"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["name"] == "modules" && b["available"] == true),
        "modules must be available with a working shim: {v}"
    );

    // Human output.
    let out = oxo()
        .args(["env", "check", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).is_empty());
    assert!(
        stderr(&out).contains("✓ align (modules)"),
        "{}",
        stderr(&out)
    );

    // JSON verdict.
    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], true, "{v}");
    assert_eq!(v["rules"][0]["ok"], true, "{v}");
    assert_eq!(v["rules"][0]["backend"], "modules", "{v}");
    assert!(v["rules"][0].get("error").is_none(), "{v}");

    // A real run probed both modules and then loaded them in the rule shell.
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path().join("align.txt").exists());
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("show gcc/11.2"), "{calls}");
    assert!(calls.contains("show cuda/11.7"), "{calls}");
    assert!(
        calls.contains("load gcc/11.2 cuda/11.7"),
        "the rule shell must load the declared modules: {calls}"
    );
}

#[test]
#[cfg(unix)]
fn env_check_and_run_refuse_nonexistent_module() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = dir.path().join("module-calls.log");
    write_fake_module(bin.path(), &log, "missing/");
    write_file(dir.path(), "w.oxoflow", MISSING_MODULE_WF);
    let path = shim_path(bin.path());

    // Text output fails closed and names the missing module.
    let out = oxo()
        .args(["env", "check", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "env check must fail");
    let err = stderr(&out);
    assert!(err.contains("missing/1"), "{err}");
    assert!(err.contains("unresolvable module"), "{err}");
    assert!(stdout(&out).is_empty());

    // JSON output carries the same diagnosis and exit code.
    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], false, "{v}");
    assert_eq!(v["rules"][0]["ok"], false, "{v}");
    assert_eq!(v["rules"][0]["backend"], "modules", "{v}");
    let error = v["rules"][0]["error"].as_str().unwrap();
    assert!(error.contains("missing/1"), "{v}");
    assert!(error.contains("unresolvable"), "{v}");
    assert!(!error.contains("gcc/11.2"), "{v}");

    // Run preflight refuses before any rule executes and never logs success.
    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail at preflight");
    let err = stderr(&out);
    assert!(err.contains("missing/1"), "{err}");
    assert!(err.contains("no rules were run"), "{err}");
    assert!(
        !err.contains("environment ready"),
        "a refused environment must not log ready: {err}"
    );
    assert!(
        !dir.path().join("align.txt").exists(),
        "no rule may execute when module verification fails"
    );
}

#[test]
#[cfg(unix)]
fn multi_module_comma_string_and_bad_character_are_handled() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = dir.path().join("module-calls.log");
    write_fake_module(bin.path(), &log, "missing/");
    let path = shim_path(bin.path());

    // Comma/space-separated string form is normalized into separate probes.
    write_file(
        dir.path(),
        "list.oxoflow",
        r#"
[workflow]
name = "modules-list"

[[rules]]
name = "r"
environment = { modules = " gcc/11.2 , cuda/11.7 " }
shell = "echo hi"
"#,
    );
    let out = oxo()
        .args(["env", "check", "list.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("show gcc/11.2"), "{calls}");
    assert!(calls.contains("show cuda/11.7"), "{calls}");

    // Shell-active module names are rejected before any shell renders them.
    write_file(
        dir.path(),
        "evil.oxoflow",
        r#"
[workflow]
name = "modules-evil"

[[rules]]
name = "r"
environment = { modules = ["gcc/11.2; touch pwned"] }
shell = "echo hi"
"#,
    );
    let out = oxo()
        .args(["env", "check", "evil.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let error = v["rules"][0]["error"].as_str().unwrap_or("");
    assert!(error.contains("invalid character"), "{v}");
    assert!(!dir.path().join("pwned").exists());
}

#[test]
#[cfg(unix)]
fn broken_module_wrappers_are_unavailable() {
    for (label, body) in [
        ("nonzero", "#!/bin/sh\necho 'broken wrapper' >&2\nexit 1\n"),
        ("empty output", "#!/bin/sh\nexit 0\n"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        write_shim(bin.path(), "modulecmd", body);
        write_file(dir.path(), "w.oxoflow", MODULE_WF);
        let path = shim_path(bin.path());

        // Global `env list --json` must not advertise modules.
        let out = oxo()
            .args(["env", "list", "--json"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}: {}", stderr(&out));
        let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
        assert!(
            !v["backends"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["name"] == "modules"),
            "{label}: {v}"
        );

        // `env check --json` without a workflow reports the backend unavailable.
        let out = oxo()
            .args(["env", "check", "--json"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}: {}", stderr(&out));
        let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
        let modules = v["backends"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == "modules")
            .unwrap_or_else(|| panic!("{label}: modules row missing: {v}"));
        assert_eq!(modules["available"], false, "{label}: {v}");

        // `env check` and `run` fail closed with the modulecmd diagnosis.
        for args in [
            vec!["env", "check", "w.oxoflow", "--json"],
            vec!["run", "w.oxoflow"],
        ] {
            let out = oxo()
                .args(&args)
                .env("PATH", &path)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(!out.status.success(), "{label} {args:?}: must fail");
            let combined = format!("{}{}", stdout(&out), stderr(&out));
            assert!(
                combined.contains("modulecmd") && combined.contains("not installed"),
                "{label} {args:?}: {combined}"
            );
            assert!(
                !combined.contains("environment ready"),
                "{label} {args:?}: must not log ready: {combined}"
            );
        }
        assert!(!dir.path().join("align.txt").exists());
    }
}

#[test]
#[cfg(unix)]
fn module_resolution_failure_after_version_probe_names_module() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    write_shim(
        bin.path(),
        "modulecmd",
        "#!/bin/sh\nif [ \"$1\" = \"bash\" ]; then shift; fi\nif [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\necho 'module system broken' >&2\nexit 2\n",
    );
    write_file(dir.path(), "w.oxoflow", MODULE_WF);
    let path = shim_path(bin.path());

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], false, "{v}");
    let error = v["rules"][0]["error"].as_str().unwrap();
    assert!(error.contains("unresolvable module"), "{v}");
    assert!(error.contains("gcc/11.2"), "{v}");
    assert!(error.contains("cuda/11.7"), "{v}");

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail");
    let err = stderr(&out);
    assert!(err.contains("gcc/11.2"), "{err}");
    assert!(!err.contains("environment ready"), "{err}");
    assert!(!dir.path().join("align.txt").exists());
}

#[test]
#[cfg(unix)]
fn modulecmd_shell_first_and_direct_shims_resolve_modules() {
    for (label, header) in [
        (
            "shell-first",
            "#!/bin/sh\nif [ \"$1\" = \"bash\" ]; then shift; fi\n",
        ),
        ("direct", "#!/bin/sh\n"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let log = dir.path().join("modulecmd-calls.log");
        let body = format!(
            "{header}\
             printf '%s\\n' \"$*\" >> '{}'\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)' >&2; exit 0; fi\n\
             if [ \"$1\" = \"show\" ] || [ \"$1\" = \"load\" ]; then\n\
               shift\n\
               for m in \"$@\"; do\n\
                 case \"$m\" in *missing/*) exit 1;; esac\n\
               done\n\
               exit 0\n\
             fi\n\
             exit 1\n",
            log.display()
        );
        write_shim(bin.path(), "modulecmd", &body);
        write_file(dir.path(), "ok.oxoflow", MODULE_WF);
        write_file(dir.path(), "bad.oxoflow", MISSING_MODULE_WF);
        let path = shim_path(bin.path());

        let out = oxo()
            .args(["env", "check", "ok.oxoflow"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}: {}", stderr(&out));

        // The rule wrapper's modulecmd fallback lets a modulecmd-only host
        // execute the wrapped rule (the fake provides no `module` binary).
        let out = oxo()
            .args(["run", "ok.oxoflow"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{label} run: {}", stderr(&out));
        assert!(dir.path().join("align.txt").exists(), "{label}");

        let out = oxo()
            .args(["env", "check", "bad.oxoflow", "--json"])
            .env("PATH", &path)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{label}: {}", stderr(&out));
        let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
        let error = v["rules"][0]["error"].as_str().unwrap();
        assert!(error.contains("missing/1"), "{label}: {v}");
    }
}

#[test]
#[cfg(unix)]
fn host_without_modulecmd_keeps_unavailable_diagnosis() {
    let dir = tempfile::tempdir().unwrap();
    let empty_bin = tempfile::tempdir().unwrap();
    write_file(dir.path(), "w.oxoflow", MODULE_WF);
    let path = empty_bin.path().display().to_string();

    let out = oxo()
        .args(["env", "list", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert!(
        !v["backends"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["name"] == "modules"),
        "{v}"
    );

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], false, "{v}");
    let error = v["rules"][0]["error"].as_str().unwrap();
    assert!(
        error.contains("modulecmd") && error.contains("not installed"),
        "{v}"
    );

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail");
    let err = stderr(&out);
    assert!(
        err.contains("modulecmd") && err.contains("not installed"),
        "{err}"
    );
    assert!(!err.contains("environment ready"), "{err}");
    assert!(!dir.path().join("align.txt").exists());
}
