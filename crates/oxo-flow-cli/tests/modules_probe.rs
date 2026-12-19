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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path().join("align.txt").exists());
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("load gcc/11.2"), "{calls}");
    assert!(calls.contains("load cuda/11.7"), "{calls}");
    assert!(
        calls.contains("load gcc/11.2 cuda/11.7"),
        "the rule shell must load the declared modules: {calls}"
    );
}

#[test]
#[cfg(unix)]
fn dry_run_probes_module_availability_without_loading_modules() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = dir.path().join("module-calls.log");
    write_fake_module(bin.path(), &log, "missing/");
    write_file(dir.path(), "w.oxoflow", MODULE_WF);
    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", shim_path(bin.path()))
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "modules", "{v}");
    let calls = fs::read_to_string(&log).unwrap_or_default();
    assert!(calls.contains("--version"), "{calls}");
    assert!(
        !calls.contains("load "),
        "dry-run is a preview and must not load modules: {calls}"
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("load gcc/11.2"), "{calls}");
    assert!(calls.contains("load cuda/11.7"), "{calls}");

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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
    for (label, body, expected) in [
        (
            "nonzero",
            "#!/bin/sh\necho 'Modules 5.0 (broken)' >&2\nexit 1\n",
            "version probe failed",
        ),
        ("empty output", "#!/bin/sh\nexit 0\n", "no version output"),
        (
            "bare error word",
            "#!/bin/sh\necho 'module system error'\nexit 0\n",
            "version probe failed",
        ),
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
            .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
            .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
                .env("OXO_FLOW_MODULE_INIT_PATHS", "")
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(!out.status.success(), "{label} {args:?}: must fail");
            let combined = format!("{}{}", stdout(&out), stderr(&out));
            assert!(
                combined.contains("modulecmd")
                    && combined.contains(expected)
                    && combined.contains("found")
                    && !combined.contains("not installed"),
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
            .env("OXO_FLOW_MODULE_INIT_PATHS", "")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}: {}", stderr(&out));

        // The rule wrapper's modulecmd fallback lets a modulecmd-only host
        // execute the wrapped rule (the fake provides no `module` binary).
        let out = oxo()
            .args(["run", "ok.oxoflow"])
            .env("PATH", &path)
            .env("OXO_FLOW_MODULE_INIT_PATHS", "")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{label} run: {}", stderr(&out));
        assert!(dir.path().join("align.txt").exists(), "{label}");

        let out = oxo()
            .args(["env", "check", "bad.oxoflow", "--json"])
            .env("PATH", &path)
            .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
fn overflowing_module_probe_timeout_is_capped_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = dir.path().join("module-calls.log");
    write_fake_module(bin.path(), &log, "missing/");
    write_file(dir.path(), "w.oxoflow", MODULE_WF);
    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", shim_path(bin.path()))
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .env("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS", u64::MAX.to_string())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "an oversized timeout must be capped, not panic: {}",
        stderr(&out)
    );
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], true, "{v}");
    assert_eq!(v["rules"][0]["backend"], "modules", "{v}");
}

