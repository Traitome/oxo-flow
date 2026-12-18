//! Registry of running CLI subprocess groups, keyed by run id.
//!
//! The executor spawns each run's `oxo-flow` CLI in its own process group
//! (`process_group(0)`), so signaling the group reaches the CLI and every
//! rule subprocess it spawned — the same group semantics the engine's own
//! timeout enforcement uses. Handlers look the group up here to cancel
//! (SIGTERM → SIGKILL) or pause/resume (SIGSTOP/SIGCONT) a run.

use std::collections::HashMap;
use std::io;
use std::sync::{OnceLock, RwLock};

pub const SIGTERM: nix::sys::signal::Signal = nix::sys::signal::Signal::SIGTERM;
pub const SIGKILL: nix::sys::signal::Signal = nix::sys::signal::Signal::SIGKILL;
pub const SIGSTOP: nix::sys::signal::Signal = nix::sys::signal::Signal::SIGSTOP;
pub const SIGCONT: nix::sys::signal::Signal = nix::sys::signal::Signal::SIGCONT;

/// run id → process group id of the live CLI subprocess.
static REGISTRY: OnceLock<RwLock<HashMap<String, i32>>> = OnceLock::new();

fn registry() -> &'static RwLock<HashMap<String, i32>> {
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Track a live subprocess group under `run_id` (the child's PID doubles as
/// its pgid when spawned with `process_group(0)`).
pub fn register(run_id: &str, pgid: i32) {
    registry()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(run_id.to_string(), pgid);
}

/// Drop tracking after the subprocess has exited.
pub fn unregister(run_id: &str) {
    registry()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(run_id);
}

/// Current process group id for `run_id`, if the subprocess is still tracked.
pub fn pgid(run_id: &str) -> Option<i32> {
    registry()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(run_id)
        .copied()
}

/// Send `sig` to the entire process group identified by `pgid`.
///
/// The crate denies `unsafe_code`, so this goes through `nix`'s safe
/// `killpg` wrapper instead of calling `libc::kill` directly.
pub fn signal_group(pgid: i32, sig: nix::sys::signal::Signal) -> io::Result<()> {
    use nix::unistd::Pid;

    nix::sys::signal::killpg(Pid::from_raw(pgid), sig).map_err(io::Error::from)
}

/// Probe whether the process group identified by `pgid` still has members
/// (signal 0). A group outlives its leader, so this stays true while
/// orphaned rule subprocesses run on; zombies count until reaped, which is
/// fine for grace windows — the reaper drains them.
pub fn group_alive(pgid: i32) -> bool {
    use nix::unistd::Pid;

    nix::sys::signal::killpg(Pid::from_raw(pgid), None::<nix::sys::signal::Signal>).is_ok()
}

/// Interpret a `ps -p <pid> -o stat=` result. Shared by the sync and async
/// probes so their semantics cannot drift: a successful `ps` report
/// containing the zombie marker means dead; when `ps` cannot be consulted
/// the caller's liveness verdict stands (fail-safe toward keeping a run
/// monitored rather than reaping it early).
fn probe_alive_output(out: io::Result<std::process::Output>) -> bool {
    match out {
        Ok(out) if out.status.success() => !String::from_utf8_lossy(&out.stdout).contains('Z'),
        _ => true,
    }
}

/// Probe whether `pid` still exists (signal 0).
///
/// Zombies answer the probe but are semantically dead, so the state is
/// double-checked via `ps`; a zombie counts as gone. When `ps` itself
/// cannot be consulted, the probe result stands (fail-safe toward keeping
/// a run monitored rather than reaping it early).
///
/// Synchronous helper for sync callers and tests; async callers use
/// [`probe_alive_async`] so the `ps` subprocess never blocks a runtime
/// worker thread.
pub fn probe_alive(pid: i32) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    if kill(Pid::from_raw(pid), None).is_err() {
        return false;
    }
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output();
    probe_alive_output(out)
}

