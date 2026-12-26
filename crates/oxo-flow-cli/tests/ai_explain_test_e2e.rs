//! End-to-end CLI regression tests for issues #1696, #1697, and #1699.
//!
//! A strict loopback Anthropic endpoint answers every request: it rejects a
//! request whose `messages` array does not strictly alternate `user` /
//! `assistant` (the HTTP 400 Anthropic returns), records the raw request
//! bodies, and replays a scripted reply per call. The provider is driven
//! through the real production binary with a scrubbed environment, so what
//! is asserted is the shipped wire shape, session archive, and exit code.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const STUB_LIFETIME: Duration = Duration::from_secs(60);

#[derive(Clone)]
enum Reply {
    Text(String),
    Error(u16, String),
}

struct ScriptedMock {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    violations: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ScriptedMock {
    fn spawn(replies: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        listener.set_nonblocking(true).expect("nonblocking mock");
        let url = format!("http://{}", listener.local_addr().expect("local addr"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let violations = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_requests = Arc::clone(&requests);
        let thread_violations = Arc::clone(&violations);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut queue: VecDeque<Reply> = replies.into();
            let mut last: Option<Reply> = None;
            let deadline = Instant::now() + STUB_LIFETIME;
            while Instant::now() < deadline && !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let request = read_http_request(&mut stream);
                        let body = request_body(&request);
                        let violation = body.as_deref().and_then(strict_anthropic_violation);
                        if let Some(ref v) = violation {
                            thread_violations.lock().expect("lock").push(v.clone());
                        }
                        thread_requests.lock().expect("lock").push(request.clone());
                        let reply = if violation.is_some() {
                            Reply::Error(
                                400,
                                "messages: roles must alternate between \"user\" and \"assistant\""
                                    .to_string(),
                            )
                        } else {
                            let next = queue.pop_front().unwrap_or_else(|| {
                                last.clone().unwrap_or(Reply::Text("OK".into()))
                            });
                            last = Some(next.clone());
                            next
                        };
                        write_reply(&mut stream, &reply);
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url,
            requests,
            violations,
            stop,
            handle: Some(handle),
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("lock").clone()
    }

    fn violations(&self) -> Vec<String> {
        self.violations.lock().expect("lock").clone()
    }
}

impl Drop for ScriptedMock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn write_reply(stream: &mut TcpStream, reply: &Reply) {
    let (status, payload) = match reply {
        Reply::Text(text) => (
            "200 OK",
            serde_json::json!({
                "content": [{"type": "text", "text": text}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 3, "output_tokens": 5}
            })
            .to_string(),
        ),
        Reply::Error(code, message) => (
            match *code {
                400 => "400 Bad Request",
                401 => "401 Unauthorized",
                500 => "500 Internal Server Error",
                _ => "500 Internal Server Error",
            },
            serde_json::json!({"error": {"message": message}}).to_string(),
        ),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn read_http_request(stream: &mut TcpStream) -> String {
    stream.set_nonblocking(false).expect("blocking stream");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(head_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if buf.len() >= head_end + 4 + length {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn request_body(request: &str) -> Option<String> {
    let (_, body) = request.split_once("\r\n\r\n")?;
    Some(body.to_string())
}

/// Returns a description of the violation when the body's `messages` array
/// does not strictly alternate `user`/`assistant`, or carries an empty text
/// turn — exactly the two shapes Anthropic rejects with HTTP 400.
fn strict_anthropic_violation(body: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let messages = json["messages"].as_array()?;
    let mut previous: Option<String> = None;
    for (i, message) in messages.iter().enumerate() {
        let role = message["role"].as_str().unwrap_or("").to_string();
        if previous.as_deref() == Some(role.as_str()) {
            return Some(format!(
                "consecutive {role} messages at index {i} (roles: {:?})",
                roles(messages)
            ));
        }
        if let Some(text) = message["content"].as_str()
            && text.trim().is_empty()
        {
            return Some(format!("empty text message at index {i}"));
        }
        if let Some(blocks) = message["content"].as_array() {
            let mut saw_text = false;
            for (j, block) in blocks.iter().enumerate() {
                match block["type"].as_str() {
                    Some("text") => saw_text = true,
                    Some("tool_result") if saw_text => {
                        return Some(format!(
                            "tool_result block after a text block at message {i} block {j}"
                        ));
                    }
                    _ => {}
                }
            }
        }
        previous = Some(role);
    }
    None
}

#[test]
fn strict_anthropic_violation_rejects_tool_result_after_text_block() {
    let invalid = serde_json::json!({
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "c1", "name": "t", "input": {}},
                {"type": "tool_use", "id": "c2", "name": "t", "input": {}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "c1", "content": "r1"},
                {"type": "text", "text": "note"},
                {"type": "tool_result", "tool_use_id": "c2", "content": "r2"}
            ]}
        ]
    })
    .to_string();
    let violation = strict_anthropic_violation(&invalid).expect("ordering violation");
    assert!(
        violation.contains("tool_result block after a text block"),
        "unexpected violation: {violation}"
    );

    let valid = serde_json::json!({
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "c1", "name": "t", "input": {}},
                {"type": "tool_use", "id": "c2", "name": "t", "input": {}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "c1", "content": "r1"},
                {"type": "tool_result", "tool_use_id": "c2", "content": "r2"},
                {"type": "text", "text": "note"}
            ]}
        ]
    })
    .to_string();
    assert_eq!(strict_anthropic_violation(&valid), None);
}

