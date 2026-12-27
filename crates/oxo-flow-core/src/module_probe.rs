//! Host-aware HPC module verification (issue #1656).
//!
//! The probe runs under the same environment policy as a rule shell
//! (`env_clear` + allowlist + `OXO_FLOW_ENV_PASSTHROUGH` + declared
//! `envvars`), sources module init scripts with POSIX `.`, prefers the
//! sourced `module` function (matching the rule wrapper), and verifies
//! modules by loading them sequentially in declared order.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::environment::escape_for_sh_single_quote;
use crate::executor::process::{parse_env_passthrough, rule_shell_env_vars};

/// Operator-facing diagnosis when no module command was found at all.
pub(crate) const MODULES_UNAVAILABLE_REASON: &str =
    "environment modules (modulecmd) is not installed or not in PATH";

/// Default bound for one module-system probe spawn (issue #1656 review F6).
pub(crate) const DEFAULT_MODULE_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Upper bound for `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` (24 hours). Capping
/// protects deadline arithmetic (`Instant::checked_add`) from overflow while
/// still allowing deliberately long site probes.
pub(crate) const MAX_MODULE_PROBE_TIMEOUT_SECS: u64 = 86_400;

/// Parse a positive whole-seconds module-probe timeout, capped at
/// [`MAX_MODULE_PROBE_TIMEOUT_SECS`]. Zero, negative, and unparseable values
/// are invalid (callers fall back to the default).
pub(crate) fn parse_module_probe_timeout_secs(raw: &str) -> Option<u64> {
    let secs = raw.trim().parse::<u64>().ok()?;
    (secs > 0).then_some(secs.min(MAX_MODULE_PROBE_TIMEOUT_SECS))
}

/// Resolve the probe timeout from an ambient environment lookup, used by
/// both the resolver and `ModulesBackend::is_available`.
pub(crate) fn module_probe_timeout_from_ambient(
    ambient: &dyn Fn(&str) -> Option<OsString>,
) -> Duration {
    ambient("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS")
        .and_then(|raw| parse_module_probe_timeout_secs(&raw.to_string_lossy()))
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_MODULE_PROBE_TIMEOUT)
}

const MARKER_SYSTEM_PREFIX: &str = "OXO_FLOW_MODULE_SYSTEM:";
const MARKER_MISSING: &str = "OXO_FLOW_MODULE_MISSING";
const MARKER_VERSION_BEGIN: &str = "OXO_FLOW_MODULE_VERSION_BEGIN";
const MARKER_VERSION_END: &str = "OXO_FLOW_MODULE_VERSION_END:";
const MARKER_LOAD_BEGIN: &str = "OXO_FLOW_MODULE_LOAD_BEGIN:";
const MARKER_LOAD_END: &str = "OXO_FLOW_MODULE_LOAD_END:";

const MODULE_INIT_DEFAULT: &str = r#"# Initialize module system — source every matching profile.d script in
# order; Lmod scripts last so Lmod wins when both systems are installed.
for _oxo_init in /etc/profile.d/modules.sh /etc/profile.d/lmod.sh /etc/profile.d/z00_lmod.sh; do
    if [ -f "$_oxo_init" ]; then
        . "$_oxo_init"
    fi
done
unset _oxo_init
if ! command -v module >/dev/null 2>&1; then
    if [ -n "${MODULESHOME:-}" ] && [ -f "$MODULESHOME/init/bash" ]; then
        . "$MODULESHOME/init/bash"
    elif [ -f /usr/share/modules/init/bash ]; then
        . /usr/share/modules/init/bash
    elif [ -f /usr/share/Modules/init/bash ]; then
        . /usr/share/Modules/init/bash
    elif [ -f /opt/Modules/default/init/bash ]; then
        . /opt/Modules/default/init/bash
    fi
fi
"#;

const MODULE_PROLOGUE_TEMPLATE: &str = r#"
if command -v module >/dev/null 2>&1; then
__MARK_MODULE__
    _oxo_module() { module "$@"; }
elif [ -n "${LMOD_CMD:-}" ] && [ "${LMOD_CMD#/}" != "${LMOD_CMD}" ] && [ -x "${LMOD_CMD}" ]; then
__MARK_LMOD__
    _oxo_module() {
        if [ "$1" = "--version" ]; then
            "$LMOD_CMD" bash --version
            return $?
        fi
        _oxo_out="$("$LMOD_CMD" bash "$@")"
        _oxo_src_rc=$?
        if [ -n "$_oxo_out" ]; then
            eval "$_oxo_out"
            _oxo_eval_rc=$?
            if [ "$_oxo_eval_rc" -ne 0 ]; then return "$_oxo_eval_rc"; fi
        fi
        return "$_oxo_src_rc"
    }
    module() { _oxo_module "$@"; }
elif command -v modulecmd >/dev/null 2>&1; then
__MARK_MODULECMD__
    _oxo_mc_style=bash
    _oxo_mc_ver="$(modulecmd bash --version 2>&1)"
    _oxo_mc_rc=$?
    if [ -z "$_oxo_mc_ver" ]; then
        # Empty output means the shell-first form is unsupported (a direct-only
        # wrapper fails on the extra `bash` argument).
        _oxo_mc_style=direct
    elif [ "$_oxo_mc_rc" -ne 0 ]; then
        # Legacy Modules 3.x exits 1 while printing a valid version body;
        # a nonzero exit with a non-version/error body means direct-only.
        case "$_oxo_mc_ver" in
            *[Ee]rror*|*[Bb]roken*|*[Uu]nknown*|*[Ii]nvalid*|*"bad shell"*|*"bad option"*|*"Unable to"*|*"not supported"*|*"unsupported"*|*"not allowed"*) _oxo_mc_style=direct ;;
            *"VERSION="*[0-9]*|*"Modules Release"*[0-9]*|"Modules "[0-9]*|*"Version"*[0-9]*|*"version"*[0-9]*|*"Lmod"*[0-9]*|*"lmod"*[0-9]*|*"Lua"*[0-9]*|*"lua"*[0-9]*) _oxo_mc_style=bash ;;
            *) _oxo_mc_style=direct ;;
        esac
    else
        case "$_oxo_mc_ver" in
            *[Uu]nknown*|*[Uu]sage*|*[Ii]nvalid*|*"not found"*|*"Unable to"*|*"ERROR:"*|*"Error:"*|*"error:"*|*[Bb]roken*|*"cannot"*|*"Cannot"*|*"failed"*|*"Failed"*|*"bad shell"*|*"bad option"*|*"module system error"*) _oxo_mc_style=direct ;;
        esac
    fi
    _oxo_module() {
        if [ "$1" = "--version" ]; then
            if [ "$_oxo_mc_style" = bash ]; then
                modulecmd bash --version
            else
                modulecmd --version
            fi
            return $?
        fi
        if [ "$_oxo_mc_style" = bash ]; then
            _oxo_out="$(modulecmd bash "$@")"
        else
            _oxo_out="$(modulecmd "$@")"
        fi
        _oxo_src_rc=$?
        if [ -n "$_oxo_out" ]; then
            eval "$_oxo_out"
            _oxo_eval_rc=$?
            if [ "$_oxo_eval_rc" -ne 0 ]; then return "$_oxo_eval_rc"; fi
        fi
        return "$_oxo_src_rc"
    }
    module() { _oxo_module "$@"; }