/// Non-blocking [`probe_alive`] for async handlers and background tasks:
/// the signal-0 check is a syscall, and the zombie double-check runs `ps`
/// through `tokio::process` instead of blocking a tokio worker thread.
pub async fn probe_alive_async(pid: i32) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    if kill(Pid::from_raw(pid), None).is_err() {
        return false;
    }
    let out = tokio::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .await;
    probe_alive_output(out)
}

/// Interpret a `ps -p <pid> -o args=` result (shared by the sync and async
/// identity probes). An unavailable `ps` fails closed: identity is unproven.
fn looks_like_oxo_flow_output(out: io::Result<std::process::Output>, hint: Option<&str>) -> bool {
    match out {
        Ok(out) => cmdline_is_oxo_flow(&String::from_utf8_lossy(&out.stdout), hint),
        Err(_) => false,
    }
}

/// Best-effort guard against pid recycling: after a restart, a reused pid
/// may be alive but belong to an unrelated process. The command line is
/// inspected for the CLI; a mismatch means the recorded pid is stale.
///
/// The match is ANCHORED, not a bare substring: the recorded process must
/// be the oxo-flow CLI itself (its binary path as the FIRST argv element)
/// or the executor's `sh -c` wrapper (an `.exit-code` path directly before
/// the binary token). A process whose command line merely MENTIONS
/// "oxo-flow" — an editor session, `grep -r oxo-flow`, a shell whose cwd
/// contains the name — must NOT pass the probe; the guard's only job is to
/// prove the pid belongs to a run the server itself started.
///
/// Synchronous helper; async callers use [`looks_like_oxo_flow_async`].
pub fn looks_like_oxo_flow(pid: i32) -> bool {
    let hint = resolved_binary_hint();
    let out = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "args="])
        .output();
    looks_like_oxo_flow_output(out, hint.as_deref())
}

/// Non-blocking [`looks_like_oxo_flow`] for async handlers and background
/// tasks: `ps` runs through `tokio::process`.
pub async fn looks_like_oxo_flow_async(pid: i32) -> bool {
    let hint = resolved_binary_hint();
    let out = tokio::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "args="])
        .output()
        .await;
    looks_like_oxo_flow_output(out, hint.as_deref())
}

/// The resolved CLI path, when it is discriminating enough to match against
/// a `ps args=` line. A bare program name (`oxo-flow`) is skipped: it would
/// not distinguish the CLI from an editor or a `grep`.
fn resolved_binary_hint() -> Option<String> {
    let path = crate::executor::find_oxo_flow_binary();
    (path.components().count() > 1).then(|| path.to_string_lossy().into_owned())
}

/// Whether one `ps` args= line belongs to the oxo-flow CLI or its wrapper.
///
/// Two accepted shapes, both anchored on the command line's structure:
///   - the CLI itself: the FIRST argv element is the oxo-flow binary (a
///     path whose file name is `oxo-flow`, or the bare name from a PATH
///     lookup — the executor's payload);
///   - the executor's wrapper (see [`crate::executor`]): the line carries
///     an exit-record path (file name `.exit-code`) followed by the exact
///     payload composition — the oxo-flow binary, optionally behind the
///     `sudo -n -u <user>` prefix and/or the `unshare … --` namespace
///     wrapper (issue #1401).
///
/// `binary_hint` is the RESOLVED CLI path (executor's `OXO_FLOW_BIN` /
/// target-dir lookup). Matching against it fixes two blind spots of the
/// token heuristic: a binary path containing spaces (ps joins argv with
/// single spaces, so token alignment fails) and a forged `sudo` prefix (the
/// shape is now validated as `-n -u <user>`). Only a command that STARTS
/// with the resolved binary is accepted, so a line that merely mentions the
/// path (e.g. `grep <path>`) never passes.
fn cmdline_is_oxo_flow(args: &str, binary_hint: Option<&str>) -> bool {
    if args.trim().is_empty() {
        return false;
    }
    if let Some(binary) = binary_hint
        && starts_with_command(args, binary)
    {
        return true;
    }
    let tokens: Vec<&str> = args.split_whitespace().collect();
    if is_oxo_flow_token(tokens[0]) {
        return true;
    }
    for (i, token) in tokens.iter().enumerate() {
        if std::path::Path::new(token)
            .file_name()
            .is_some_and(|f| f == ".exit-code")
            && payload_is_oxo_flow(&tokens[i + 1..])
        {
            return true;
        }
    }
    // Wrapper whose binary path contains spaces: locate the exit record in
    // the raw line and require the wrapped command to start with the
    // resolved binary path.
    if let Some(binary) = binary_hint {
        let mut rest = args;
        while let Some(pos) = find_exit_record(rest) {
            let after = &rest[pos + ".exit-code".len()..];
            if payload_command_is_binary(after, binary) {
                return true;
            }
            rest = after;
        }
    }
    false
}

