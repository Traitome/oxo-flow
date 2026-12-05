//! Benchmark: Production API response serialisation (real web response types).
//!
//! Serialises the web crate's REAL `RunStatusResponse` and `DagStatusResponse`
//! (`oxo_flow_web::domains::execution::types`) with `serde_json::to_vec`, the
//! path Axum's `Json` responder (`IntoResponse`) uses for
//! `GET /api/runs/{id}/status?include=tails` and
//! `GET /api/runs/{id}/dag-status?include=tails`. Every field is populated:
//! the resource snapshot, per-node `progress_pct`, `started_at`, exit codes,
//! bounded stdout/stderr tails on failed nodes, DAG environment labels, and
//! the full skipped/cancelled-aware `DagMetrics` partition. Since issue #1520
//! OPT-07 the DEFAULT polled payload omits the tails, so this bench models
//! the (larger) opt-in payload — the heavier of the two shapes the endpoint
//! can answer with.
//!
//! Measured sizes: 10, 200, and 1000 nodes, each with 100 timeline metric
//! events and ~2 KiB stdout/stderr tails on failed nodes. Criterion reports a
//! bootstrap mean/median with confidence intervals and a throughput
//! distribution (MiB/s); it does NOT report p50/p99 percentiles. The retired
//! "p50 <5 ms / p99 <50 ms" goal is not measured and is not claimed. See
//! `crates/oxo-flow-core/benches/BENCHMARKS.md`.

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use oxo_flow_web::domains::execution::types::{
    DagEdge, DagMetrics, DagNode, DagStatusResponse, NodeStatus, NodeStatusItem, ResourceSnapshot,
    RunStatus, RunStatusResponse, TimelineEvent,
};
use std::hint::black_box;

const TIMELINE_EVENTS: usize = 100;
/// Approximate size of a bounded persisted rule-output tail. Real tails are
/// capped by `OXO_FLOW_OUTPUT_TAIL_BYTES` (64 KiB default) but are usually a
/// few KiB; 2 KiB keeps 1000-node payloads realistic.
const FAILED_TAIL_BYTES: usize = 2048;

fn bounded_tail(rule: &str, stream: &str) -> String {
    let mut tail = format!(
        "[main] rule {rule} running {stream}\n\
         [E::idx_find_and_load] Could not retrieve index file for '{rule}.bam'\n\
         samtools view: failed to open '{rule}.bam': truncated file\n"
    );
    while tail.len() < FAILED_TAIL_BYTES {
        tail.push_str("samtools view: error reading record 1000000: unexpected end of file\n");
    }
    tail.truncate(FAILED_TAIL_BYTES);
    tail
}

fn node_status(index: usize) -> NodeStatus {
    match index % 10 {
        0..=5 => NodeStatus::Success,
        6 => NodeStatus::Running,
        7 | 8 => NodeStatus::Failed,
        _ => NodeStatus::Pending,
    }
}

fn build_run_status(node_count: usize) -> RunStatusResponse {
    let nodes = (0..node_count)
        .map(|index| {
            let status = node_status(index);
            let is_failed = status == NodeStatus::Failed;
            let is_terminal = matches!(status, NodeStatus::Success | NodeStatus::Failed);
            let has_started = status != NodeStatus::Pending;
            let exit_code = match status {
                NodeStatus::Success => Some(0),
                NodeStatus::Failed => Some(1),
                _ => None,
            };
            let progress_pct = match status {
                NodeStatus::Success => Some(100),
                NodeStatus::Running => Some(42),
                _ => None,
            };
            let stderr_tail =
                is_failed.then(|| bounded_tail(&format!("rule_{index:04}"), "stderr"));
            let stdout_tail =
                is_failed.then(|| bounded_tail(&format!("rule_{index:04}"), "stdout"));
            NodeStatusItem {
                rule: format!("rule_{index:04}"),
                status,
                started_at: has_started.then(|| "2026-11-29T10:00:00Z".to_string()),
                duration_ms: is_terminal.then_some(60_000 + (index as u64 * 137) % 3_600_000),
                exit_code,
                progress_pct,
                stderr_tail,
                stdout_tail,
            }
        })
        .collect();

    let timeline = (0..TIMELINE_EVENTS)
        .map(|index| TimelineEvent {
            timestamp: format!("2026-11-29T10:{:02}:00Z", index % 60),
            event: "metrics".to_string(),
            node: None,
            message: Some(format!(
                "{:.0} MB RAM · {:.0}% CPU",
                1024.0 + index as f64,
                40.0 + (index % 50) as f64
            )),
        })
        .collect();

    RunStatusResponse {
        status: RunStatus::Running,
        phase: "executing".to_string(),
        nodes,
        timeline,
        resources: ResourceSnapshot {
            cpu_pct: 63.5,
            memory_mb: 8192,
            // The production handler has no disk sampler and always reports 0.
            disk_mb: 0,
        },
    }
}