else
__MISSING_ACTION__
fi
"#;

/// Resolved init-script selection (default chain or explicit override).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum ModuleInitSpec {
    #[default]
    Default,
    Paths(Vec<String>),
}

impl ModuleInitSpec {
    /// Resolve from `OXO_FLOW_MODULE_INIT_PATHS` when set (`:`, or platform
    /// path separator, separated; an empty value disables init scripting).
    pub(crate) fn from_ambient(ambient: &dyn Fn(&str) -> Option<OsString>) -> Self {
        match ambient("OXO_FLOW_MODULE_INIT_PATHS") {
            Some(value) => {
                let paths = std::env::split_paths(&value)
                    .filter(|path| !path.as_os_str().is_empty())
                    .map(|path| {
                        // Relative entries are resolved once against the
                        // engine's cwd so the rule wrapper (which runs in the
                        // rule workdir) and the probe see the same file.
                        let absolute = if path.is_absolute() {
                            path
                        } else {
                            std::env::current_dir()
                                .map(|cwd| cwd.join(&path))
                                .unwrap_or(path)
                        };
                        absolute.to_string_lossy().into_owned()
                    })
                    .collect();
                Self::Paths(paths)
            }
            None => Self::Default,
        }
    }
}

/// Render the init-script block shared by the rule wrapper and the probes.
pub(crate) fn render_module_init_script(spec: &ModuleInitSpec) -> String {
    match spec {
        ModuleInitSpec::Default => MODULE_INIT_DEFAULT.to_string(),
        ModuleInitSpec::Paths(paths) => {
            let mut script = String::from("# Initialize module system\n");
            for path in paths {
                let quoted = escape_for_sh_single_quote(path);
                script.push_str(&format!("if [ -f '{quoted}' ]; then . '{quoted}'; fi\n"));
            }
            script
        }
    }
}

fn marker_line(markers: bool, kind: &str) -> String {
    if markers {
        match kind {
            "module" => "    printf '\\nOXO_FLOW_MODULE_SYSTEM:module\\n'\n".to_string(),
            "lmod" => {
                "    printf '\\nOXO_FLOW_MODULE_SYSTEM:lmod_cmd:%s\\n' \"$LMOD_CMD\"\n"
                    .to_string()
            }
            "modulecmd" => {
                "    printf '\\nOXO_FLOW_MODULE_SYSTEM:modulecmd:%s\\n' \"$(command -v modulecmd)\"\n"
                    .to_string()
            }
            _ => String::new(),
        }
    } else {
        String::new()
    }
}

/// Shell prologue that locates the module command exactly the way the rule
/// wrapper does: sourced `module` function first, then `$LMOD_CMD`, then
/// `modulecmd` (style-detected), and fails closed when none exists.
pub(crate) fn module_command_prologue(markers: bool) -> String {
    let missing = if markers {
        "    printf '\\nOXO_FLOW_MODULE_MISSING\\n'\n    exit 127"
    } else {
        "    echo \"oxo-flow: module command not found — is environment-modules or Lmod installed?\" >&2\n    exit 1"
    };
    MODULE_PROLOGUE_TEMPLATE
        .replace("__MARK_MODULE__", &marker_line(markers, "module"))
        .replace("__MARK_LMOD__", &marker_line(markers, "lmod"))
        .replace("__MARK_MODULECMD__", &marker_line(markers, "modulecmd"))
        .replace("__MISSING_ACTION__", missing)
}

/// Complete rule-shell-derived environment plus init selection for one probe.
#[derive(Debug, Clone)]
pub(crate) struct ModuleProbeContext {
    env: BTreeMap<String, OsString>,
    init: ModuleInitSpec,
    cache_key: String,
}

fn hash_context(env: &BTreeMap<String, OsString>, init: &ModuleInitSpec) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    match init {
        ModuleInitSpec::Default => hasher.update(b"init:default\0"),
        ModuleInitSpec::Paths(paths) => {
            hasher.update(b"init:paths\0");
            for path in paths {
                hasher.update(path.as_bytes());
                hasher.update(b"\0");
            }
        }
    }
    for (key, value) in env {
        hasher.update(key.as_bytes());
        hasher.update(b"=");
        hasher.update(value.as_encoded_bytes());
        hasher.update(b"\0");
    }
    hex::encode(hasher.finalize())
}

impl ModuleProbeContext {
    pub(crate) fn new(
        envvars: &HashMap<String, String>,
        ambient: &dyn Fn(&str) -> Option<OsString>,
    ) -> Self {
        let passthrough = match ambient("OXO_FLOW_ENV_PASSTHROUGH") {
            Some(raw) => {
                let text = raw.to_string_lossy();
                parse_env_passthrough(Some(text.as_ref()))
            }
            None => Vec::new(),
        };
        let vars = rule_shell_env_vars(envvars, &passthrough, false, ambient);
        let mut env = BTreeMap::new();
        for (key, value) in vars {
            if let Ok(name) = key.into_string() {
                env.insert(name, value);
            }
        }
        let init = ModuleInitSpec::from_ambient(ambient);
        let cache_key = hash_context(&env, &init);
        Self {
            env,
            init,
            cache_key,
        }
    }