fn roles(messages: &[serde_json::Value]) -> Vec<String> {
    messages
        .iter()
        .map(|m| m["role"].as_str().unwrap_or("").to_string())
        .collect()
}

fn cli(workdir: &Path, mock: &ScriptedMock) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_oxo-flow"));
    cmd.env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", workdir)
        .env("NO_COLOR", "1")
        .env("OXO_FLOW_AI_CONFIG", workdir.join("no-saved-ai.json"))
        .env("OXO_FLOW_AI_SESSION_DIR", workdir.join("sessions"))
        .env("OXO_FLOW_AI_PROVIDER", "claude")
        .env("ANTHROPIC_AUTH_TOKEN", "test-key")
        .env("ANTHROPIC_BASE_URL", &mock.url)
        .env("ANTHROPIC_MODEL", "test-model")
        .current_dir(workdir);
    cmd
}

fn run(cmd: &mut Command) -> Output {
    cmd.output().expect("oxo-flow spawns")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The one saved session document under `<workdir>/sessions`.
fn only_session(workdir: &Path) -> serde_json::Value {
    let dir = workdir.join("sessions");
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .collect();
    assert_eq!(
        files.len(),
        1,
        "expected exactly one session file: {files:?}"
    );
    serde_json::from_str(&std::fs::read_to_string(files[0].path()).unwrap()).unwrap()
}

const SIMPLE_WORKFLOW: &str = r#"[workflow]
name = "explain-e2e"
version = "1.0.0"

[[rules]]
name = "step1"
output = ["out.txt"]
shell = "echo hi > out.txt"
"#;

const EXPLAIN_JSON_REPLY: &str = r#"{"overview_summary": "sum", "steps": [{"name": "step1", "explanation": "does it"}], "review_summary": "rev"}"#;

#[test]
fn explain_retry_echoes_assistant_turn_and_strict_roles_accept() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, SIMPLE_WORKFLOW).unwrap();
    let mock = ScriptedMock::spawn(vec![
        Reply::Text("not json at all".into()),
        Reply::Text(EXPLAIN_JSON_REPLY.into()),
    ]);

    let out = run(cli(dir.path(), &mock).args(["ai", "explain", wf.to_str().unwrap(), "--json"]));
    let err = stderr(&out);
    assert!(out.status.success(), "explain must succeed:\n{err}");
    assert!(
        mock.violations().is_empty(),
        "strict Anthropic mock saw role violations: {:?}",
        mock.violations()
    );
    let requests = mock.requests();
    assert_eq!(
        requests.len(),
        2,
        "malformed JSON triggers exactly one retry"
    );
    let retry_body: serde_json::Value =
        serde_json::from_str(&request_body(&requests[1]).unwrap()).unwrap();
    let msgs = retry_body["messages"].as_array().unwrap();
    assert_eq!(
        roles(msgs),
        vec!["user", "assistant", "user"],
        "retry must echo the reply as an assistant turn before the directive"
    );
    assert_eq!(msgs[1]["content"], "not json at all");

    let text = stdout(&out);
    assert!(
        text.starts_with('{'),
        "JSON output has no leading newline: {text:?}"
    );
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["overview_summary"], "sum");
    assert_eq!(doc["steps"][0]["explanation"], "does it");

    // Issue #1736: the archive holds the full exchange, ending with the
    // accepted retry reply as the closing assistant turn.
    let session = only_session(dir.path());
    let archived = session["messages"].as_array().unwrap();
    assert_eq!(
        archived
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["system", "user", "assistant", "user", "assistant"],
        "retry-success transcript must alternate through the accepted reply: {session}"
    );
    assert_eq!(archived[2]["content_preview"], "not json at all");
    assert!(
        archived[4]["content_preview"]
            .as_str()
            .is_some_and(|c| c.contains("overview_summary")),
        "accepted JSON reply must be archived: {}",
        archived[4]
    );
    assert_eq!(session["outcome"], "Success", "{session}");
}