/// Split the first whitespace-delimited token off `input`, returning the
/// token and the remainder (which keeps its original spacing).
fn take_token(input: &str) -> (&str, &str) {
    let input = input.trim_start();
    match input.find(char::is_whitespace) {
        Some(i) => (&input[..i], &input[i..]),
        None => (input, ""),
    }
}

/// Whether `args` begins with `command` followed by a token boundary.
fn starts_with_command(args: &str, command: &str) -> bool {
    args.trim_start()
        .strip_prefix(command)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

/// Whether the wrapped command (the text after the exit record) is the
/// resolved CLI, after validating the optional `sudo -n -u <user>` and
/// `unshare … --` prefixes. Comparisons are prefix-based so binary paths
/// containing spaces survive ps's whitespace joining.
fn payload_command_is_binary(after_exit_record: &str, binary: &str) -> bool {
    let (mut token, mut rest) = take_token(after_exit_record);
    if token == "sudo" {
        // The executor only ever emits this exact shape; anything else is
        // not its spawn.
        let (flag_n, r1) = take_token(rest);
        let (flag_u, r2) = take_token(r1);
        let (user, r3) = take_token(r2);
        if flag_n != "-n" || flag_u != "-u" || user.is_empty() || user.starts_with('-') {
            return false;
        }
        let (cmd, r4) = take_token(r3);
        token = cmd;
        rest = r4;
    }
    if token == "unshare" {
        let mut remainder = rest;
        loop {
            let (flag, next) = take_token(remainder);
            if flag.is_empty() {
                return false;
            }
            if flag == "--" {
                return starts_with_command(next, binary);
            }
            remainder = next;
        }
    }
    // Rejoin the token with its original trailing text: a binary path with
    // spaces spans several whitespace tokens.
    starts_with_command(&format!("{token}{rest}"), binary)
}

/// Whether a token sequence is the executor's payload with the CLI at its
/// head, skipping the optional wrappers the executor may prepend: the legacy
/// `sudo -n -u <user>` prefix, then the `unshare <flags> --` namespace
/// wrapper (issue #1401). Anything else at the head is not the payload.
fn payload_is_oxo_flow(tokens: &[&str]) -> bool {
    let mut rest = tokens;
    if rest.first() == Some(&"sudo") {
        // Validate the executor's exact shape (`sudo -n -u <user>`) instead
        // of blindly skipping four tokens: a forged `sudo -x -u <user>`
        // must not pass this fast path.
        let Some(flags) = rest.get(1..4) else {
            return false;
        };
        if flags[0] != "-n" || flags[1] != "-u" || flags[2].is_empty() || flags[2].starts_with('-')
        {
            return false;
        }
        rest = rest.get(4..).unwrap_or_default();
    }
    if rest.first() == Some(&"unshare") {
        // Skip the wrapper's options up to the `--` separator; the wrapped
        // command is the token directly after it.
        let Some(sep) = rest.iter().position(|t| *t == "--") else {
            return false;
        };
        rest = rest.get(sep + 1..).unwrap_or_default();
    }
    rest.first().is_some_and(|t| is_oxo_flow_token(t))
}

/// Byte offset of an exit-record token in a raw `ps args=` line.
///
/// The occurrence must START a token: `a.exit-code` is not the executor's
/// record. (The token loop above already matches whole tokens; this raw
/// scan is for binary paths containing spaces, where tokenization fails.)
fn find_exit_record(args: &str) -> Option<usize> {
    let mut base = 0usize;
    while let Some(pos) = args[base..].find(".exit-code") {
        let abs = base + pos;
        let starts_token = abs == 0
            || args[..abs]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_whitespace() || c == '/');
        if starts_token {
            return Some(abs);
        }
        base = abs + 1;
    }
    None
}