    pub(crate) fn cache_key(&self) -> &str {
        &self.cache_key
    }

    pub(crate) fn modules_cache_key(&self, tokens: &[String]) -> String {
        format!("{}\0{}", tokens.join(" "), self.cache_key)
    }

    pub(crate) fn apply_to(&self, command: &mut Command) {
        command.env_clear();
        for (key, value) in &self.env {
            command.env(key, value);
        }
    }

    pub(crate) fn init_script(&self) -> String {
        render_module_init_script(&self.init)
    }

    /// Context from the process environment (used by the trait-level
    /// [`crate::environment::ModulesBackend::is_available`]).
    pub(crate) fn from_process_env(envvars: &HashMap<String, String>) -> Self {
        Self::new(envvars, &|name| std::env::var_os(name))
    }
}

#[derive(Debug)]
struct ProbeOutput {
    combined: String,
    status_code: Option<i32>,
    timed_out: bool,
    spawn_error: Option<String>,
}

fn read_all<R: std::io::Read>(reader: Option<R>) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Some(mut reader) = reader {
        let _ = reader.read_to_end(&mut bytes);
    }
    bytes
}

fn run_probe_script(context: &ModuleProbeContext, script: &str, timeout: Duration) -> ProbeOutput {
    let spawn = |program: &str, args: &[&str]| -> Result<Child, std::io::Error> {
        let mut command = Command::new(program);
        command
            .args(args)
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        context.apply_to(&mut command);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command.spawn()
    };
    let mut child = match spawn("bash", &["--noprofile", "--norc", "-c"]) {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match spawn("sh", &["-c"]) {
            Ok(child) => child,
            Err(fallback) => {
                return ProbeOutput {
                    combined: String::new(),
                    status_code: None,
                    timed_out: false,
                    spawn_error: Some(format!("could not start bash ({error}) or sh ({fallback})")),
                };
            }
        },
        Err(error) => {
            return ProbeOutput {
                combined: String::new(),
                status_code: None,
                timed_out: false,
                spawn_error: Some(error.to_string()),
            };
        }
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (reader_tx, reader_rx) = mpsc::channel();
    let stdout_tx = reader_tx.clone();
    let stdout_reader = std::thread::spawn(move || {
        let _ = stdout_tx.send((true, read_all(stdout)));
    });
    let stderr_reader = std::thread::spawn(move || {
        let _ = reader_tx.send((false, read_all(stderr)));
    });
    let deadline = Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(|| Instant::now() + DEFAULT_MODULE_PROBE_TIMEOUT);
    let mut timed_out = false;
    let status_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    #[cfg(unix)]
                    {
                        let _ = nix::sys::signal::killpg(
                            nix::unistd::Pid::from_raw(child.id() as i32),
                            nix::sys::signal::Signal::SIGKILL,
                        );
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    // Collect reader output with a bounded grace: a descendant that escaped
    // the probe process group (e.g. double-forked) can keep the pipe write end
    // open forever, and an unconditional join would defeat the timeout.
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let reader_grace = if timed_out {
        Duration::from_millis(250)
    } else {
        Duration::from_secs(1)
    };
    let reader_deadline = Instant::now().checked_add(reader_grace);
    let mut received = 0u8;
    while received < 2
        && let Some(remaining) =
            reader_deadline.and_then(|d| d.checked_duration_since(Instant::now()))
        && !remaining.is_zero()
    {
        match reader_rx.recv_timeout(remaining) {
            Ok((true, bytes)) => {
                stdout = bytes;
                received += 1;
            }
            Ok((false, bytes)) => {
                stderr = bytes;
                received += 1;
            }
            Err(_) => break,
        }
    }
    // A deadline can expire after the other reader's result was already
    // queued; drain without blocking so no captured output is discarded.
    while received < 2 {
        match reader_rx.try_recv() {
            Ok((true, bytes)) => {
                stdout = bytes;
                received += 1;
            }
            Ok((false, bytes)) => {
                stderr = bytes;
                received += 1;
            }
            Err(_) => break,
        }
    }
    // Detach any reader thread still blocked on an inherited pipe; it will
    // exit once the descendant closes the write end.
    drop(reader_rx);
    drop(stdout_reader);
    drop(stderr_reader);
    let mut combined = String::from_utf8_lossy(&stdout).into_owned();
    if !stderr.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(&stderr));
    }
    ProbeOutput {
        combined,
        status_code,
        timed_out,
        spawn_error: None,
    }
}

fn marker_value<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        line.trim_end()
            .strip_prefix(prefix)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn truncate_diag(line: &str) -> String {
    let mut out: String = line.chars().take(240).collect();
    if line.chars().count() > 240 {
        out.push('…');
    }
    out
}

const FAILURE_DIAGNOSTICS: &[&str] = &[
    "unable to locate a modulefile",
    "unable to locate a module",
    "the following module(s) are unknown",
    "the following modules are unknown",
    "module(s) are unknown",
    "modules are unknown",
    "lmod has detected the following error",
    "failed to load module",
    "cannot load module",
    "could not load module",
    "error loading module",
    "no such module",
    "cannot find module",
    "module not found",
    "modulefile not found",
    "invalid module name",
    "unknown module",
    "module command not found",
];

/// Canonical error-shaped phrases shared by the version and load validators.
/// The load path matches these after benign-clause masking so a broken wrapper
/// is classified the same way whether `--version` or `load` exits 0.
const CANONICAL_ERROR_PHRASES: &[&str] = &[
    "could not",
    "bad shell",
    "bad option",
    "command not found",
    "not found",
    "no such",
    "unknown shell",
    "invalid shell",
    "not loaded",
    "usage:",
];

