use super::*;
use crate::executor::process::JobRecord;

fn noisy_record(rule: &str, stdout: Option<String>, stderr: Option<String>) -> JobRecord {
    JobRecord {
        selected_backend: None,
        resources: None,
        signal: None,
        rule: rule.to_string(),
        status: crate::executor::JobStatus::Success,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(0),
        stdout,
        stderr,
        command: None,
        retries: 0,
        skip_reason: None,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: None,
    }
}

// ---------------------------------------------------------------------------
// Excerpt arithmetic
// ---------------------------------------------------------------------------

#[test]
fn excerpt_keeps_first_and_last_half_within_the_byte_budget() {
    // 64 chars: an 8-byte excerpt cap keeps the first 4 and the last 4.
    let stream = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefgh".to_string();
    let excerpt = excerpt_tail(Some(&stream), 8).unwrap();
    assert!(excerpt.starts_with("0123"), "head half: {excerpt}");
    assert!(excerpt.ends_with("efgh"), "tail half: {excerpt}");
    assert!(excerpt.contains('\u{2026}'), "marker present: {excerpt}");
    // The content halves never exceed the budget; the "…\n" marker is the
    // 4-byte additive metadata the tail contract documents.
    assert!(
        excerpt.len() <= 8 + 4,
        "excerpt must stay bounded: {}",
        excerpt.len()
    );
}

#[test]
fn excerpt_of_a_fitting_stream_is_kept_whole() {
    let stream = "small\n".to_string();
    assert_eq!(
        excerpt_tail(Some(&stream), 2048).as_deref(),
        Some("small\n")
    );
}

#[test]
fn excerpt_zero_bytes_records_nothing() {
    let stream = "sidecar-only\n".to_string();
    assert_eq!(excerpt_tail(Some(&stream), 0), None);
}

#[test]
fn excerpt_of_no_stream_is_no_excerpt() {
    assert_eq!(excerpt_tail(None, 2048), None);
}

#[test]
fn excerpt_cut_never_splits_a_multi_byte_character() {
    // 3-byte chars; 12 raw bytes = 4 whole characters.
    let stream = "变".repeat(200);
    let excerpt = excerpt_tail(Some(&stream), 12).unwrap();
    assert!(
        excerpt.len() <= 12 + 4,
        "byte budget must hold: {}",
        excerpt.len()
    );
    // The head half is the largest whole-character prefix within 6 bytes
    // (two chars), the tail half likewise — no panic, valid UTF-8.
    let head = excerpt.split_once('\u{2026}').unwrap().0;
    assert!(head.chars().all(|c| c == '变'));
    let tail = excerpt
        .rsplit_once('\u{2026}')
        .unwrap()
        .1
        .trim_start_matches('\n');
    assert!(tail.chars().all(|c| c == '变'));
}

// ---------------------------------------------------------------------------
// Instance-name encoding
// ---------------------------------------------------------------------------

#[test]
fn encoded_instance_names_round_trip() {
    for name in [
        "trim_reads",
        "trim:fastq",
        "align_S1",
        "call:sample:chr1",
        "rule-with-dashes.and.dots",
        "变:valid", // multi-byte bytes are percent-encoded per byte
    ] {
        assert_eq!(
            decode_instance_name(&encode_instance_name(name)).as_deref(),
            Some(name)
        );
    }
}

#[test]
fn colon_encoding_is_injective_where_the_lossy_sanitizer_was_not() {
    // `trim:fastq` and `trim_fastq` are both valid, distinct rules; the
    // wildcard sanitizer maps both onto `trim_fastq` (lossy), the filename
    // encoding must not.
    let a = encode_instance_name("trim:fastq");
    let b = encode_instance_name("trim_fastq");
    assert_ne!(a, b, "distinct rules must not share a sidecar file");
    assert_eq!(a, "trim%3Afastq");
    assert_eq!(b, "trim_fastq");
}

#[test]
fn encoded_names_are_windows_filename_safe() {
    // No `:`, no `/`, no control bytes survive the encoding.
    for name in ["a:b", "a/b:c", "a\tb"] {
        let encoded = encode_instance_name(name);
        assert!(!encoded.contains(':'));
        assert!(!encoded.contains('/'));
        assert!(encoded.chars().all(|c| c.is_ascii_alphanumeric()
            || c == '_'
            || c == '.'
            || c == '-'
            || c == '%'));
    }
}