fn is_oxo_flow_token(token: &str) -> bool {
    std::path::Path::new(token)
        .file_name()
        .is_some_and(|f| f == "oxo-flow")
}

/// Group-level identity guard for the case where the group LEADER has been
/// reaped but the group itself survives — the wrapper `sh` died while the
/// orphaned CLI and rule subprocesses keep running under the same pgid (the
/// window `cancel_run`'s DB-pid fallback must cover, issue #136 tier-2).
/// The leader's command line is gone, so every surviving member is scanned:
/// at least one must look like the CLI or its wrapper.
///
/// Interpret a `ps -e -o pid=,pgid=,args=` result (shared by the sync and
/// async group probes). A failed `ps` fails closed (identity unproven).
fn group_looks_like_output(
    out: io::Result<std::process::Output>,
    pgid: i32,
    hint: Option<&str>,
) -> bool {
    match out {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).lines().any(|line| {
                // Skip the padded `pid`/`pgid` columns while keeping the
                // args text RAW: re-joining whitespace tokens would rewrite
                // a binary path that itself contains spaces.
                let member_pgid = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|g| g.parse::<i32>().ok());
                member_pgid == Some(pgid) && cmdline_is_oxo_flow(after_n_fields(line, 2), hint)
            })
        }
        _ => false,
    }
}

/// `ps -g <pgid>` means something different per platform (user group here,
/// session-or-group on Linux), so all processes are enumerated and filtered
/// on the `pgid` column instead — identical output on both.
///
/// Synchronous helper; async callers use [`group_looks_like_oxo_flow_async`].
pub fn group_looks_like_oxo_flow(pgid: i32) -> bool {
    let hint = resolved_binary_hint();
    let out = std::process::Command::new("ps")
        .args(["-e", "-o", "pid=,pgid=,args="])
        .output();
    group_looks_like_output(out, pgid, hint.as_deref())
}

/// Non-blocking [`group_looks_like_oxo_flow`] for async handlers: `ps` runs
/// through `tokio::process`.
pub async fn group_looks_like_oxo_flow_async(pgid: i32) -> bool {
    let hint = resolved_binary_hint();
    let out = tokio::process::Command::new("ps")
        .args(["-e", "-o", "pid=,pgid=,args="])
        .output()
        .await;
    group_looks_like_output(out, pgid, hint.as_deref())
}