fn contains_canonical_error(lower: &str) -> bool {
    CANONICAL_ERROR_PHRASES
        .iter()
        .any(|pattern| lower.contains(pattern))
}

/// Broad load-failure hints used only to extract a diagnosis from a probe
/// whose exit status is already nonzero. Success-exit output is judged by the
/// explicit, error-shaped signatures in [`line_is_explicit_load_failure`], so
/// benign banners such as `Loaded gcc/11.2 (requires glibc/2.28)` pass.
const NONZERO_LOAD_HINTS: &[&str] = &[
    "error:",
    "error ",
    "error:102",
    "error:150",
    "error:151",
    "tcl command execution failed",
    "unable to",
    "cannot",
    "could not",
    "failed",
    "failure",
    "fatal",
    "not found",
    "not loaded",
    "no such",
    "no module",
    "unknown module",
    "module(s) are unknown",
    "modules are unknown",
    "conflict",
    "depends on",
    "depended on",
    "requires ",
    "prerequisite",
    "invalid module",
    "invalid command",
    "unknown command",
    "command not found",
    "broken",
    "module command not found",
];

/// ASCII alphanumeric token spans `(start, end, token)` in a lowercased line.
fn ascii_token_spans(text: &str) -> Vec<(usize, usize, &str)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index].is_ascii_alphanumeric() {
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
                index += 1;
            }
            spans.push((start, index, &text[start..index]));
        } else {
            index += 1;
        }
    }
    spans
}

fn is_error_family_token(token: &str) -> bool {
    matches!(
        token,
        "error"
            | "errors"
            | "failure"
            | "failures"
            | "fail"
            | "fails"
            | "failed"
            | "conflict"
            | "conflicts"
            | "prerequisite"
            | "prerequisites"
            | "missing"
            | "unavailable"
    )
}

fn is_zero_count_token(token: &str) -> bool {
    matches!(token, "0" | "zero")
}

/// Mark benign success phrases on token boundaries: zero counts on either
/// side of an error-family noun (`no errors`, `0 failures`, `errors: 0`),
/// `fail-safe` compounds, `conflict(s) resolved` / `has|have [been] resolved`,
/// and `prerequisite(s) [has|have] [been] satisfied`. Substring matching is
/// deliberately avoided so `10 errors` / `20 failures` / `100 failed` are not
/// mistaken for benign.
fn benign_token_mask(tokens: &[&str]) -> Vec<bool> {
    let mut mask = vec![false; tokens.len()];
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        if matches!(token, "fail" | "fails")
            && index + 1 < tokens.len()
            && matches!(
                tokens[index + 1],
                "safe" | "safely" | "safety" | "fast" | "open" | "over" | "soft"
            )
        {
            mask[index] = true;
            mask[index + 1] = true;
            index += 2;
            continue;
        }
        if matches!(token, "no" | "0" | "zero" | "without")
            && index + 1 < tokens.len()
            && is_error_family_token(tokens[index + 1])
        {
            mask[index] = true;
            mask[index + 1] = true;
            index += 2;
            continue;
        }
        if is_error_family_token(token)
            && index + 1 < tokens.len()
            && is_zero_count_token(tokens[index + 1])
        {
            mask[index] = true;
            mask[index + 1] = true;
            index += 2;
            continue;
        }
        if matches!(token, "no" | "0" | "zero" | "without")
            && index + 2 < tokens.len()
            && matches!(tokens[index + 1], "module" | "modules" | "modulefile")
            && matches!(tokens[index + 2], "conflict" | "conflicts")
        {
            mask[index] = true;
            mask[index + 1] = true;
            mask[index + 2] = true;
            index += 3;
            continue;
        }
        if matches!(token, "conflict" | "conflicts") {
            if index + 1 < tokens.len() && tokens[index + 1] == "resolved" {
                mask[index] = true;
                mask[index + 1] = true;
                index += 2;
                continue;
            }
            if index + 2 < tokens.len()
                && matches!(tokens[index + 1], "is" | "was" | "are" | "were")
                && tokens[index + 2] == "resolved"
            {
                mask[index] = true;
                mask[index + 1] = true;
                mask[index + 2] = true;
                index += 3;
                continue;
            }
            if index + 2 < tokens.len() && matches!(tokens[index + 1], "has" | "have") {
                if tokens[index + 2] == "resolved" {
                    mask[index] = true;
                    mask[index + 1] = true;
                    mask[index + 2] = true;
                    index += 3;
                    continue;
                }
                if index + 3 < tokens.len()
                    && tokens[index + 2] == "been"
                    && tokens[index + 3] == "resolved"
                {
                    mask[index] = true;
                    mask[index + 1] = true;
                    mask[index + 2] = true;
                    mask[index + 3] = true;
                    index += 4;
                    continue;
                }
            }
        }
        if matches!(token, "prerequisite" | "prerequisites") {
            if index + 1 < tokens.len() && matches!(tokens[index + 1], "satisfied" | "met" | "ok") {
                mask[index] = true;
                mask[index + 1] = true;
                index += 2;
                continue;
            }
            if index + 2 < tokens.len()
                && matches!(tokens[index + 1], "has" | "have")
                && matches!(tokens[index + 2], "satisfied" | "met" | "ok")
            {
                mask[index] = true;
                mask[index + 1] = true;
                mask[index + 2] = true;
                index += 3;
                continue;
            }
            if index + 3 < tokens.len()
                && matches!(tokens[index + 1], "has" | "have")
                && tokens[index + 2] == "been"
                && matches!(tokens[index + 3], "satisfied" | "met" | "ok")
            {
                mask[index] = true;
                mask[index + 1] = true;
                mask[index + 2] = true;
                mask[index + 3] = true;
                index += 4;
                continue;
            }
        }
        index += 1;
    }
    mask
}