#[test]
fn explain_single_round_archives_assistant_reply() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, SIMPLE_WORKFLOW).unwrap();
    let mock = ScriptedMock::spawn(vec![Reply::Text(EXPLAIN_JSON_REPLY.into())]);

    let out = run(cli(dir.path(), &mock).args(["ai", "explain", wf.to_str().unwrap(), "--json"]));
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(mock.violations().is_empty(), "{:?}", mock.violations());
    let session = only_session(dir.path());
    let archived = session["messages"].as_array().unwrap();
    assert_eq!(
        archived
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["system", "user", "assistant"],
        "{session}"
    );
    assert!(
        archived[2]["content_preview"]
            .as_str()
            .is_some_and(|c| c.contains("overview_summary")),
        "{session}"
    );
}

#[test]
fn explain_provider_failure_archives_failed_session_and_sanitizes_notes() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, SIMPLE_WORKFLOW).unwrap();
    let mock = ScriptedMock::spawn(vec![Reply::Error(
        500,
        "upstream boom at http://secret.example/internal".into(),
    )]);

    let out = run(cli(dir.path(), &mock).args(["ai", "explain", wf.to_str().unwrap(), "--json"]));
    let err = stderr(&out);
    assert!(
        out.status.success(),
        "failure degrades to skeleton, exit 0:\n{err}"
    );
    assert!(
        err.contains("provider error (HTTP 500)"),
        "sanitized reason must be visible: {err}"
    );
    assert!(
        !err.contains("secret.example") && !err.contains("127.0.0.1") && !err.contains("boom"),
        "note must not leak endpoint URL or upstream body: {err}"
    );
    let text = stdout(&out);
    assert!(
        text.starts_with('{'),
        "degraded JSON has no leading newline: {text:?}"
    );
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["workflow_name"], "explain-e2e");
    assert_eq!(doc["overview_summary"], "");

    let session = only_session(dir.path());
    assert_eq!(session["outcome"], "Failed", "{session}");
    assert_eq!(session["error"], "provider error (HTTP 500)", "{session}");
    assert!(
        session["workflow"]
            .as_str()
            .is_some_and(|w| w.ends_with("w.oxoflow")),
        "workflow path must be archived: {session}"
    );
    let messages = session["messages"].as_array().unwrap();
    assert_eq!(
        messages.len(),
        2,
        "system + user transcript archived: {session}"
    );
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["role"], "user");
}

#[test]
fn explain_retry_failure_archives_failed_session_without_leaking() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, SIMPLE_WORKFLOW).unwrap();
    let mock = ScriptedMock::spawn(vec![
        Reply::Text("still not json".into()),
        Reply::Error(500, "retry exploded at http://secret.example/retry".into()),
    ]);

    let out = run(cli(dir.path(), &mock).args(["ai", "explain", wf.to_str().unwrap(), "--json"]));
    let err = stderr(&out);
    assert!(
        out.status.success(),
        "degraded skeleton still exits 0:\n{err}"
    );
    assert!(err.contains("provider error (HTTP 500)"), "{err}");
    assert!(
        !err.contains("secret.example") && !err.contains("127.0.0.1"),
        "retry failure note must be sanitized: {err}"
    );
    assert!(mock.violations().is_empty(), "{:?}", mock.violations());
    let doc: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(doc["overview_summary"], "");

    let session = only_session(dir.path());
    assert_eq!(session["outcome"], "Failed", "{session}");
    let error = session["error"].as_str().unwrap();
    assert!(error.contains("provider error (HTTP 500)"), "{error}");
    assert!(!error.contains("secret.example"), "{error}");
    assert_eq!(session["messages"].as_array().unwrap().len(), 4);
}