#[test]
fn sidecar_rel_path_places_the_stream_under_the_rule_logs_dir() {
    assert_eq!(
        sidecar_rel_path("trim:fastq", SidecarStream::Stderr),
        ".oxo-flow/rule-logs/trim%3Afastq.stderr.tail"
    );
    assert_eq!(
        sidecar_rel_path("trim", SidecarStream::Stdout),
        ".oxo-flow/rule-logs/trim.stdout.tail"
    );
}

// ---------------------------------------------------------------------------
// Sidecar write + gated read
// ---------------------------------------------------------------------------

#[test]
fn sidecar_round_trip_reads_back_the_full_capped_tail() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("head-{}\n", "x".repeat(4096)) + &"tail line\n".repeat(10);
    let policy = TailCapture {
        excerpt_bytes: 64,
        full_bytes: 1024,
        workdir: Some(dir.path().to_path_buf()),
    };
    let texts = capture_tails(&noisy_record("noisy", None, Some(long.clone())), &policy);
    let rel = texts.stderr_sidecar.as_deref().unwrap();
    assert!(rel.starts_with(".oxo-flow/rule-logs/"));
    assert_eq!(
        texts.stderr_sidecar_bytes,
        Some(rel_content_len(dir.path(), rel))
    );

    let read = read_sidecar(dir.path(), rel, texts.stderr_sidecar_bytes, 1024 + 4);
    assert_eq!(read.as_tail(), Some(full_tail_of(&long, 1024).as_str()));
    // The excerpt is bounded while the sidecar carries more.
    assert!(texts.stderr_excerpt.unwrap().len() <= 64 + 4);
    assert!(texts.stderr_sidecar_bytes.unwrap() > 64 + 4);
}

#[test]
fn quiet_stream_writes_no_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let policy = TailCapture {
        excerpt_bytes: 64,
        full_bytes: 1024,
        workdir: Some(dir.path().to_path_buf()),
    };
    let texts = capture_tails(&noisy_record("quiet", Some("tiny\n".into()), None), &policy);
    assert_eq!(texts.stdout_sidecar, None);
    assert_eq!(texts.stdout_sidecar_bytes, None);
    assert_eq!(texts.stdout_excerpt.as_deref(), Some("tiny\n"));
    assert_eq!(texts.stderr_sidecar, None);
    assert!(
        !rule_logs_dir(dir.path()).exists(),
        "no sidecar directory for quiet rules"
    );
}

#[test]
fn no_workdir_disables_sidecars_but_keeps_excerpts() {
    let policy = TailCapture {
        excerpt_bytes: 64,
        full_bytes: 1024,
        workdir: None,
    };
    let texts = capture_tails(
        &noisy_record("inline", Some("y".repeat(4096)), None),
        &policy,
    );
    assert!(texts.stdout_sidecar.is_none());
    assert!(texts.stdout_excerpt.unwrap().len() <= 64 + 4);
}

#[test]
fn full_cap_at_or_below_excerpt_cap_disables_sidecars() {
    let dir = tempfile::tempdir().unwrap();
    let policy = TailCapture {
        excerpt_bytes: 2048,
        full_bytes: 1024,
        workdir: Some(dir.path().to_path_buf()),
    };
    let texts = capture_tails(
        &noisy_record("capped", None, Some("z".repeat(4096))),
        &policy,
    );
    // The full capped tail (1 KiB) adds nothing the excerpt (2 KiB, first
    // + last) doesn't already show.
    assert!(texts.stderr_sidecar.is_none());
}

#[test]
fn sidecar_write_failure_degrades_to_the_excerpt() {
    // The sidecar directory cannot be created because a FILE occupies its
    // path: the write must fail without failing the capture.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".oxo-flow")).unwrap();
    std::fs::write(dir.path().join(".oxo-flow").join("rule-logs"), b"not a dir").unwrap();
    let policy = TailCapture {
        excerpt_bytes: 64,
        full_bytes: 1024,
        workdir: Some(dir.path().to_path_buf()),
    };
    let texts = capture_tails(
        &noisy_record("blocked", None, Some("w".repeat(4096))),
        &policy,
    );
    assert!(
        texts.stderr_sidecar.is_none(),
        "a failed sidecar write records no reference"
    );
    assert!(texts.stderr_sidecar_bytes.is_none());
    assert!(
        texts.stderr_excerpt.unwrap().len() <= 64 + 4,
        "the inline excerpt survives"
    );
}