fn mask_benign_clauses(lower: &str, spans: &[(usize, usize, &str)], mask: &[bool]) -> String {
    let mut bytes = lower.as_bytes().to_vec();
    for ((start, end, _), marked) in spans.iter().zip(mask.iter()) {
        if *marked {
            for byte in &mut bytes[*start..*end] {
                *byte = b' ';
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A success banner may legitimately mention what it depends on
/// (`Loaded gcc/11.2 (depends on glibc/2.28)`); a bare prerequisite failure
/// has no success marker or carries failure context. Both checks use the
/// masked token stream so benign clauses such as `no failures` are not
/// mistaken for failure context, and a trailing success marker
/// (`gcc/11.2 (depends on glibc/2.28) loaded`) is accepted.
fn depends_on_is_benign(masked_lower: &str, tokens: &[&str], mask: &[bool]) -> bool {
    let visible: Vec<&str> = tokens
        .iter()
        .zip(mask.iter())
        .filter_map(|(token, marked)| (!*marked).then_some(*token))
        .collect();
    if !visible
        .windows(2)
        .any(|pair| matches!(pair[0], "depends" | "depended") && pair[1] == "on")
    {
        return false;
    }
    if visible.windows(2).any(|pair| pair == ["not", "loaded"])
        || tokens_contain_error_word(masked_lower)
    {
        return false;
    }
    visible.iter().any(|token| {
        matches!(
            *token,
            "loaded" | "loading" | "loads" | "success" | "successfully" | "ok"
        )
    })
}

fn tokens_contain_error_word(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .any(|token| {
            matches!(
                token,
                "error"
                    | "errors"
                    | "failed"
                    | "failure"
                    | "failures"
                    | "fail"
                    | "fails"
                    | "fatal"
                    | "cannot"
                    | "broken"
                    | "invalid"
                    | "unknown"
                    | "unable"
                    | "conflict"
                    | "conflicts"
                    | "prerequisite"
                    | "prerequisites"
                    | "missing"
                    | "unavailable"
            )
        })
}

/// A line that is unambiguously a load error even when the wrapper exits 0.
fn line_is_explicit_load_failure(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    let spans = ascii_token_spans(&lower);
    let tokens: Vec<&str> = spans.iter().map(|(_, _, token)| *token).collect();
    let mask = benign_token_mask(&tokens);
    let masked = mask_benign_clauses(&lower, &spans, &mask);

    if contains_canonical_error(&masked) {
        return true;
    }
    if (masked.contains("depends on") || masked.contains("depended on"))
        && !depends_on_is_benign(&masked, &tokens, &mask)
    {
        return true;
    }
    if FAILURE_DIAGNOSTICS
        .iter()
        .any(|pattern| masked.contains(pattern))
    {
        return true;
    }
    tokens_contain_error_word(&masked)
}

fn first_load_failure_diagnostic(text: &str, success_exit: bool) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && line_is_explicit_load_failure(trimmed) {
            return Some(truncate_diag(trimmed));
        }
    }
    if !success_exit {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if NONZERO_LOAD_HINTS
                .iter()
                .any(|pattern| lower.contains(pattern))
            {
                return Some(truncate_diag(trimmed));
            }
        }
    }
    None
}

/// Error words rejected in version output, by word boundary.
fn first_version_error_word(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if tokens_contain_error_word(&lower) || contains_canonical_error(&lower) {
            return Some(truncate_diag(trimmed));
        }
    }
    None
}

/// Whether the output looks like a module-system version banner rather than
/// an arbitrary string that merely mentions "module" or a digit.
fn has_version_shape(text: &str) -> bool {
    text.lines().any(|line| {
        let lower = line.trim().to_ascii_lowercase();
        let has_digit = lower.bytes().any(|byte| byte.is_ascii_digit());
        if !has_digit {
            return false;
        }
        lower.starts_with("version=")
            || lower.contains("version")
            || lower.contains("lmod")
            || lower.contains("modules based on lua")
            || lower.starts_with("modules release")
            || lower.starts_with("modules ")
    })
}

fn version_output_valid(text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("produced no version output".to_string());
    }
    if let Some(diag) = first_version_error_word(trimmed) {
        return Err(format!("printed error-like output: {diag}"));
    }
    if !has_version_shape(trimmed) {
        return Err(format!(
            "produced unrecognized output: {}",
            truncate_diag(trimmed)
        ));
    }
    Ok(())
}

fn extract_version_section(text: &str) -> Option<(String, i32)> {
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.trim_end() == MARKER_VERSION_BEGIN {
            let mut body = String::new();
            for next in lines.by_ref() {
                if let Some(rest) = next.trim_end().strip_prefix(MARKER_VERSION_END) {
                    let rc = rest.trim().parse::<i32>().unwrap_or(1);
                    return Some((body, rc));
                }
                body.push_str(next);
                body.push('\n');
            }
            return Some((body, 1));
        }
    }
    None
}

fn version_probe_script(context: &ModuleProbeContext) -> String {
    format!(
        "exec 2>&1\n{}{}\nprintf '\\n{MARKER_VERSION_BEGIN}\\n'\n_oxo_module --version\n_oxo_rc=$?\nprintf '\\n{MARKER_VERSION_END}%s\\n' \"$_oxo_rc\"\nexit \"$_oxo_rc\"\n",
        context.init_script(),
        module_command_prologue(true)
    )
}

fn probe_availability(context: &ModuleProbeContext, timeout: Duration) -> Result<(), String> {
    let output = run_probe_script(context, &version_probe_script(context), timeout);
    if output.timed_out {
        return Err(format!(
            "environment modules version probe timed out after {:.1}s",
            timeout.as_secs_f32()
        ));
    }
    if let Some(error) = output.spawn_error {
        return Err(format!("failed to start the module version probe: {error}"));
    }
    let text = output.combined.as_str();
    let system = marker_value(text, MARKER_SYSTEM_PREFIX).map(str::to_string);
    let missing = text.lines().any(|line| line.trim_end() == MARKER_MISSING);
    let Some(descriptor) = system else {
        if missing || output.status_code == Some(127) {
            return Err(MODULES_UNAVAILABLE_REASON.to_string());
        }
        return Err(format!(
            "environment modules probe did not find a module command (exit status {:?})",
            output.status_code
        ));
    };
    let Some((body, rc)) = extract_version_section(text) else {
        return Err(format!(
            "environment modules command '{descriptor}' was found but its version probe did not complete"
        ));
    };
    // Legacy Environment Modules 3.x `module --version` exits 1 while still
    // printing a valid version body (e.g. `VERSION=3.2.10`), so a nonzero exit
    // is only a failure when the body is not a recognizable, error-free
    // version response.
    if let Err(reason) = version_output_valid(&body) {
        return Err(format!(
            "environment modules command '{descriptor}' was found but its version probe failed (exit status {rc}): {reason}"
        ));
    }
    Ok(())
}