const TOML_REPLY: &str = "```toml\n[workflow]\nname = \"t\"\n\n[[rules]]\nname = \"hello\"\noutput = [\"hello.txt\"]\nshell = \"echo hello > hello.txt\"\n```";

#[test]
fn ai_test_passes_only_when_every_check_passes() {
    let dir = tempfile::tempdir().unwrap();
    let mock = ScriptedMock::spawn(vec![
        Reply::Text("OK".into()),
        Reply::Text(TOML_REPLY.into()),
        Reply::Text("PASS".into()),
    ]);
    let out = run(cli(dir.path(), &mock).args(["ai", "test"]));
    let text = stdout(&out);
    assert!(
        out.status.success(),
        "all-PASS run exits 0:\n{text}\n{}",
        stderr(&out)
    );
    assert!(text.contains("All 3 tests passed."), "{text}");
    assert!(!text.contains("All tests completed."), "{text}");
    assert!(mock.violations().is_empty(), "{:?}", mock.violations());
    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    let audit_body = request_body(&requests[2]).unwrap();
    for needle in [
        "[workflow]",
        "[[rules]]",
        "depends_on",
        "[rules.resources]",
        "FAIL: <reason>",
    ] {
        assert!(
            audit_body.contains(needle),
            "Test 3 prompt must carry checklist item {needle:?}: {audit_body}"
        );
    }
}

#[test]
fn ai_test_fails_on_model_fail_reply() {
    let dir = tempfile::tempdir().unwrap();
    let mock = ScriptedMock::spawn(vec![
        Reply::Text("OK".into()),
        Reply::Text(TOML_REPLY.into()),
        Reply::Text("FAIL: missing depends_on".into()),
    ]);
    let out = run(cli(dir.path(), &mock).args(["ai", "test"]));
    let text = stdout(&out);
    assert!(
        !out.status.success(),
        "model FAIL reply must exit non-zero:\n{text}"
    );
    assert!(text.contains("FAIL (FAIL: missing depends_on)"), "{text}");
    assert!(!text.contains("All tests completed."), "{text}");
    assert!(
        text.contains("Self-test failed: 2/3 passed, 1 failed"),
        "{text}"
    );
}

