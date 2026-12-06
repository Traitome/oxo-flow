//! Rule lookup (`WorkflowConfig::get_rule`) benchmarks (issue #1520 OPT-09).
//!
//! Two measurements, both descriptive (the enforced gate is the relative
//! regression policy in `BENCHMARKS.md`):
//!
//! - `lookup/100k`: 100 000 `get_rule` calls over configs of 10 / 1 000 /
//!   10 000 rules, a deterministic mix of hits and misses. This is the
//!   per-call scan cost every caller pays (run scheduler loop, preflight,
//!   dry-run listing, diagnostics captions).
//! - `skip_plan/instances`: ONE planning pass over every expanded instance
//!   name — `order.iter().filter_map(|name| config.get_rule(name))`, the
//!   exact shape of the dry-run/execute listing pass and the
//!   manifest-verification seeding in the run preflight — over
//!   `[[values]]`-fan-out instance sets of 800 / 1 000 / 10 000 instances.
//!   Expanded instances live in the same `rules` vector as authored rules,
//!   so a naive pass is O(N²) in the instance count.

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use oxo_flow_core::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use std::hint::black_box;

/// A TOML workflow with `count` plain (non-fan-out) rules named `rule_<i>`.
fn build_rules_toml(count: usize) -> String {
    let mut toml = String::from("[workflow]\nname = \"bench\"\nversion = \"0.1.0\"\n");
    for i in 0..count {
        let input = if i > 0 {
            format!("input = [\"output_{}.txt\"]\n", i - 1)
        } else {
            String::new()
        };
        toml.push_str(&format!(
            "[[rules]]\nname = \"rule_{i}\"\nshell = \"echo step_{i}\"\n{input}output = [\"output_{i}.txt\"]\n"
        ));
    }
    toml
}

/// A TOML workflow with ONE rule fanning out over a `[[sample_groups]]`
/// sample list — the shape that puts N expanded instances into the single
/// `rules` vector (`align_<sample>` instance names).
fn build_fanout_toml(instances: usize) -> String {
    let mut samples = Vec::with_capacity(instances);
    for i in 0..instances {
        samples.push(format!("\"S{i:06}\""));
    }
    format!(
        "[workflow]\nname = \"bench\"\nversion = \"0.1.0\"\n\n[[sample_groups]]\nname = \"all\"\nsamples = [{}]\n\n[[rules]]\nname = \"align\"\ninput = [\"data/{{sample}}.fq\"]\noutput = [\"aln/{{sample}}.bam\"]\nshell = \"echo {{{{sample}}}}\"\n",
        samples.join(", ")
    )
}

/// 100 000 deterministic lookups: 4/5 hits spread over the rule set,
/// 1/5 misses (a miss scans the whole vector, so the mix bounds the mean).
const LOOKUPS: usize = 100_000;

fn bench_get_rule_lookup(c: &mut Criterion) {
    let mut group = c.benchmark_group("rule_lookup");
    group.throughput(Throughput::Elements(LOOKUPS as u64));

    for (label, count) in [
        ("10_rules", 10usize),
        ("1k_rules", 1_000),
        ("10k_rules", 10_000),
    ] {
        let toml = build_rules_toml(count);
        let config = WorkflowConfig::parse(&toml).unwrap();
        let names: Vec<String> = (0..LOOKUPS)
            .map(|i| {
                if i % 5 == 0 {
                    format!("absent_{i}")
                } else {
                    format!("rule_{}", i % count)
                }
            })
            .collect();
        group.bench_function(BenchmarkId::new("100k", label), |b| {
            b.iter(|| {
                for name in &names {
                    black_box(config.get_rule(black_box(name)));
                }
            })
        });
    }

    group.finish();
}

/// One planning pass over every expanded instance name — the production
/// `filter_map(|name| config.get_rule(name))` shape over the DAG execution
/// order (dry-run listing, manifest-verification seeding).
fn bench_skip_plan_pass(c: &mut Criterion) {
    let mut group = c.benchmark_group("skip_plan");
    for (label, instances) in [
        ("800_instances", 800usize),
        ("1k_instances", 1_000),
        ("10k_instances", 10_000),
    ] {
        let toml = build_fanout_toml(instances);
        let mut config = WorkflowConfig::parse(&toml).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        assert_eq!(
            order.len(),
            instances,
            "fan-out must produce every instance"
        );
        group.bench_function(BenchmarkId::new("get_rule_pass", label), |b| {
            b.iter(|| {
                let resolved: Vec<_> = order
                    .iter()
                    .filter_map(|name| config.get_rule(name))
                    .collect();
                black_box(resolved)
            })
        });
    }

    group.finish();
}

criterion_group!(benches, bench_get_rule_lookup, bench_skip_plan_pass);
criterion_main!(benches);