#[test]
#[cfg(unix)]
fn direct_only_modulecmd_with_shell_error_probe_still_runs() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    write_shim(
        bin.path(),
        "modulecmd",
        "#!/bin/sh\n\
         if [ \"$1\" = \"bash\" ]; then echo 'modulecmd: bad shell' >&2; exit 2; fi\n\
         if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\n\
         if [ \"$1\" = \"load\" ]; then exit 0; fi\n\
         exit 1\n",
    );
    write_file(dir.path(), "w.oxoflow", MODULE_WF);
    let path = shim_path(bin.path());

    let out = oxo()
        .args(["env", "check", "w.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path().join("align.txt").exists());
}

#[test]
#[cfg(unix)]
fn host_without_modulecmd_keeps_unavailable_diagnosis() {
    let dir = tempfile::tempdir().unwrap();
    let empty_bin = tempfile::tempdir().unwrap();
    write_file(dir.path(), "w.oxoflow", MODULE_WF);
    let bash = ["/bin/bash", "/usr/bin/bash"]
        .into_iter()
        .find(|candidate| std::path::Path::new(candidate).is_file())
        .expect("a bash binary exists for probe tests");
    std::os::unix::fs::symlink(bash, empty_bin.path().join("bash")).unwrap();
    let path = empty_bin.path().display().to_string();

    let out = oxo()
        .args(["env", "list", "--json"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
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

#[test]
#[cfg(unix)]
fn legacy_zero_exit_module_error_fails_env_check_and_run() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    write_shim(
        bin.path(),
        "modulecmd",
        "#!/bin/sh\n\
         if [ \"$1\" = \"bash\" ]; then shift; fi\n\
         if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 4.8 (fake)'; exit 0; fi\n\
         if [ \"$1\" = \"load\" ]; then\n\
           echo \"Unable to locate a modulefile for 'missing/1'\" >&2\n\
           exit 0\n\
         fi\n\
         exit 1\n",
    );
    write_file(dir.path(), "w.oxoflow", MISSING_MODULE_WF);
    let path = shim_path(bin.path());

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], false, "{v}");
    let error = v["rules"][0]["error"].as_str().unwrap();
    assert!(error.contains("missing/1"), "{v}");
    assert!(error.contains("Unable to locate"), "{v}");
    assert!(error.contains("despite exit 0"), "{v}");

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail");
    let err = stderr(&out);
    assert!(err.contains("missing/1"), "{err}");
    assert!(!err.contains("environment ready"), "{err}");
    assert!(!dir.path().join("align.txt").exists());
}

#[test]
#[cfg(unix)]
fn command_not_found_exit_zero_fails_env_check_and_run() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    write_shim(
        bin.path(),
        "modulecmd",
        "#!/bin/sh\n\
         if [ \"$1\" = \"bash\" ]; then shift; fi\n\
         if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)' >&2; exit 0; fi\n\
         if [ \"$1\" = \"load\" ]; then\n\
           echo 'modulecmd: command not found' >&2\n\
           exit 0\n\
         fi\n\
         exit 1\n",
    );
    write_file(dir.path(), "w.oxoflow", MODULE_WF);
    let path = shim_path(bin.path());

    let out = oxo()
        .args(["env", "check", "w.oxoflow", "--json"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], false, "{v}");
    let error = v["rules"][0]["error"].as_str().unwrap();
    assert!(error.contains("command not found"), "{v}");
    assert!(error.contains("despite exit 0"), "{v}");

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "run must fail");
    let err = stderr(&out);
    assert!(err.contains("command not found"), "{err}");
    assert!(!err.contains("environment ready"), "{err}");
    assert!(!dir.path().join("align.txt").exists());
}