/// Issue #1733: `FAILED:` / `Failure:` replies are FAIL verdicts (not WARN),
/// while a PASS reply naming a `fail_safe` identifier or negating FAIL stays
/// PASS.
#[test]
fn ai_test_classifies_fail_family_and_ignores_fail_safe_identifiers() {
    for third in [
        "FAILED: missing [workflow] table",
        "Failure: checklist item 2 violated",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mock = ScriptedMock::spawn(vec![
            Reply::Text("OK".into()),
            Reply::Text(TOML_REPLY.into()),
            Reply::Text(third.into()),
        ]);
        let out = run(cli(dir.path(), &mock).args(["ai", "test"]));
        let text = stdout(&out);
        assert!(
            !out.status.success(),
            "{third:?} must exit non-zero:\n{text}"
        );
        assert!(
            text.contains(&format!("FAIL ({third})")),
            "{third:?} must be reported as FAIL, not WARN:\n{text}"
        );
        assert!(
            text.contains("Self-test failed: 2/3 passed, 1 failed, 0 warning(s)"),
            "{text}"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let mock = ScriptedMock::spawn(vec![
        Reply::Text("OK".into()),
        Reply::Text(TOML_REPLY.into()),
        Reply::Text("PASS — fail_safe mode not used; no FAIL found.".into()),
    ]);
    let out = run(cli(dir.path(), &mock).args(["ai", "test"]));
    let text = stdout(&out);
    assert!(
        out.status.success(),
        "PASS reply with fail_safe/no FAIL wording must pass:\n{text}\n{}",
        stderr(&out)
    );
    assert!(text.contains("All 3 tests passed."), "{text}");
}

#[test]
fn ai_test_treats_embedded_pass_and_negated_pass_as_not_pass() {
    let dir = tempfile::tempdir().unwrap();
    let mock = ScriptedMock::spawn(vec![
        Reply::Text("OK".into()),
        Reply::Text(TOML_REPLY.into()),
        Reply::Text("This run did NOT PASS: cannot PASS the check".into()),
    ]);
    let out = run(cli(dir.path(), &mock).args(["ai", "test"]));
    let text = stdout(&out);
    assert!(!out.status.success(), "negated PASS must not pass:\n{text}");
    assert!(
        text.contains("WARN (This run did NOT PASS"),
        "a negated PASS is a WARN, not a pass: {text}"
    );
    assert!(!text.contains("All tests passed."), "{text}");
    assert!(text.contains("warning(s)"), "{text}");
}

#[test]
fn ai_test_warns_fail_the_exit_code_for_unexpected_replies() {
    for (first, second, third) in [
        ("hello", TOML_REPLY, "PASS"),
        ("OK", "no toml here", "PASS"),
        ("OK", TOML_REPLY, "PASSED"),
        ("OK", TOML_REPLY, "cannot audit — no schema"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mock = ScriptedMock::spawn(vec![
            Reply::Text(first.into()),
            Reply::Text(second.into()),
            Reply::Text(third.into()),
        ]);
        let out = run(cli(dir.path(), &mock).args(["ai", "test"]));
        let text = stdout(&out);
        assert!(
            !out.status.success(),
            "WARN must exit non-zero ({first:?}, {second:?}, {third:?}):\n{text}"
        );
        assert!(text.contains("WARN"), "expected a WARN verdict:\n{text}");
        assert!(
            text.contains("warning(s)"),
            "summary must count warnings:\n{text}"
        );
        assert!(!text.contains("All tests passed."), "{text}");
    }
}

#[test]
fn ai_test_provider_error_is_sanitized_and_nonzero() {
    let dir = tempfile::tempdir().unwrap();
    let mock = ScriptedMock::spawn(vec![Reply::Error(
        500,
        "upstream boom at http://secret.example/internal".into(),
    )]);
    let out = run(cli(dir.path(), &mock).args(["ai", "test"]));
    let combined = format!("{}{}", stdout(&out), stderr(&out));
    assert!(!out.status.success(), "{combined}");
    assert!(
        combined.contains("provider error (HTTP 500)"),
        "sanitized reason expected: {combined}"
    );
    assert!(
        !combined.contains("secret.example") && !combined.contains("127.0.0.1"),
        "provider error output must not leak URL/body: {combined}"
    );
}

/// Issue #1696: the `ai recover` corrective fence round used to push a bare
/// user directive after the model reply (consecutive user turns). The
/// strict-role mock rejects that shape with 400; this test proves the real
/// recovery path echoes the reply as an assistant turn and succeeds.
const RECOVER_WORKFLOW: &str = r#"[workflow]
name = "recover-e2e"
version = "1.0.0"

[ai]
enabled = true
auto_fix = "never"

[[rules]]
name = "boom"
output = ["out.txt"]
shell = "exit 1"
"#;

#[test]
fn ai_recover_corrective_round_keeps_alternating_roles() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, RECOVER_WORKFLOW).unwrap();
    let mock = ScriptedMock::spawn(vec![
        Reply::Text(
            "Root Cause: boom fails.\nFix: change the shell.\nSafe to auto-apply: yes".into(),
        ),
        Reply::Text(
            "Root Cause: boom fails.\nFix: change the shell.\nSafe to auto-apply: yes\n\n```toml\n[workflow]\nname = \"recover-e2e\"\nversion = \"1.0.0\"\n\n[ai]\nenabled = true\nauto_fix = \"never\"\n\n[[rules]]\nname = \"boom\"\noutput = [\"out.txt\"]\nshell = \"echo ok > out.txt\"\n```"
                .into(),
        ),
    ]);

    let out = run(cli(dir.path(), &mock).args(["run", wf.to_str().unwrap(), "--ai-recover"]));
    let err = stderr(&out);
    assert!(
        mock.violations().is_empty(),
        "recover corrective round violated strict roles: {:?}\n{err}",
        mock.violations()
    );
    let requests = mock.requests();
    assert_eq!(
        requests.len(),
        2,
        "corrective fence round must send a second request:\n{err}"
    );
    let second: serde_json::Value =
        serde_json::from_str(&request_body(&requests[1]).unwrap()).unwrap();
    let msgs = second["messages"].as_array().unwrap();
    assert_eq!(
        roles(msgs),
        vec!["user", "assistant", "user"],
        "corrective round must echo the diagnosis as an assistant turn"
    );
    assert!(
        msgs[1]["content"]
            .as_str()
            .is_some_and(|c| c.contains("Safe to auto-apply: yes")),
        "{msgs:?}"
    );

    // Issue #1736: both assistant turns are archived, in order.
    let session = only_session(dir.path());
    let archived = session["messages"].as_array().unwrap();
    assert_eq!(
        archived
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["system", "user", "assistant", "user", "assistant"],
        "corrective recovery must archive both assistant turns: {session}"
    );
    assert!(
        archived[2]["content_preview"]
            .as_str()
            .is_some_and(|c| c.contains("Safe to auto-apply: yes")),
        "{session}"
    );
    assert!(
        archived[4]["content_preview"]
            .as_str()
            .is_some_and(|c| c.contains("```toml")),
        "retry reply with the fenced workflow must be archived: {session}"
    );
}

const RECOVER_NORMAL_REPLY: &str = "Root Cause: boom fails.\nFix: change the shell.\nSafe to auto-apply: yes\n\n```toml\n[workflow]\nname = \"recover-e2e\"\nversion = \"1.0.0\"\n\n[ai]\nenabled = true\nauto_fix = \"never\"\n\n[[rules]]\nname = \"boom\"\noutput = [\"out.txt\"]\nshell = \"echo ok > out.txt\"\n```";

#[test]
fn ai_recover_normal_diagnosis_archives_assistant_reply() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, RECOVER_WORKFLOW).unwrap();
    let mock = ScriptedMock::spawn(vec![Reply::Text(RECOVER_NORMAL_REPLY.into())]);

    let out = run(cli(dir.path(), &mock).args(["run", wf.to_str().unwrap(), "--ai-recover"]));
    let err = stderr(&out);
    assert!(
        mock.violations().is_empty(),
        "strict roles violated: {:?}\n{err}",
        mock.violations()
    );
    assert_eq!(
        mock.requests().len(),
        1,
        "a fenced/unsafe diagnosis needs no corrective round:\n{err}"
    );
    let session = only_session(dir.path());
    let archived = session["messages"].as_array().unwrap();
    assert_eq!(
        archived
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["system", "user", "assistant"],
        "normal recovery must archive the diagnosis reply: {session}"
    );
    assert!(
        archived[2]["content_preview"]
            .as_str()
            .is_some_and(|c| c.contains("Root Cause: boom fails.")),
        "{session}"
    );
}