/// The raw remainder of `line` after skipping its first `n` whitespace
/// fields (internal spacing is preserved).
fn after_n_fields(line: &str, n: usize) -> &str {
    let mut rest = line;
    for _ in 0..n {
        let (token, next) = take_token(rest);
        if token.is_empty() {
            return "";
        }
        rest = next;
    }
    rest.trim_start()
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::CommandExt;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::Duration;

    fn spawn_sleep_child() -> std::process::Child {
        // process_group(0) makes the child a group leader; child.id() == pgid.
        Command::new("sleep")
            .arg("5")
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep")
    }

    /// The executor's wrapper composition (`sh -c <script> sh <exitfile>
    /// <binary> run …`): its first argv element is `sh`, the binary token
    /// follows the exit record.
    fn spawn_wrapper_child(exit_file: &std::path::Path, binary: &str) -> std::process::Child {
        Command::new("sh")
            .args(["-c", "f=\"$1\"; shift; sleep 5"])
            .arg("sh")
            .arg(exit_file)
            .arg(binary)
            .arg("run")
            .arg("wf.oxoflow")
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn wrapper-shaped child")
    }

    /// A process whose argv[0] merely mentions `oxo-flow`.
    fn spawn_forged_mention_child() -> std::process::Child {
        Command::new("sh")
            .args(["-c", "exec -a 'grep -r oxo-flow .' sleep 5"])
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn forged-argv child")
    }

    #[test]
    fn register_and_lookup_roundtrip() {
        let mut child = spawn_sleep_child();
        let pid = child.id() as i32;
        super::register("run-1", pid);
        assert_eq!(super::pgid("run-1"), Some(pid));
        super::unregister("run-1");
        assert_eq!(super::pgid("run-1"), None);
        let _ = super::signal_group(pid, super::SIGKILL);
        let _ = child.wait();
    }

    #[test]
    fn sigstop_freezes_group_and_sigcont_resumes() {
        let mut child = spawn_sleep_child();
        let pgid = child.id() as i32;
        // STOP the group; the child must NOT exit while stopped.
        super::signal_group(pgid, super::SIGSTOP).expect("sigstop");
        thread::sleep(Duration::from_millis(300));
        assert!(
            child.try_wait().expect("try_wait").is_none(),
            "stopped child must not exit"
        );
        // CONT the group; the child exits shortly after (sleep 5 → kill).
        super::signal_group(pgid, super::SIGCONT).expect("sigcont");
        super::signal_group(pgid, super::SIGKILL).expect("sigkill");
        child.wait().expect("wait");
    }

    /// A process whose command line merely MENTIONS "oxo-flow" (an editor
    /// session, `grep -r oxo-flow`, a forged argv[0]) must fail the
    /// identity probe — the guard is anchored, not a bare substring match.
    #[test]
    fn looks_like_oxo_flow_rejects_substring_mentions() {
        let mut child = Command::new("sh")
            .args(["-c", "exec -a 'grep -r oxo-flow .' sleep 5"])
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn forged-argv child");
        let pid = child.id() as i32;
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !super::looks_like_oxo_flow(pid),
            "a substring mention of oxo-flow must not pass the identity probe"
        );
        let _ = super::signal_group(pid, super::SIGKILL);
        let _ = child.wait();
    }

    /// The executor's wrapper composition (`sh -c <script> sh <exitfile>
    /// <binary> run …`) must pass the identity probe even though its first
    /// argv element is `sh` — the binary token follows the exit record.
    #[test]
    fn looks_like_oxo_flow_accepts_executor_wrapper_shape() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exit_file = dir.path().join(".exit-code");
        // Stand-in script body that only sleeps — the binary path need not
        // exist; `ps` sees the command line either way.
        let mut child = Command::new("sh")
            .args(["-c", "f=\"$1\"; shift; sleep 5"])
            .arg("sh")
            .arg(&exit_file)
            .arg("/opt/oxo/bin/oxo-flow")
            .arg("run")
            .arg("wf.oxoflow")
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn wrapper-shaped child");
        let pid = child.id() as i32;
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            super::looks_like_oxo_flow(pid),
            "the executor wrapper shape must pass the identity probe"
        );
        let _ = super::signal_group(pid, super::SIGKILL);
        let _ = child.wait();
    }

    /// The identity guard is anchored on the command line's STRUCTURE:
    /// substring presence decides nothing.
    #[test]
    fn cmdline_identity_is_anchored_not_substring() {
        // Mentions without structure must fail.
        assert!(!super::cmdline_is_oxo_flow("grep -r oxo-flow .", None));
        assert!(!super::cmdline_is_oxo_flow(
            "vim /tmp/oxo-flow-analysis.txt",
            None
        ));
        assert!(!super::cmdline_is_oxo_flow("sh -c oxo-flow", None));
        assert!(!super::cmdline_is_oxo_flow("", None));
        // An exit-record path WITHOUT the binary token must fail.
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c 'echo hi' sh /tmp/run/.exit-code echo hi",
            None
        ));
        // A binary whose name merely CONTAINS "oxo-flow" must fail.
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code /usr/bin/oxo-flow-bench run wf",
            None
        ));
        // The CLI itself: binary path or bare name as the FIRST argv element.
        assert!(super::cmdline_is_oxo_flow(
            "/usr/local/bin/oxo-flow run wf.oxoflow --workdir /tmp/run",
            None
        ));
        assert!(super::cmdline_is_oxo_flow("oxo-flow run wf.oxoflow", None));
        // The executor wrapper: exit record directly before the binary…
        assert!(super::cmdline_is_oxo_flow(
            "sh -c f=\"$1\"; shift; \"$@\"; rc=$?; printf '%s' \"$rc\" > \"$f\"; exit \"$rc\" sh /tmp/run/.exit-code /usr/local/bin/oxo-flow run wf.oxoflow --workdir /tmp/run",
            None
        ));
        // …including the sudo prefix (`sudo -n -u <user>` between them).
        assert!(super::cmdline_is_oxo_flow(
            "sh -c f=\"$1\"; shift; \"$@\"; rc=$?; printf '%s' \"$rc\" > \"$f\"; exit \"$rc\" sh /tmp/run/.exit-code sudo -n -u bioinfo /usr/local/bin/oxo-flow run wf.oxoflow",
            None
        ));
        // …and the userns wrapper (#1401): `unshare <flags> -- <binary>`.
        assert!(super::cmdline_is_oxo_flow(
            "sh -c f=\"$1\"; shift; \"$@\"; rc=$?; printf '%s' \"$rc\" > \"$f\"; exit \"$rc\" sh /tmp/run/.exit-code unshare --user --map-root-user --pid --fork --mount-proc --kill-child=SIGTERM -- /usr/local/bin/oxo-flow run wf.oxoflow",
            None
        ));
        // A userns wrapper WITHOUT the `--` separator is not the executor's
        // spawn shape: the wrapped command is not identifiable.
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code unshare --user --pid /usr/local/bin/oxo-flow run wf",
            None
        ));
        // A wrapper whose wrapped command is NOT the CLI must fail.
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code unshare --user --pid -- /bin/sleep 30",
            None
        ));
        // The token fast path must validate the sudo shape too: a forged
        // `-x` must not skip the check even when the binary path has no
        // spaces (hint present or absent).
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code sudo -x -u bioinfo /usr/local/bin/oxo-flow run wf",
            Some("/usr/local/bin/oxo-flow")
        ));
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code sudo -x -u bioinfo /usr/local/bin/oxo-flow run wf",
            None
        ));
    }

    /// The resolved binary path fixes the two token-heuristic blind spots: a
    /// binary path containing spaces, and a forged sudo prefix. The wrapped
    /// command must START with the resolved path; a mere mention never
    /// passes.
    #[test]
    fn resolved_binary_matching_handles_spaces_and_validates_sudo() {
        let binary = "/opt/my tools/bin/oxo-flow";
        // userns wrapper with a path containing spaces.
        assert!(super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code unshare --user --pid --fork --mount-proc --kill-child=SIGTERM -- /opt/my tools/bin/oxo-flow run wf.oxoflow",
            Some(binary)
        ));
        // Direct payload with spaces.
        assert!(super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code /opt/my tools/bin/oxo-flow run wf",
            Some(binary)
        ));
        // sudo + unshare (not combined by the executor today, but the shape
        // validation must handle both prefixes).
        assert!(super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code sudo -n -u bioinfo unshare --user -- /opt/my tools/bin/oxo-flow run wf",
            Some(binary)
        ));
        // A forged sudo shape must fail.
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code sudo -x -u bioinfo /opt/my tools/bin/oxo-flow run wf",
            Some(binary)
        ));
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code sudo bioinfo /opt/my tools/bin/oxo-flow run wf",
            Some(binary)
        ));
        // A line that merely MENTIONS the resolved path must fail.
        assert!(!super::cmdline_is_oxo_flow(
            "grep -r /opt/my tools/bin/oxo-flow /tmp",
            Some(binary)
        ));
        // A different binary after the wrapper must fail even with a hint.
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/.exit-code unshare --user -- /bin/sleep 30",
            Some(binary)
        ));
        // A file named `a.exit-code` is not the executor's exit record.
        assert!(!super::cmdline_is_oxo_flow(
            "sh -c x sh /tmp/run/a.exit-code unshare --user -- /opt/my tools/bin/oxo-flow run wf",
            Some(binary)
        ));
    }

    /// A group whose only member is a plain `sleep` must fail the group
    /// probe; a group with an oxo-flow-shaped member passes (the shape a
    /// reaped wrapper leader leaves behind: orphaned CLI, no leader). The
    /// CLI-shaped member is its OWN group leader — joining an existing
    /// leader's group from the test races `setpgid` on macOS, and the
    /// reaped-leader scenario is covered end-to-end by the integration test.
    #[test]
    fn group_identity_scans_surviving_members() {
        let mut member = Command::new("sh")
            .args(["-c", "f=\"$1\"; shift; sleep 5"])
            .arg("sh")
            .arg("/tmp/run/.exit-code")
            .arg("/opt/oxo/bin/oxo-flow")
            .arg("run")
            .arg("wf.oxoflow")
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn CLI-shaped group member");
        let pgid = member.id() as i32;
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            super::group_looks_like_oxo_flow(pgid),
            "a group with an oxo-flow-shaped member must pass"
        );
        // A group of unrelated processes must fail the group probe.
        let mut plain = spawn_sleep_child();
        assert!(!super::group_looks_like_oxo_flow(plain.id() as i32));
        let _ = super::signal_group(pgid, super::SIGKILL);
        let _ = super::signal_group(plain.id() as i32, super::SIGKILL);
        let _ = member.wait();
        let _ = plain.wait();
    }

    #[test]
    fn probe_alive_tracks_process_lifecycle() {
        let mut child = spawn_sleep_child();
        let pid = child.id() as i32;
        assert!(super::probe_alive(pid), "live child must probe alive");
        super::signal_group(pid, super::SIGKILL).expect("kill");
        let _ = child.wait();
        // Give the reaper a moment; then the pid must probe dead.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while super::probe_alive(pid) && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !super::probe_alive(pid),
            "killed-and-reaped child must probe dead"
        );
    }

    /// The shared verdict parsers preserve the exact sync semantics for the
    /// edge cases a live child cannot deterministically reproduce: zombie
    /// status output, missing `ps` (fail-safe for liveness, fail-closed for
    /// identity), non-zero `ps` exit, and anchored group-member matching.
    #[test]
    fn ps_output_verdict_semantics() {
        fn output(code: i32, stdout: &str) -> std::process::Output {
            std::process::Output {
                status: std::process::ExitStatus::from_raw(code),
                stdout: stdout.as_bytes().to_vec(),
                stderr: Vec::new(),
            }
        }
        let missing_ps = || {
            Err::<std::process::Output, std::io::Error>(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "ps missing",
            ))
        };

        // Liveness: live stat is alive, any zombie marker is dead; when ps
        // cannot be consulted the liveness verdict stands (fail-safe).
        assert!(super::probe_alive_output(Ok(output(0, "S+\n"))));
        assert!(!super::probe_alive_output(Ok(output(0, "Z+\n"))));
        assert!(!super::probe_alive_output(Ok(output(0, "Z\n"))));
        assert!(super::probe_alive_output(Ok(output(1 << 8, ""))));
        assert!(super::probe_alive_output(missing_ps()));

        // Identity: anchored cmdline matching; missing ps fails closed.
        assert!(!super::looks_like_oxo_flow_output(missing_ps(), None));
        assert!(super::looks_like_oxo_flow_output(
            Ok(output(0, "/usr/local/bin/oxo-flow run wf\n")),
            None
        ));
        assert!(!super::looks_like_oxo_flow_output(
            Ok(output(0, "grep -r oxo-flow .\n")),
            None
        ));

        // Group: non-zero ps or missing ps fails closed; only a member whose
        // pgid column matches and whose args pass the identity guard counts.
        assert!(!super::group_looks_like_output(missing_ps(), 42, None));
        assert!(!super::group_looks_like_output(
            Ok(output(1 << 8, "")),
            42,
            None
        ));
        assert!(super::group_looks_like_output(
            Ok(output(
                0,
                "  101    42 /usr/local/bin/oxo-flow run wf\n  202    43 sleep 5\n"
            )),
            42,
            None
        ));
        assert!(!super::group_looks_like_output(
            Ok(output(0, "  101    42 sleep 5\n")),
            42,
            None
        ));
    }

    /// The async probe must match the sync probe's definition of alive: live
    /// children answer alive, killed-and-reaped children answer dead.
    #[tokio::test]
    async fn async_probe_alive_tracks_process_lifecycle() {
        let mut child = spawn_sleep_child();
        let pid = child.id() as i32;
        assert!(
            super::probe_alive_async(pid).await,
            "live child must probe alive"
        );
        super::signal_group(pid, super::SIGKILL).expect("kill");
        let _ = child.wait();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while super::probe_alive_async(pid).await && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !super::probe_alive_async(pid).await,
            "killed-and-reaped child must probe dead"
        );
    }

    /// A killed-but-unreaped child is a zombie: signal 0 still succeeds, but
    /// both the sync and async probes must report it dead (the `ps` stat
    /// double-check, not ESRCH, is what answers).
    #[tokio::test]
    async fn async_and_sync_probe_report_zombie_as_dead() {
        let mut child = spawn_sleep_child();
        let pid = child.id() as i32;
        super::signal_group(pid, super::SIGKILL).expect("kill");
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let sync_dead = !super::probe_alive(pid);
            let async_dead = !super::probe_alive_async(pid).await;
            if sync_dead && async_dead {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "killed child (zombie) must probe dead through both probes"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Not waited for yet: the pid still exists and answers signal 0, so
        // the dead verdict came from the zombie state check.
        assert!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok(),
            "an unreaped zombie must still answer kill(pid, 0)"
        );
        child.wait().expect("reap zombie");
    }

    /// Async identity probe keeps the anchored wrapper match and rejects a
    /// process that merely mentions the CLI name.
    #[tokio::test]
    async fn async_looks_like_oxo_flow_preserves_cmdline_semantics() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exit_file = dir.path().join(".exit-code");
        let mut wrapper = spawn_wrapper_child(&exit_file, "/opt/oxo/bin/oxo-flow");
        let wrapper_pid = wrapper.id() as i32;
        let mut forged = spawn_forged_mention_child();
        let forged_pid = forged.id() as i32;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            super::looks_like_oxo_flow_async(wrapper_pid).await,
            "the executor wrapper shape must pass the async identity probe"
        );
        assert!(
            !super::looks_like_oxo_flow_async(forged_pid).await,
            "a substring mention of oxo-flow must not pass the async identity probe"
        );
        let _ = super::signal_group(wrapper_pid, super::SIGKILL);
        let _ = super::signal_group(forged_pid, super::SIGKILL);
        let _ = wrapper.wait();
        let _ = forged.wait();
    }

    /// Async group identity probe scans surviving members like the sync one.
    #[tokio::test]
    async fn async_group_identity_scans_surviving_members() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut member =
            spawn_wrapper_child(&dir.path().join(".exit-code"), "/opt/oxo/bin/oxo-flow");
        let pgid = member.id() as i32;
        let mut plain = spawn_sleep_child();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            super::group_looks_like_oxo_flow_async(pgid).await,
            "a group with an oxo-flow-shaped member must pass"
        );
        assert!(
            !super::group_looks_like_oxo_flow_async(plain.id() as i32).await,
            "a group of unrelated processes must fail"
        );
        let _ = super::signal_group(pgid, super::SIGKILL);
        let _ = super::signal_group(plain.id() as i32, super::SIGKILL);
        let _ = member.wait();
        let _ = plain.wait();
    }
}
