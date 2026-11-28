//! Benchmark: Wildcard expansion at scale.
//!
//! Measured sizes: 10, 200, and 10,000 emitted combinations. The 10,000-case
//! is the scale stated in the benchmark's original goal (<500 ms); that goal
//! is a hypothesis, not an assertion. The enforceable bound is the relative
//! regression threshold in `scripts/bench-noise-policy.json` (see
//! `BENCHMARKS.md`); this bench records the measured mean.

use std::collections::HashMap;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use oxo_flow_core::wildcard;
use std::hint::black_box;

fn bench_wildcard_large(c: &mut Criterion) {
    let mut group = c.benchmark_group("wildcard_large");

    // Small: 10 samples
    let mut vars_small: HashMap<String, Vec<String>> = HashMap::new();
    vars_small.insert(
        "sample".into(),
        (1..=10).map(|i| format!("sample{i:02}")).collect(),
    );

    group.bench_function(BenchmarkId::new("expand", "10_combos"), |b| {
        b.iter(|| {
            let result = wildcard::cartesian_expand("{sample}", &vars_small).unwrap();
            black_box(result)
        })
    });

    // Large: 100 × 2 = 200 expansions
    let mut vars_large: HashMap<String, Vec<String>> = HashMap::new();
    vars_large.insert(
        "sample".into(),
        (1..=100).map(|i| format!("sample{i:03}")).collect(),
    );
    vars_large.insert("lane".into(), vec!["L001".into(), "L002".into()]);

    group.bench_function(BenchmarkId::new("expand", "200_combos"), |b| {
        b.iter(|| {
            let result = wildcard::cartesian_expand("{sample}_{lane}", &vars_large).unwrap();
            black_box(result)
        })
    });

    // Stated scale: 100 × 100 = 10,000 expansions
    let mut vars_huge: HashMap<String, Vec<String>> = HashMap::new();
    vars_huge.insert(
        "sample".into(),
        (1..=100).map(|i| format!("sample{i:03}")).collect(),
    );
    vars_huge.insert(
        "lane".into(),
        (1..=100).map(|i| format!("L{i:03}")).collect(),
    );

    group.bench_function(BenchmarkId::new("expand", "10000_combos"), |b| {
        b.iter(|| {
            let result = wildcard::cartesian_expand("{sample}_{lane}", &vars_huge).unwrap();
            black_box(result)
        })
    });

    group.finish();
}

criterion_group!(benches, bench_wildcard_large);
criterion_main!(benches);