struct LoadSection {
    body: String,
    rc: i32,
}

fn parse_load_sections(text: &str) -> HashMap<String, LoadSection> {
    let mut sections = HashMap::new();
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(name) = line.strip_prefix(MARKER_LOAD_BEGIN) {
            current = Some((name.to_string(), String::new()));
        } else if let Some(rest) = line.strip_prefix(MARKER_LOAD_END) {
            if let Some((name, body)) = current.take() {
                let parsed = rest.rsplit_once(':');
                let (end_name, rc) = match parsed {
                    Some((end_name, rc)) => (end_name.to_string(), rc.parse::<i32>().unwrap_or(1)),
                    None => (rest.to_string(), 1),
                };
                if end_name == name {
                    sections.insert(name, LoadSection { body, rc });
                }
            }
        } else if let Some((_, body)) = current.as_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    sections
}

fn render_module_names(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| format!("'{token}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn load_probe_script(context: &ModuleProbeContext, tokens: &[String]) -> String {
    let mut script = format!(
        "exec 2>&1\n{}{}\n_oxo_loaded_failed=0\nfor _oxo_m in",
        context.init_script(),
        module_command_prologue(true)
    );
    for token in tokens {
        let escaped = escape_for_sh_single_quote(token);
        script.push_str(&format!(" '{escaped}'"));
    }
    script.push_str(&format!(
        "; do\n    printf '\\n{MARKER_LOAD_BEGIN}%s\\n' \"$_oxo_m\"\n    _oxo_module load \"$_oxo_m\"\n    _oxo_rc=$?\n    printf '\\n{MARKER_LOAD_END}%s:%s\\n' \"$_oxo_m\" \"$_oxo_rc\"\n    if [ \"$_oxo_rc\" -ne 0 ]; then _oxo_loaded_failed=1; fi\ndone\nexit \"$_oxo_loaded_failed\"\n"
    ));
    script
}

fn probe_modules(
    tokens: &[String],
    context: &ModuleProbeContext,
    timeout: Duration,
) -> Result<(), String> {
    if tokens.is_empty() {
        return Ok(());
    }
    let output = run_probe_script(context, &load_probe_script(context, tokens), timeout);
    let names = render_module_names(tokens);
    if output.timed_out {
        return Err(format!(
            "module verification timed out after {:.1}s while loading module(s): {names}",
            timeout.as_secs_f32()
        ));
    }
    if let Some(error) = output.spawn_error {
        return Err(format!(
            "failed to start the module verification probe for {names}: {error}"
        ));
    }
    let text = output.combined.as_str();
    let system = marker_value(text, MARKER_SYSTEM_PREFIX);
    let missing = text.lines().any(|line| line.trim_end() == MARKER_MISSING);
    if system.is_none() {
        if missing || output.status_code == Some(127) {
            return Err(format!(
                "{MODULES_UNAVAILABLE_REASON} — cannot verify module(s): {names}"
            ));
        }
        return Err(format!(
            "module verification probe did not find a module command while verifying module(s): {names}"
        ));
    }
    let sections = parse_load_sections(text);
    let mut failures: Vec<(String, String)> = Vec::new();
    for token in tokens {
        match sections.get(token) {
            Some(section) if section.rc != 0 => {
                let reason = match first_load_failure_diagnostic(&section.body, false) {
                    Some(diag) => {
                        format!("module load failed (exit status {}): {diag}", section.rc)
                    }
                    None => format!("module load exited with status {}", section.rc),
                };
                failures.push((token.clone(), reason));
            }
            Some(section) => {
                if let Some(diag) = first_load_failure_diagnostic(&section.body, true) {
                    failures.push((
                        token.clone(),
                        format!("module load reported an error despite exit 0: {diag}"),
                    ));
                }
            }
            None => failures.push((
                token.clone(),
                "module load was not reached (probe aborted)".to_string(),
            )),
        }
    }
    if !failures.is_empty() {
        let details = failures
            .iter()
            .map(|(module, reason)| format!("'{module}' ({reason})"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "unresolvable module(s) for the host module system: {details} — check the declared module name(s), MODULEPATH, and rule envvars"
        ));
    }
    if output.status_code != Some(0) {
        return Err(format!(
            "module verification probe exited with status {:?} while loading module(s): {names}",
            output.status_code
        ));
    }
    Ok(())
}

/// Per-resolver module probe caches: availability keyed by the full probe
/// environment/init context, module loads keyed by that plus the module list.
#[derive(Debug, Default)]
pub(crate) struct ModuleProbeCache {
    availability: Mutex<HashMap<String, Result<(), String>>>,
    load_probes: Mutex<HashMap<String, Result<(), String>>>,
}

impl ModuleProbeCache {
    pub(crate) fn check_availability(
        &self,
        context: &ModuleProbeContext,
        timeout: Duration,
    ) -> Result<(), String> {
        let mut cache = self
            .availability
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = cache.get(context.cache_key()) {
            return cached.clone();
        }
        let outcome = probe_availability(context, timeout);
        cache.insert(context.cache_key().to_string(), outcome.clone());
        outcome
    }

    pub(crate) fn check_modules(
        &self,
        tokens: &[String],
        context: &ModuleProbeContext,
        timeout: Duration,
    ) -> Result<(), String> {
        let key = context.modules_cache_key(tokens);
        let mut cache = self
            .load_probes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = cache.get(&key) {
            return cached.clone();
        }
        let outcome = probe_modules(tokens, context, timeout);
        cache.insert(key, outcome.clone());
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run the marker-logging prologue (plus a `--version` call) under bash
    /// with a cleared environment: only `PATH`, `LMOD_CMD`, and the cwd are
    /// controlled by the caller.
    fn run_prologue(cwd: &std::path::Path, path: &str, lmod_cmd: &str) -> String {
        let script = format!("{}\n_oxo_module --version\n", module_command_prologue(true));
        // `env_clear` drops the parent PATH before spawn, so resolve bash to
        // an absolute path first (Command resolves relative names via the
        // command's own PATH).
        let bash = ["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash"]
            .into_iter()
            .find(|candidate| std::path::Path::new(candidate).is_file())
            .expect("a bash binary exists for prologue tests");
        let out = Command::new(bash)
            .args(["--noprofile", "--norc", "-c", &script])
            .current_dir(cwd)
            .env_clear()
            .env("PATH", path)
            .env("LMOD_CMD", lmod_cmd)
            .output()
            .expect("run bash with the module prologue");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    #[cfg(unix)]
    fn write_executable(path: &std::path::Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).expect("write script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod script");
    }

    /// Issue #1793: `$LMOD_CMD` must be absolute because the rule shell and
    /// the probe run in different directories. A relative value is ignored
    /// (the prologue falls through to `modulecmd` / the missing branch) even
    /// when the relative path is executable from the current directory.
    #[cfg(unix)]
    #[test]
    fn relative_lmod_cmd_is_ignored_while_absolute_lmod_cmd_is_used() {
        // Arrange
        let work = tempfile::tempdir().expect("tempdir");
        let bin = work.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        let lmod = bin.join("lmod");
        write_executable(&lmod, "#!/bin/sh\nprintf 'LMOD_USED\\n'\n");
        // An empty PATH guarantees no `module` function/executable and no
        // `modulecmd` on the host leaks into the branch decision.
        let empty_path = work.path().join("empty-path");
        std::fs::create_dir_all(&empty_path).expect("empty path dir");

        // Act — relative `LMOD_CMD` executable from the cwd.
        let relative = run_prologue(
            work.path(),
            empty_path.to_str().expect("utf8 path"),
            "bin/lmod",
        );
        // Act — absolute `LMOD_CMD`.
        let absolute = run_prologue(
            work.path(),
            empty_path.to_str().expect("utf8 path"),
            lmod.to_str().expect("utf8 path"),
        );

        // Assert
        assert!(
            !relative.contains("OXO_FLOW_MODULE_SYSTEM:lmod_cmd:"),
            "relative LMOD_CMD must not take the Lmod branch: {relative}"
        );
        assert!(
            !relative.contains("LMOD_USED"),
            "relative LMOD_CMD must not be executed: {relative}"
        );
        assert!(
            relative.contains(MARKER_MISSING),
            "relative LMOD_CMD must fall through to the missing branch: {relative}"
        );
        assert!(
            absolute.contains("OXO_FLOW_MODULE_SYSTEM:lmod_cmd:"),
            "absolute LMOD_CMD must take the Lmod branch: {absolute}"
        );
        assert!(
            absolute.contains("LMOD_USED"),
            "absolute LMOD_CMD must be executed: {absolute}"
        );
    }

    /// A relative `$LMOD_CMD` falls through to `modulecmd` (the next branch
    /// in the documented chain) instead of being used directly.
    #[cfg(unix)]
    #[test]
    fn relative_lmod_cmd_falls_through_to_modulecmd() {
        // Arrange
        let work = tempfile::tempdir().expect("tempdir");
        let bin = work.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin dir");
        write_executable(&bin.join("lmod"), "#!/bin/sh\nprintf 'LMOD_USED\\n'\n");
        write_executable(
            &bin.join("modulecmd"),
            "#!/bin/sh\nif [ \"$1\" = bash ]; then shift; fi\n\
             if [ \"$1\" = --version ]; then\n\
               echo 'Modules Release 5.0 (fake)' >&2\n\
               exit 0\n\
             fi\nexit 0\n",
        );

        // Act
        let out = run_prologue(work.path(), bin.to_str().expect("utf8 path"), "bin/lmod");

        // Assert
        assert!(
            out.contains("OXO_FLOW_MODULE_SYSTEM:modulecmd:"),
            "relative LMOD_CMD must fall through to modulecmd: {out}"
        );
        assert!(
            !out.contains("OXO_FLOW_MODULE_SYSTEM:lmod_cmd:"),
            "relative LMOD_CMD must not take the Lmod branch: {out}"
        );
        assert!(!out.contains("LMOD_USED"), "{out}");
    }

    #[test]
    fn default_init_sources_all_profile_scripts_with_lmod_last() {
        let script = render_module_init_script(&ModuleInitSpec::Default);
        let loop_line = script
            .lines()
            .find(|line| line.trim_start().starts_with("for _oxo_init in "))
            .expect("default init has a profile.d loop");
        let modules = loop_line.find("/etc/profile.d/modules.sh").unwrap();
        let lmod = loop_line.find("/etc/profile.d/lmod.sh").unwrap();
        let z00 = loop_line.find("/etc/profile.d/z00_lmod.sh").unwrap();
        assert!(
            modules < lmod && lmod < z00,
            "Lmod scripts must be sourced after modules.sh: {loop_line}"
        );
    }

    #[test]
    fn init_paths_are_resolved_relative_to_the_engine_cwd() {
        let ambient = |name: &str| match name {
            "OXO_FLOW_MODULE_INIT_PATHS" => Some(OsString::from("relative/init.sh")),
            _ => None,
        };
        let spec = ModuleInitSpec::from_ambient(&ambient);
        let ModuleInitSpec::Paths(paths) = &spec else {
            panic!("explicit init paths must produce Paths");
        };
        let expected = std::env::current_dir()
            .unwrap()
            .join("relative/init.sh")
            .to_string_lossy()
            .into_owned();
        assert_eq!(paths, &vec![expected.clone()]);
        let rendered = render_module_init_script(&spec);
        assert!(rendered.contains(&expected), "{rendered}");
    }

    #[test]
    fn version_output_requires_a_version_banner_and_rejects_error_words() {
        for valid in [
            "Modules Release 5.0 (fake)",
            "VERSION=3.2.10",
            "Modules based on Lua: Version 8.7.55",
            "Modules 5.0",
            "Lmod version 8.7.55",
        ] {
            assert!(
                version_output_valid(valid).is_ok(),
                "valid version banner rejected: {valid:?}"
            );
        }
        for invalid in [
            "module system error",
            "modulecmd: bad shell",
            "modulecmd: bad option '--foo'",
            "modulecmd: command not found",
            "modulecmd: not found",
            "modulecmd: no such file or directory",
            "Modules Release 5.0 (broken)",
            "modulecmd 5.0",
            "command 5.0",
            "Unable to locate a modulefile for 'x'",
            "Unknown shell type '(--version)'",
            "broken wrapper",
            "gcc/11.2 not loaded",
            "gcc/11.2 missing",
            "gcc/11.2 unavailable",
        ] {
            assert!(
                version_output_valid(invalid).is_err(),
                "invalid version output accepted: {invalid:?}"
            );
        }
    }

    #[test]
    fn exit_zero_load_diagnostics_allow_benign_banners() {
        let benign = [
            "Loaded gcc/11.2 (requires glibc/2.28)",
            "Loaded gcc/11.2 (depends on glibc/2.28)",
            "gcc/11.2 loaded (depends on glibc/2.28)",
            "gcc loaded with no failures (depends on glibc/2.28)",
            "gcc/11.2 (depends on glibc/2.28) loaded",
            "gcc/11.2 loaded with no error",
            "No error loading module gcc/11.2",
            "conflict resolved; gcc/11.2 loaded",
            "gcc/11.2 loaded (0 errors)",
            "gcc/11.2 loaded (0 failed)",
            "gcc/11.2 loaded (zero failures)",
            "gcc/11.2 loaded (errors: 0)",
            "gcc/11.2 loaded (failures: 0)",
            "gcc/11.2 loaded (failed: 0)",
            "gcc/11.2 loaded (no conflicts)",
            "gcc/11.2 loaded (conflicts resolved)",
            "gcc/11.2 loaded (conflict has been resolved)",
            "gcc/11.2 loaded (conflicts have been resolved)",
            "gcc/11.2 loaded (fail-safe mode)",
            "gcc/11.2 loaded (prerequisites satisfied)",
            "gcc/11.2 loaded (prerequisites have been satisfied)",
            "gcc/11.2 loaded without failures",
        ];
        for line in benign {
            assert!(
                first_load_failure_diagnostic(line, true).is_none(),
                "benign success banner rejected: {line:?}"
            );
        }
        let errors = [
            "module system error",
            "ERROR:150: Module 'gcc/11.2' conflicts with 'clang/14'",
            "ERROR:102: Tcl command execution failed: setenv(FOO,,)",
            "ERROR:151: Module 'gcc/11.2' depends on 'dep/1'",
            "Unable to locate a modulefile for 'missing/1'",
            "Lmod has detected the following error: The following module(s) are unknown: \"x\"",
            "module system broken",
            "failed to load module gcc/11.2",
            "gcc/11.2: error: bad modulefile",
            "ERROR",
            "Failed: 10 errors loading gcc/11.2",
            "load failed with 2 failures",
            "gcc/11.2 loaded (10 errors)",
            "gcc/11.2 loaded (20 failures)",
            "gcc/11.2 loaded (100 failed)",
            "Module gcc/11.2 conflicts with clang/14",
            "gcc/11.2 conflicts with clang/14",
            "Module gcc/11.2 depends on dep/1",
            "Module 'gcc/11.2' depends on one of the module(s) 'dep/1'",
            "gcc/11.2 has unmet prerequisites",
            "gcc/11.2 loaded (2 prerequisites missing)",
            "modulecmd: command not found",
            "modulecmd: not found",
            "modulecmd: no such file or directory",
            "modulecmd: bad shell",
            "modulecmd: bad option '--foo'",
            "gcc/11.2 not loaded",
            "gcc/11.2 missing",
            "gcc/11.2 unavailable",
            "module load fails",
            "module fails to load",
        ];
        for line in errors {
            assert!(
                first_load_failure_diagnostic(line, true).is_some(),
                "error diagnostic missed on exit 0: {line:?}"
            );
        }
        // On a nonzero exit the broad hints still extract a useful detail.
        assert!(
            first_load_failure_diagnostic("Loaded gcc/11.2 (requires glibc/2.28)", false).is_some()
        );
    }

    #[test]
    fn timeout_parser_caps_oversized_values() {
        assert_eq!(parse_module_probe_timeout_secs("30"), Some(30));
        assert_eq!(parse_module_probe_timeout_secs(" 45 "), Some(45));
        assert_eq!(
            parse_module_probe_timeout_secs(&u64::MAX.to_string()),
            Some(MAX_MODULE_PROBE_TIMEOUT_SECS)
        );
        assert_eq!(
            parse_module_probe_timeout_secs("1000000000000"),
            Some(MAX_MODULE_PROBE_TIMEOUT_SECS)
        );
        assert_eq!(parse_module_probe_timeout_secs("0"), None);
        assert_eq!(parse_module_probe_timeout_secs("-1"), None);
        assert_eq!(parse_module_probe_timeout_secs("bad"), None);
    }

    #[test]
    fn probe_cache_recovers_from_poisoned_locks() {
        let cache = ModuleProbeCache::default();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _availability = cache.availability.lock().unwrap();
            let _loads = cache.load_probes.lock().unwrap();
            panic!("poison probe caches");
        }));
        let ambient = |name: &str| match name {
            "OXO_FLOW_MODULE_INIT_PATHS" => Some(OsString::new()),
            "PATH" => Some(OsString::from("/nonexistent")),
            _ => None,
        };
        let context = ModuleProbeContext::new(&HashMap::new(), &ambient);
        let _ = cache.check_availability(&context, Duration::from_millis(50));
        let _ = cache.check_modules(
            &["gcc/11.2".to_string()],
            &context,
            Duration::from_millis(50),
        );
    }
}