fn rel_content_len(workdir: &Path, rel: &str) -> u64 {
    std::fs::metadata(workdir.join(rel)).unwrap().len()
}

fn full_tail_of(stream: &str, bytes: usize) -> String {
    crate::executor::checkpoint::stream_tail(Some(stream), bytes).unwrap()
}

#[cfg(unix)]
#[test]
fn missing_sidecar_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        read_sidecar(
            dir.path(),
            ".oxo-flow/rule-logs/absent.stderr.tail",
            None,
            4096
        ),
        TailRead::Unknown
    );
}

#[cfg(unix)]
#[test]
fn non_regular_sidecar_is_unknown() {
    // A rule-planted FIFO at the sidecar path must be refused without
    // opening it — `File::open` on a writer-less FIFO blocks forever
    // (#695/#706/#713/#714/#735 family). Same mkfifo-binary pattern as the
    // existing FIFO-guard tests (storage/mod.rs, scientific_data_checks.rs).
    let dir = tempfile::tempdir().unwrap();
    let fifo_dir = dir.path().join(".oxo-flow").join("rule-logs");
    std::fs::create_dir_all(&fifo_dir).unwrap();
    let path = fifo_dir.join("fifoplut.stderr.tail");
    let status = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .expect("mkfifo available on unix");
    assert!(status.success(), "mkfifo failed");
    assert_eq!(
        read_sidecar(
            dir.path(),
            ".oxo-flow/rule-logs/fifoplut.stderr.tail",
            None,
            4096
        ),
        TailRead::Unknown
    );
    // And a directory at the same name is equally refused.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert_eq!(
        read_sidecar(
            dir.path(),
            ".oxo-flow/rule-logs/fifoplut.stderr.tail",
            None,
            4096
        ),
        TailRead::Unknown
    );
}

#[test]
fn truncated_sidecar_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let policy = TailCapture {
        excerpt_bytes: 64,
        full_bytes: 1024,
        workdir: Some(dir.path().to_path_buf()),
    };
    let texts = capture_tails(&noisy_record("cut", None, Some("c".repeat(4096))), &policy);
    let rel = texts.stderr_sidecar.as_deref().unwrap();
    let expected = texts.stderr_sidecar_bytes.unwrap();
    // Chop the file the way a torn (non-staged) write would.
    let path = dir.path().join(rel);
    let content = std::fs::read(&path).unwrap();
    std::fs::write(&path, &content[..content.len() / 2]).unwrap();
    assert_eq!(
        read_sidecar(dir.path(), rel, Some(expected), 1024 + 4),
        TailRead::Unknown,
        "a truncated sidecar is unknown, never an empty success"
    );
}

#[test]
fn oversized_sidecar_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let policy = TailCapture {
        excerpt_bytes: 64,
        full_bytes: 1024,
        workdir: Some(dir.path().to_path_buf()),
    };
    let texts = capture_tails(&noisy_record("big", None, Some("b".repeat(4096))), &policy);
    let rel = texts.stderr_sidecar.as_deref().unwrap();
    let path = dir.path().join(rel);
    std::fs::write(&path, "x".repeat(8192)).unwrap();
    // With the recorded expected length: size mismatch → unknown.
    assert_eq!(
        read_sidecar(dir.path(), rel, texts.stderr_sidecar_bytes, 1024 + 4),
        TailRead::Unknown
    );
    // Without an expected length, the cap alone rejects it.
    assert_eq!(read_sidecar(dir.path(), rel, None, 4096), TailRead::Unknown);
    // A sidecar within the cap without an expected length reads fine.
    std::fs::write(&path, "within cap\n").unwrap();
    assert_eq!(
        read_sidecar(dir.path(), rel, None, 4096).as_tail(),
        Some("within cap\n")
    );
}