fn dag_status(index: usize) -> &'static str {
    match index % 12 {
        0..=5 => "success",
        6 => "running",
        7 => "failed",
        8 => "pending",
        9 => "skipped",
        10 => "cancelled",
        _ => "success",
    }
}

fn dag_environment(index: usize) -> &'static str {
    match index % 3 {
        0 => "conda",
        1 => "docker",
        _ => "system",
    }
}

fn build_dag_status(node_count: usize) -> DagStatusResponse {
    let nodes: Vec<DagNode> = (0..node_count)
        .map(|index| {
            let status = dag_status(index);
            let is_failed = status == "failed";
            let is_terminal = matches!(status, "success" | "failed" | "cancelled");
            let rule = format!("rule_{index:04}");
            DagNode {
                id: rule.clone(),
                // Production sets the label to the rule name, not a prettified id.
                label: rule.clone(),
                status: status.to_string(),
                // Named colors, exactly as `get_dag_status` maps NodeStatus.
                color: match status {
                    "success" => "green",
                    "running" => "blue",
                    "failed" => "red",
                    "skipped" | "cancelled" => "gray",
                    _ => "lightgray",
                }
                .to_string(),
                started_at: (status != "pending").then(|| "2026-11-29T10:00:00Z".to_string()),
                duration_ms: is_terminal.then_some(60_000 + (index as u64 * 137) % 3_600_000),
                exit_code: match status {
                    "success" => Some(0),
                    "failed" => Some(1),
                    _ => None,
                },
                stderr_tail: is_failed.then(|| bounded_tail(&rule, "stderr")),
                stdout_tail: is_failed.then(|| bounded_tail(&rule, "stdout")),
                environment: Some(dag_environment(index).to_string()),
            }
        })
        .collect();

    let edges: Vec<DagEdge> = (1..node_count)
        .map(|index| DagEdge {
            source: format!("rule_{:04}", index - 1),
            target: format!("rule_{index:04}"),
        })
        .collect();
    let node_ids: Vec<String> = nodes.iter().map(|node| node.id.clone()).collect();
    let parallel_groups: Vec<Vec<String>> =
        node_ids.chunks(8).map(|chunk| chunk.to_vec()).collect();
    let critical_path = node_ids;

    let count = |wanted: &str| nodes.iter().filter(|n| n.status == wanted).count();
    let completed_nodes = count("success");
    let failed_nodes = count("failed");
    let running_nodes = count("running");
    let pending_nodes = count("pending");
    let skipped_nodes = count("skipped");
    let cancelled_nodes = count("cancelled");
    let completed_duration: u64 = nodes
        .iter()
        .filter(|n| n.status == "success")
        .filter_map(|n| n.duration_ms)
        .sum();
    let eta_ms = (completed_nodes > 0).then(|| {
        (completed_duration / completed_nodes as u64) * (pending_nodes + running_nodes) as u64
    });

    DagStatusResponse {
        nodes,
        edges,
        parallel_groups,
        critical_path,
        metrics: DagMetrics {
            total_nodes: completed_nodes
                + failed_nodes
                + running_nodes
                + pending_nodes
                + skipped_nodes
                + cancelled_nodes,
            completed_nodes,
            failed_nodes,
            running_nodes,
            pending_nodes,
            skipped_nodes,
            cancelled_nodes,
            eta_ms,
        },
    }
}

fn bench_api_response_serialization(c: &mut Criterion) {
    let mut group = c.benchmark_group("api_response");

    let run_10 = build_run_status(10);
    let run_200 = build_run_status(200);
    let run_1000 = build_run_status(1000);
    for (label, response) in [
        ("10_nodes", &run_10),
        ("200_nodes", &run_200),
        ("1000_nodes", &run_1000),
    ] {
        let bytes = serde_json::to_vec(response)
            .expect("serialise run status payload")
            .len();
        eprintln!("api_response run_status {label}: {bytes} bytes");
        group.throughput(Throughput::Bytes(bytes as u64));
        group.bench_function(BenchmarkId::new("run_status", label), |b| {
            b.iter(|| {
                let json =
                    serde_json::to_vec(black_box(response)).expect("serialise run status payload");
                black_box(json)
            });
        });
    }

    let dag_10 = build_dag_status(10);
    let dag_200 = build_dag_status(200);
    let dag_1000 = build_dag_status(1000);
    for (label, response) in [
        ("10_nodes", &dag_10),
        ("200_nodes", &dag_200),
        ("1000_nodes", &dag_1000),
    ] {
        let bytes = serde_json::to_vec(response)
            .expect("serialise dag status payload")
            .len();
        eprintln!("api_response dag_status {label}: {bytes} bytes");
        group.throughput(Throughput::Bytes(bytes as u64));
        group.bench_function(BenchmarkId::new("dag_status", label), |b| {
            b.iter(|| {
                let json =
                    serde_json::to_vec(black_box(response)).expect("serialise dag status payload");
                black_box(json)
            });
        });
    }

    group.finish();
}

criterion_group!(benches, bench_api_response_serialization);
criterion_main!(benches);
