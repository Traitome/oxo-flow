//! Benchmark: Real 31-pattern diagnostics engine over realistic failure tails.
//!
//! Drives the production `DiagnosticsEngine` (all 31 patterns, including the
//! exit-code/signal-injected OOM and timeout classifications) through
//! `analyze`, the API the web monitor calls. The corpus is the committed
//! realistic multi-line failure-tail fixture also used by
//! `tests/diagnostic_corpus.rs` — not a reimplemented matcher. Setup asserts
//! the fixture covers every registered pattern and that the mention-only and
//! clean corpora do not fire a content pattern, so a drifted fixture fails
//! loudly instead of silently measuring the wrong thing.
//!
//! Measured sizes: the 31-block positive corpus, the mention-only negative
//! corpus, and a 1 000-line clean log built from the benign fixture. Criterion
//! reports a bootstrap mean/median with confidence intervals and a throughput
//! distribution; it does NOT report p50/p99 percentiles, and the retired
//! "<100 ms for 1 000 logs" goal is not an enforced claim. See
//! `crates/oxo-flow-core/benches/BENCHMARKS.md`.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use oxo_flow_core::diagnostics::DiagnosticsEngine;
use std::collections::BTreeSet;
use std::hint::black_box;

const POSITIVE_LOG: &str = include_str!("../tests/fixtures/diag_corpus/positive.log");
const MENTION_ONLY_LOG: &str = include_str!("../tests/fixtures/diag_corpus/mention_only.log");
const BENIGN_LOG: &str = include_str!("../tests/fixtures/diag_corpus/benign.log");

const CLEAN_LOG_LINES: usize = 1000;

struct FailureTail {
    pattern: String,
    exit: Option<i32>,
    body: String,
}

/// Parse the positive corpus: blank-line separated blocks, each opened by a
/// `# intended=<pattern_id> exit=<code>` header; body lines follow verbatim.
fn parse_positive(source: &str) -> Vec<FailureTail> {
    let mut tails = Vec::new();
    let mut current: Option<FailureTail> = None;
    for raw in source.lines() {
        let line = raw.trim_end();
        if let Some(header) = line.strip_prefix("# intended=") {
            if let Some(tail) = current.take() {
                tails.push(tail);
            }
            let mut parts = header.split_whitespace();
            let pattern = parts.next().expect("intended=<pattern_id>").to_string();
            let exit = parts
                .next()
                .and_then(|kv| kv.strip_prefix("exit="))
                .and_then(|value| value.parse::<i32>().ok());
            current = Some(FailureTail {
                pattern,
                exit,
                body: String::new(),
            });
        } else if line.starts_with('#') {
            // Preamble / non-header comment.
        } else if line.is_empty() {
            if let Some(tail) = current.take() {
                tails.push(tail);
            }
        } else if let Some(tail) = current.as_mut() {
            if !tail.body.is_empty() {
                tail.body.push('\n');
            }
            tail.body.push_str(line);
        }
    }
    if let Some(tail) = current.take() {
        tails.push(tail);
    }
    tails
}