#[test]
fn untrusted_sidecar_refs_are_unknown() {
    let dir = tempfile::tempdir().unwrap();
    for hostile in [
        "checkpoint.json",
        "../checkpoint.json",
        "/etc/passwd",
        ".oxo-flow/checkpoint.json",
        ".oxo-flow/rule-logs/../../../etc/passwd",
        ".oxo-flow/rule-logs//",
        ".oxo-flow/rule-logs",
        "",
    ] {
        assert!(
            !is_valid_sidecar_ref(hostile),
            "ref {hostile:?} must not be trusted"
        );
        assert_eq!(
            read_sidecar(dir.path(), hostile, None, 4096),
            TailRead::Unknown,
            "an untrusted reference is unknown without touching the path"
        );
    }
    assert!(is_valid_sidecar_ref(
        ".oxo-flow/rule-logs/trim%3Afastq.stderr.tail"
    ));
    assert!(is_valid_sidecar_ref(".oxo-flow/rule-logs/trim.stdout.tail"));
}

#[test]
fn excerpt_env_parse_fallback_matrix() {
    // issue #1520 OPT-02 review NIT: unset -> default; `0` is a VALID
    // setting (sidecar-only records), unlike the checkpoint-cap parser;
    // unparsable -> default with a warning the test cannot observe;
    // whitespace-trimmed values are honored.
    assert_eq!(parse_tail_excerpt_bytes(None), DEFAULT_TAIL_EXCERPT_BYTES);
    assert_eq!(parse_tail_excerpt_bytes(Some("0")), 0);
    assert_eq!(
        parse_tail_excerpt_bytes(Some("not-a-number")),
        DEFAULT_TAIL_EXCERPT_BYTES
    );
    assert_eq!(parse_tail_excerpt_bytes(Some("4096")), 4096);
    assert_eq!(parse_tail_excerpt_bytes(Some("  8192  ")), 8192);
}

#[test]
fn excerpt_degenerate_byte_caps_stay_valid() {
    // bytes in {1, 2, 3} leave `half` at 0 or 1: the excerpt degenerates to
    // the marker alone (bytes=1) or a 1-char head/tail pair, but must never
    // panic, split a char, or exceed the cap + marker budget.
    for bytes in [1usize, 2, 3] {
        for content in ["0123456789", "abcde\u{4e2d}\u{6587}x"] {
            let excerpt = excerpt_tail(Some(content), bytes)
                .expect("an over-cap stream always yields an excerpt");
            // The marker is the only additive metadata; the content halves
            // are each at most bytes/2, so the total is at most bytes + 4.
            assert!(
                excerpt.len() <= bytes + 4,
                "excerpt for bytes={bytes} exceeds the cap+marker budget: {excerpt:?}"
            );
            assert!(excerpt.contains('\u{2026}'), "truncation marker missing");
        }
        // A fitting stream is kept whole regardless of the degenerate cap
        // only when it fits — bytes=1 with a 1-byte stream stays whole.
        assert_eq!(excerpt_tail(Some("x"), bytes), Some("x".to_string()));
    }
    // bytes=1 over an over-cap stream: content-free marker excerpt.
    assert_eq!(
        excerpt_tail(Some("0123456789"), 1),
        Some("\u{2026}\n".to_string())
    );
}

#[test]
fn byteless_sidecar_ref_is_capped_by_the_tail_cap() {
    // A record that references a sidecar WITHOUT a recorded byte length
    // (foreign/hand-edited writer) must not be read unbounded: the file is
    // capped by the configured full-tail cap, and anything larger is
    // unknown — never a whole-file slurp.
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join(".oxo-flow").join("rule-logs");
    std::fs::create_dir_all(&logs).unwrap();

    let big = logs.join("big.stderr.tail");
    std::fs::write(&big, "x".repeat(65_537)).unwrap();
    assert!(
        resolve_full_tail(
            dir.path(),
            None,
            Some(".oxo-flow/rule-logs/big.stderr.tail"),
            None,
        )
        .is_unknown(),
        "a byte-less ref over the full-tail cap must be unknown"
    );

    let small = logs.join("small.stderr.tail");
    std::fs::write(&small, "within cap\n").unwrap();
    match resolve_full_tail(
        dir.path(),
        None,
        Some(".oxo-flow/rule-logs/small.stderr.tail"),
        None,
    ) {
        FullTail::Sidecar(text) => assert_eq!(text, "within cap\n"),
        other => panic!("a byte-less ref within the cap must resolve: {other:?}"),
    }
}