/// Issue #1736: `validate --ai`, `lint --ai`, `dry-run --ai`, and
/// `debug --ai` archive the assistant answer, not just the prompt.
const CHECK_REPLY: &str = "[INFO] global: Looks fine -> No change needed";

#[test]
fn ai_check_and_debug_archive_assistant_reply() {
    let cases: &[(&[&str], &str)] = &[
        (&["validate", "w.oxoflow", "--ai"], "validate"),
        (&["lint", "w.oxoflow", "--ai"], "lint"),
        (&["dry-run", "w.oxoflow", "--ai"], "dry-run"),
        (&["debug", "w.oxoflow", "--ai"], "debug"),
    ];
    for (args, name) in cases {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("w.oxoflow");
        std::fs::write(
            &wf,
            "[workflow]\nname = \"check-e2e\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"step1\"\noutput = [\"out.txt\"]\nshell = \"echo hi > out.txt\"\n",
        )
        .unwrap();
        let mock = ScriptedMock::spawn(vec![Reply::Text(CHECK_REPLY.into())]);
        let mut cmd = cli(dir.path(), &mock);
        cmd.env("OXO_FLOW_AI_CONFIG", dir.path().join("no-saved-ai.json"));
        let out = run(cmd.args(*args));
        let combined = format!("{}{}", stdout(&out), stderr(&out));
        assert!(
            mock.violations().is_empty(),
            "{name}: strict roles violated: {:?}\n{combined}",
            mock.violations()
        );
        assert_eq!(
            mock.requests().len(),
            1,
            "{name}: expected one provider call:\n{combined}"
        );
        let session = only_session(dir.path());
        assert_eq!(session["command"], *name, "{session}");
        let archived = session["messages"].as_array().unwrap();
        assert_eq!(
            archived
                .iter()
                .map(|m| m["role"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["system", "user", "assistant"],
            "{name}: transcript must archive the assistant reply: {session}"
        );
        assert!(
            archived[2]["content_preview"]
                .as_str()
                .is_some_and(|c| c.contains("Looks fine")),
            "{name}: archived assistant reply missing: {session}"
        );
    }
}
