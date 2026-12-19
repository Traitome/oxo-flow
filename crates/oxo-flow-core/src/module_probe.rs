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
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::environment::escape_for_sh_single_quote;
use crate::executor::process::{parse_env_passthrough, rule_shell_env_vars};

/// Operator-facing diagnosis when no module command was found at all.
pub(crate) const MODULES_UNAVAILABLE_REASON: &str =
    "environment modules (modulecmd) is not installed or not in PATH";

/// Default bound for one module-system probe spawn (issue #1656 review F6).
pub(crate) const DEFAULT_MODULE_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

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
elif [ -n "${LMOD_CMD:-}" ] && [ -x "${LMOD_CMD}" ]; then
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
    if [ -z "$_oxo_mc_ver" ]; then
        # Empty output means the shell-first form is unsupported (a direct-only
        # wrapper fails on the extra `bash` argument).
        _oxo_mc_style=direct
    else
        case "$_oxo_mc_ver" in
            *[Uu]nknown*|*[Uu]sage*|*[Ii]nvalid*|*"not found"*|*"Unable to"*|*"ERROR:"*|*[Ee]rror:*|*[Bb]roken*|*"cannot"*|*"failed"*) _oxo_mc_style=direct ;;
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
    let stdout_reader = std::thread::spawn(move || read_all(stdout));
    let stderr_reader = std::thread::spawn(move || read_all(stderr));
    let deadline = Instant::now() + timeout;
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
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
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

/// Broad load-failure signatures (issue #1656 review): legacy Environment
/// Modules and quiet Lmod wrappers can exit 0 while printing conflict/Tcl/
/// dependency/broken-wrapper diagnostics. Success banners such as
/// `Loading gcc/11.2` or `Module gcc/11.2 loaded` do not match these.
const LOAD_FAILURE_DIAGNOSTICS: &[&str] = &[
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

fn first_load_failure_diagnostic(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if FAILURE_DIAGNOSTICS
            .iter()
            .chain(LOAD_FAILURE_DIAGNOSTICS.iter())
            .any(|pattern| lower.contains(pattern))
        {
            return Some(truncate_diag(trimmed));
        }
    }
    None
}

fn first_failure_diagnostic(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if FAILURE_DIAGNOSTICS
            .iter()
            .any(|pattern| lower.contains(pattern))
        {
            return Some(truncate_diag(trimmed));
        }
    }
    None
}

const VERSION_ERROR_MARKERS: &[&str] = &[
    "unknown shell",
    "invalid shell",
    "unknown option",
    "invalid option",
    "unknown command",
    "invalid command",
    "usage:",
    "command not found",
    "not found",
    "no such file",
    "error:",
    "failed to",
    "unable to",
    "broken",
    "cannot",
];

fn version_output_valid(text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("produced no version output".to_string());
    }
    if let Some(diag) = first_failure_diagnostic(trimmed) {
        return Err(format!("printed an error: {diag}"));
    }
    for line in trimmed.lines() {
        let lower = line.to_ascii_lowercase();
        if VERSION_ERROR_MARKERS
            .iter()
            .any(|marker| lower.contains(marker))
        {
            return Err(format!(
                "printed error-like output: {}",
                truncate_diag(line.trim())
            ));
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.contains("module") && !trimmed.chars().any(|c| c.is_ascii_digit()) {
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
                let reason = match first_load_failure_diagnostic(&section.body) {
                    Some(diag) => {
                        format!("module load failed (exit status {}): {diag}", section.rc)
                    }
                    None => format!("module load exited with status {}", section.rc),
                };
                failures.push((token.clone(), reason));
            }
            Some(section) => {
                if let Some(diag) = first_load_failure_diagnostic(&section.body) {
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
            .expect("module probe cache mutex poisoned");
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
            .expect("module probe cache mutex poisoned");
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
}