#[test]
#[cfg(unix)]
fn module_probe_uses_rule_env_policy_and_envvars_modulepath() {
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    write_shim(
        bin.path(),
        "module",
        "#!/bin/sh\n\
         if [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\n\
         if [ \"$1\" = \"load\" ]; then\n\
           if [ \"$2\" = \"gcc/11.2\" ] && [ \"${MODULEPATH:-}\" = \"/custom/modules\" ]; then exit 0; fi\n\
           echo \"Unable to locate a modulefile for '${2:-}'\" >&2\n\
           exit 1\n\
         fi\n\
         exit 1\n",
    );
    let path = shim_path(bin.path());
    write_file(
        dir.path(),
        "plain.oxoflow",
        r#"
[workflow]
name = "module-env-plain"

[[rules]]
name = "align"
environment = { modules = ["gcc/11.2"] }
shell = "echo aligned"
"#,
    );
    write_file(
        dir.path(),
        "envvars.oxoflow",
        r#"
[workflow]
name = "module-env-envvars"

[[rules]]
name = "align"
environment = { modules = ["gcc/11.2"] }
shell = "echo aligned"
[rules.envvars]
MODULEPATH = "/custom/modules"
"#,
    );

    // Ambient MODULEPATH is hidden from rule shells and therefore from the
    // probe: verification must fail (issue #1656 review F2).
    let out = oxo()
        .args(["env", "check", "plain.oxoflow", "--json"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .env("MODULEPATH", "/custom/modules")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["all_ok"], false, "{v}");

    // Declared rule envvars MODULEPATH is applied in the probe and the rule
    // shell, so verification succeeds and the run completes.
    let out = oxo()
        .args(["env", "check", "envvars.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let out = oxo()
        .args(["run", "envvars.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    // Operator passthrough re-admits the ambient MODULEPATH into both the
    // probe and the rule shell.
    let out = oxo()
        .args(["env", "check", "plain.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .env("MODULEPATH", "/custom/modules")
        .env("OXO_FLOW_ENV_PASSTHROUGH", "MODULEPATH")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
#[cfg(unix)]
fn lock_environment_identity_uses_rule_envvars_not_ambient_path() {
    let wf_dir = tempfile::tempdir().unwrap();
    let custom_bin = tempfile::tempdir().unwrap();
    write_shim(
        custom_bin.path(),
        "modulecmd",
        "#!/bin/sh\n\
         if [ \"$1\" = \"bash\" ]; then shift; fi\n\
         if [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0 (fake)'; exit 0; fi\n\
         if [ \"$1\" = \"load\" ]; then exit 0; fi\n\
         exit 1\n",
    );
    let envvars_path = format!("{}:/usr/bin:/bin", custom_bin.path().display());
    write_file(
        wf_dir.path(),
        "w.oxoflow",
        &format!(
            r#"[workflow]
name = "modules-lock"

[[rules]]
name = "align"
environment = {{ modules = ["gcc/11.2"], prefer = ["modules", "system"] }}
output = ["align.txt"]
shell = "echo aligned > align.txt"

[rules.envvars]
PATH = "{envvars_path}"
"#
        ),
    );

    // Same workflow content, two ambient PATHs. Rule envvars select the
    // backend, so the locked environment identity must not depend on whether
    // the engine's ambient PATH happens to contain modulecmd.
    let run_lock = |ambient_path: &str| -> Value {
        let out = oxo()
            .args(["lock", "w.oxoflow"])
            .env("PATH", ambient_path)
            .env("OXO_FLOW_MODULE_INIT_PATHS", "")
            .current_dir(wf_dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        serde_json::from_str(&fs::read_to_string(wf_dir.path().join("oxo-flow.lock")).unwrap())
            .unwrap()
    };
    let without_ambient_module = run_lock("/usr/bin:/bin");
    let with_ambient_module = run_lock(&envvars_path);
    assert_eq!(
        without_ambient_module["rules"]["align"]["environment"],
        with_ambient_module["rules"]["align"]["environment"],
        "lock identity must follow rule envvars, not ambient PATH"
    );
    assert_ne!(
        without_ambient_module["rules"]["align"]["environment"], "system|unavailable",
        "rule envvars PATH makes modules available despite ambient PATH"
    );
}

#[test]
#[cfg(unix)]
fn module_selection_and_rule_shell_honor_rule_envvars_path() {
    let log = tempfile::tempdir().unwrap();
    let log_path = log.path().join("modulecmd.log");
    let custom_bin = tempfile::tempdir().unwrap();
    write_shim(
        custom_bin.path(),
        "modulecmd",
        &format!(
            "#!/bin/sh\n\
             printf '%s %s\\n' \"$(pwd -P)\" \"$*\" >> '{}'\n\
             if [ \"$1\" = \"bash\" ]; then shift; fi\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\n\
             if [ \"$1\" = \"load\" ]; then\n\
               shift\n\
               for m in \"$@\"; do\n\
                 case \"$m\" in *missing/*) echo \"Unable to locate a modulefile for '$m'\" >&2; exit 1;; esac\n\
               done\n\
               echo 'export OXO_TEST_MODULE_LOADED=yes'\n\
               exit 0\n\
             fi\n\
             exit 1\n",
            log_path.display()
        ),
    );
    let envvars_path = format!("{}:/usr/bin:/bin", custom_bin.path().display());
    let workflow_body = format!(
        r#"[workflow]
name = "modules-envvars-prefer"

[[rules]]
name = "align"
environment = {{ modules = ["gcc/11.2"], prefer = ["modules", "system"] }}
output = ["align.txt"]
shell = 'echo "loaded=${{OXO_TEST_MODULE_LOADED:-no}}" > align.txt'

[rules.envvars]
PATH = "{envvars_path}"
"#
    );

    // Positive: ambient PATH has no modulecmd, but rule envvars PATH does. With
    // prefer = ["modules", "system"], both backend selection and the rule
    // wrapper must see the rule envvars and load the module in the rule shell
    // (the rule runs in --workdir, the probe runs in the engine cwd).
    let wf_dir = tempfile::tempdir().unwrap();
    let engine_dir = tempfile::tempdir().unwrap();
    let run_dir = tempfile::tempdir().unwrap();
    write_file(wf_dir.path(), "w.oxoflow", &workflow_body);
    let workflow = wf_dir.path().join("w.oxoflow");
    let out = oxo()
        .args([
            "run",
            workflow.to_str().unwrap(),
            "--workdir",
            run_dir.path().to_str().unwrap(),
        ])
        .env("PATH", "/usr/bin:/bin")
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(engine_dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let output = fs::read_to_string(run_dir.path().join("align.txt")).unwrap();
    assert_eq!(output.trim(), "loaded=yes");
    let state: Value = serde_json::from_str(
        &fs::read_to_string(run_dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        state["rule_runs"]["align"]["selected_backend"], "modules",
        "the checkpoint must record the envvars-selected backend: {state}"
    );
    let canonical_run_dir = fs::canonicalize(run_dir.path()).unwrap();
    let calls = fs::read_to_string(&log_path).unwrap_or_default();
    assert!(
        calls.lines().any(|line| {
            line.starts_with(&format!("{} ", canonical_run_dir.display()))
                && line.contains("load gcc/11.2")
        }),
        "the rule shell in the run workdir must have received module load: {calls}"
    );

    // Inverse: ambient PATH has modulecmd, but rule envvars PATH does not.
    // Selection must fall back to system under rule envvars, so the rule
    // wrapper never loads modules and the loaded marker stays unset.
    let wf_dir2 = tempfile::tempdir().unwrap();
    let run_dir2 = tempfile::tempdir().unwrap();
    write_file(
        wf_dir2.path(),
        "w.oxoflow",
        &workflow_body.replace(&envvars_path, "/usr/bin:/bin"),
    );
    let workflow2 = wf_dir2.path().join("w.oxoflow");
    let _ = fs::remove_file(&log_path);
    let out = oxo()
        .args([
            "run",
            workflow2.to_str().unwrap(),
            "--workdir",
            run_dir2.path().to_str().unwrap(),
        ])
        .env("PATH", &envvars_path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(engine_dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let output2 = fs::read_to_string(run_dir2.path().join("align.txt")).unwrap();
    assert_eq!(output2.trim(), "loaded=no");
    let state2: Value = serde_json::from_str(
        &fs::read_to_string(run_dir2.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        state2["rule_runs"]["align"]["selected_backend"], "system",
        "the checkpoint must record the system fallback under rule envvars: {state2}"
    );
    let calls2 = fs::read_to_string(&log_path).unwrap_or_default();
    assert!(
        !calls2.contains("load "),
        "system fallback must not load modules: {calls2}"
    );
}

#[test]
#[cfg(unix)]
fn reference_environment_verifies_modules_even_when_cache_is_warm() {
    let wf_dir = tempfile::tempdir().unwrap();
    let work_dir = tempfile::tempdir().unwrap();
    let good_bin = tempfile::tempdir().unwrap();
    let bad_bin = tempfile::tempdir().unwrap();
    write_shim(
        good_bin.path(),
        "module",
        "#!/bin/sh\n\
         if [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0 (fake)'; exit 0; fi\n\
         if [ \"$1\" = \"load\" ]; then exit 0; fi\n\
         exit 1\n",
    );
    // Version probe fails, load succeeds: only a cache-hit reference build
    // that skips module verification could get past this wrapper.
    write_shim(
        bad_bin.path(),
        "module",
        "#!/bin/sh\n\
         if [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0 (broken)' >&2; exit 1; fi\n\
         if [ \"$1\" = \"load\" ]; then exit 0; fi\n\
         exit 1\n",
    );
    write_file(
        wf_dir.path(),
        "warm.oxoflow",
        r#"
[workflow]
name = "modules-ref-warm"

[[rules]]
name = "warm"
environment = { modules = ["gcc/11.2"] }
output = ["warm.txt"]
shell = "echo warm > warm.txt"
"#,
    );
    let warm = oxo()
        .args([
            "run",
            "warm.oxoflow",
            "--workdir",
            work_dir.path().to_str().unwrap(),
        ])
        .env("PATH", shim_path(good_bin.path()))
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(wf_dir.path())
        .output()
        .unwrap();
    assert!(warm.status.success(), "{}", stderr(&warm));
    let cache_file = work_dir
        .path()
        .join(".oxo-flow")
        .join("env-cache")
        .join("environment_cache.json");
    let cache = fs::read_to_string(&cache_file).unwrap_or_default();
    assert!(
        cache.contains("modules:gcc/11.2"),
        "warm run must persist the ready module environment key: {cache}"
    );

    write_file(
        wf_dir.path(),
        "reference.oxoflow",
        r#"
[workflow]
name = "modules-ref-build"

[[rules]]
name = "touch"
output = ["touch.txt"]
shell = "echo touch > touch.txt"

[[references]]
name = "genome"
output = "refs/genome.idx"
build = "mkdir -p refs && echo built > refs/genome.idx"

[references.environment]
modules = ["gcc/11.2"]
"#,
    );
    let ref_run = oxo()
        .args([
            "run",
            "reference.oxoflow",
            "--workdir",
            work_dir.path().to_str().unwrap(),
        ])
        .env("PATH", shim_path(bad_bin.path()))
        .env("OXO_FLOW_MODULE_INIT_PATHS", "")
        .current_dir(wf_dir.path())
        .output()
        .unwrap();
    assert!(
        !ref_run.status.success(),
        "a warm environment cache must not bypass module verification: {}",
        stderr(&ref_run)
    );
    let err = stderr(&ref_run);
    assert!(
        err.contains("modulecmd") || err.contains("version probe"),
        "{err}"
    );
    assert!(
        !work_dir.path().join("refs/genome.idx").exists(),
        "the reference build must not run after module verification fails"
    );
}

#[test]
#[cfg(unix)]
fn lmod_only_init_function_is_detected_and_used() {
    let dir = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = work.path().join("lmod.log");
    let fake_lmod = work.path().join("lmod");
    fs::write(
        &fake_lmod,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"bash\" ]; then shift; fi\nif [ \"$1\" = \"--version\" ]; then echo 'Modules based on Lua: Version 8.7.55' >&2; exit 0; fi\nif [ \"$1\" = \"load\" ]; then\n  for m in \"$@\"; do\n    case \"$m\" in *missing/*) echo \"Unable to locate a modulefile for '$m'\" >&2; exit 1;; esac\n  done\n  exit 0\nfi\nexit 1\n",
            log.display()
        ),
    )
    .unwrap();
    let mut perms = fs::metadata(&fake_lmod).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    perms.set_mode(0o755);
    fs::set_permissions(&fake_lmod, perms).unwrap();
    let init = work.path().join("lmod.sh");
    fs::write(
        &init,
        format!(
            "export LMOD_CMD='{}'\nmodule() {{ _oxo_o=\"$(\"$LMOD_CMD\" bash \"$@\")\"; _oxo_r=$?; if [ -n \"$_oxo_o\" ]; then eval \"$_oxo_o\"; return $?; fi; return $_oxo_r; }}\n",
            fake_lmod.display()
        ),
    )
    .unwrap();
    let bash = ["/bin/bash", "/usr/bin/bash"]
        .into_iter()
        .find(|candidate| Path::new(candidate).is_file())
        .expect("a bash binary exists for probe tests");
    std::os::unix::fs::symlink(bash, bin.path().join("bash")).unwrap();
    let path = format!("{}:/bin", bin.path().display());
    write_file(dir.path(), "ok.oxoflow", MODULE_WF);
    write_file(dir.path(), "bad.oxoflow", MISSING_MODULE_WF);

    let out = oxo()
        .args(["env", "check", "ok.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", init.display().to_string())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let calls = fs::read_to_string(&log).unwrap();
    assert!(calls.contains("load gcc/11.2"), "{calls}");
    assert!(calls.contains("load cuda/11.7"), "{calls}");

    let out = oxo()
        .args(["run", "ok.oxoflow"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", init.display().to_string())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path().join("align.txt").exists());

    let out = oxo()
        .args(["env", "check", "bad.oxoflow", "--json"])
        .env("PATH", &path)
        .env("OXO_FLOW_MODULE_INIT_PATHS", init.display().to_string())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v: Value = serde_json::from_str(&stdout(&out)).unwrap();
    let error = v["rules"][0]["error"].as_str().unwrap();
    assert!(error.contains("missing/1"), "{v}");
}