/// Parse a blank-line separated corpus with `#` comment lines ignored.
fn parse_blocks(source: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    for raw in source.lines() {
        let line = raw.trim_end();
        if line.starts_with('#') {
            continue;
        }
        if line.is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

/// The fixture must cover exactly the engine's registered pattern ids, and
/// every block must still fire its intended pattern through the REAL engine.
fn validated_failure_tails(engine: &DiagnosticsEngine) -> Vec<FailureTail> {
    let tails = parse_positive(POSITIVE_LOG);
    let expected: BTreeSet<&str> = engine.pattern_ids().into_iter().collect();
    let covered: BTreeSet<&str> = tails.iter().map(|tail| tail.pattern.as_str()).collect();
    assert_eq!(
        tails.len(),
        expected.len(),
        "failure-tail fixture must contain exactly one block per pattern"
    );
    assert_eq!(
        covered, expected,
        "failure-tail fixture drifted from the engine's pattern table"
    );
    for tail in &tails {
        let fired = engine
            .analyze(&tail.pattern, &tail.body, tail.exit)
            .into_iter()
            .filter_map(|result| result.error_pattern)
            .any(|id| id == tail.pattern);
        assert!(
            fired,
            "fixture block for '{}' no longer fires the production engine",
            tail.pattern
        );
    }
    tails
}

/// Build an exactly `target_lines`-line clean log by cycling the benign
/// fixture's blocks (truncating the final block when needed). The blocks are
/// vetted by `tests/diagnostic_corpus.rs` to stay silent at non-zero exits;
/// setup re-asserts silence on the combined log.
fn clean_log(target_lines: usize) -> String {
    let blocks = parse_blocks(BENIGN_LOG);
    assert!(!blocks.is_empty(), "benign fixture must contain blocks");
    let mut log = String::new();
    let mut lines = 0;
    for block in blocks.iter().cycle() {
        for line in block.lines() {
            if lines == target_lines {
                break;
            }
            if !log.is_empty() {
                log.push('\n');
            }
            log.push_str(line);
            lines += 1;
        }
        if lines == target_lines {
            break;
        }
    }
    assert_eq!(
        lines, target_lines,
        "benign fixture must be long enough to fill the clean log"
    );
    assert_eq!(
        log.lines().count(),
        target_lines,
        "clean log must contain exactly the requested line count"
    );
    log
}

/// Pattern hits excluding the generic `unknown_error` fallback.
fn content_hits(engine: &DiagnosticsEngine, body: &str, exit: Option<i32>) -> Vec<String> {
    engine
        .analyze("bench_rule", body, exit)
        .into_iter()
        .filter_map(|result| result.error_pattern)
        .filter(|id| id != "unknown_error")
        .collect()
}

fn bench_diagnostics(c: &mut Criterion) {
    let engine = DiagnosticsEngine::global();
    let tails = validated_failure_tails(engine);
    let mention_blocks = parse_blocks(MENTION_ONLY_LOG);
    let clean = clean_log(CLEAN_LOG_LINES);

    let mention_hits: usize = mention_blocks
        .iter()
        .map(|block| content_hits(engine, block, Some(1)).len())
        .sum();
    assert_eq!(
        mention_hits, 0,
        "mention-only corpus must not fire a content pattern"
    );
    assert!(
        content_hits(engine, &clean, Some(1)).is_empty(),
        "clean 1000-line corpus must not fire a content pattern"
    );

    let positive_bytes: usize = tails.iter().map(|tail| tail.body.len()).sum();
    let mention_bytes: usize = mention_blocks.iter().map(String::len).sum();
    eprintln!(
        "diagnostics corpus: positive={} blocks/{positive_bytes} bytes, \
         mention_only={} blocks/{mention_bytes} bytes, clean={CLEAN_LOG_LINES} lines/{} bytes",
        tails.len(),
        mention_blocks.len(),
        clean.len()
    );

    let mut group = c.benchmark_group("diagnostics");

    group.throughput(Throughput::Bytes(positive_bytes as u64));
    group.bench_function("analyze/positive_corpus", |b| {
        b.iter(|| {
            let results: Vec<_> = tails
                .iter()
                .flat_map(|tail| engine.analyze(&tail.pattern, &tail.body, tail.exit))
                .collect();
            black_box(results)
        });
    });

    group.throughput(Throughput::Bytes(mention_bytes as u64));
    group.bench_function("analyze/mention_only_corpus", |b| {
        b.iter(|| {
            let results: Vec<_> = mention_blocks
                .iter()
                .flat_map(|block| engine.analyze("bench_rule", block, Some(1)))
                .collect();
            black_box(results)
        });
    });

    group.throughput(Throughput::Bytes(clean.len() as u64));
    group.bench_function("analyze/clean_1000_lines", |b| {
        b.iter(|| black_box(engine.analyze("bench_rule", black_box(clean.as_str()), Some(1))));
    });

    group.finish();
}

criterion_group!(benches, bench_diagnostics);
criterion_main!(benches);
