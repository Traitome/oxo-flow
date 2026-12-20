use super::*;
use crate::config::ClusterPlacement;
use crate::rule::Rule;
use std::collections::BTreeMap;

fn placement_config(partitions: &[&str]) -> ClusterPlacement {
    ClusterPlacement {
        partitions: partitions.iter().map(|p| (*p).to_string()).collect(),
        ..Default::default()
    }
}

fn validated(partitions: &[&str], strategy: &str, backend: ClusterBackend) -> ValidatedPlacement {
    let mut raw = placement_config(partitions);
    raw.strategy = Some(strategy.to_string());
    validate_placement(&raw, backend).expect("test policy validates")
}

fn rule_with(
    name: &str,
    threads: u32,
    memory: Option<&str>,
    gpu: Option<u32>,
    partition: Option<&str>,
) -> Rule {
    let mut rule = Rule {
        name: name.to_string(),
        shell: Some("true".to_string()),
        ..Default::default()
    };
    rule.resources.threads = threads;
    rule.resources.memory = memory.map(str::to_string);
    rule.resources.gpu = gpu;
    rule.resources.partition = partition.map(str::to_string);
    rule
}

#[allow(clippy::too_many_arguments)]
fn node(
    name: &str,
    partitions: &[&str],
    cpus_total: u32,
    cpus_allocated: u32,
    mem_total_mb: u64,
    mem_allocated_mb: u64,
    gpus: Option<(u32, u32)>,
) -> NodeInfo {
    NodeInfo {
        name: name.to_string(),
        partitions: partitions.iter().map(|p| (*p).to_string()).collect(),
        unrestricted_partitions: false,
        usable: true,
        cpus_total,
        cpus_allocated: Some(cpus_allocated),
        mem_total_mb,
        mem_allocated_mb: Some(mem_allocated_mb),
        gpus_total: gpus.map(|(total, _)| total),
        gpus_allocated: gpus.map(|(_, alloc)| alloc),
    }
}

fn snapshot(nodes: Vec<NodeInfo>) -> BTreeMap<String, NodeInfo> {
    nodes.into_iter().map(|n| (n.name.clone(), n)).collect()
}

// ── configuration validation ────────────────────────────────────────────

#[test]
fn validation_fills_documented_defaults() {
    let raw = placement_config(&["cpu", "gpu"]);
    let policy = validate_placement(&raw, ClusterBackend::Slurm).unwrap();
    assert_eq!(policy.partitions, vec!["cpu", "gpu"]);
    assert_eq!(policy.strategy, PlacementStrategy::FirstFit);
    assert_eq!(policy.match_dims.names(), vec!["memory", "cpus", "gpu"]);
    assert_eq!(policy.probe, ProbeKind::Scontrol);
    assert_eq!(policy.probe_timeout_secs(), 5);
    assert!(policy.respect_rule_partition);
    assert_eq!(policy.fallback, PlacementFallback::ProfilePartition);
}

#[test]
fn validation_rejects_every_invalid_shape_with_an_actionable_message() {
    let empty = validate_placement(&placement_config(&[]), ClusterBackend::Slurm).unwrap_err();
    assert!(empty.contains("non-empty `partitions`"), "{empty}");

    for bad_entry in ["", "a b", "cpu,gpu"] {
        let err = validate_placement(
            &placement_config(&["cpu", bad_entry]),
            ClusterBackend::Slurm,
        )
        .unwrap_err();
        assert!(
            err.contains("partitions") || err.contains("partition"),
            "{bad_entry:?}: {err}"
        );
    }
    let dup =
        validate_placement(&placement_config(&["cpu", "cpu"]), ClusterBackend::Slurm).unwrap_err();
    assert!(dup.contains("duplicate partition 'cpu'"), "{dup}");

    let mut raw = placement_config(&["cpu"]);
    raw.strategy = Some("random".into());
    let err = validate_placement(&raw, ClusterBackend::Slurm).unwrap_err();
    assert!(err.contains("unknown strategy 'random'"), "{err}");

    for match_dims in [vec![], vec!["memory", "memory"], vec!["disk"]] {
        let mut raw = placement_config(&["cpu"]);
        raw.match_dims = Some(match_dims.iter().map(|d| (*d).to_string()).collect());
        let err = validate_placement(&raw, ClusterBackend::Slurm).unwrap_err();
        assert!(
            err.contains("`match`") || err.contains("match"),
            "{match_dims:?}: {err}"
        );
    }

    let mut raw = placement_config(&["cpu"]);
    raw.probe = Some("pbsnodes".into());
    let err = validate_placement(&raw, ClusterBackend::Slurm).unwrap_err();
    assert!(
        err.contains("does not match backend 'slurm'") && err.contains("scontrol"),
        "{err}"
    );

    for bad_timeout in ["0s", "0ms", "301s", "5"] {
        let mut raw = placement_config(&["cpu"]);
        raw.probe_timeout = Some(bad_timeout.into());
        assert!(
            validate_placement(&raw, ClusterBackend::Slurm).is_err(),
            "{bad_timeout}"
        );
    }
    for good_timeout in ["1s", "300s", "5m", "500ms"] {
        let mut raw = placement_config(&["cpu"]);
        raw.probe_timeout = Some(good_timeout.into());
        assert!(
            validate_placement(&raw, ClusterBackend::Slurm).is_ok(),
            "{good_timeout}"
        );
    }

    let mut raw = placement_config(&["cpu"]);
    raw.fallback = Some("bail".into());
    let err = validate_placement(&raw, ClusterBackend::Slurm).unwrap_err();
    assert!(err.contains("unknown fallback 'bail'"), "{err}");

    let mut raw = placement_config(&["cpu"]);
    raw.fallback = Some("scheduler".into());
    assert!(validate_placement(&raw, ClusterBackend::Pbs).is_err());
    assert!(validate_placement(&raw, ClusterBackend::Slurm).is_ok());
}

#[test]
fn validation_rejects_non_hpc_backends() {
    for backend in [
        ClusterBackend::Kubernetes,
        ClusterBackend::AwsBatch,
        ClusterBackend::GcpBatch,
        ClusterBackend::TencentBatch,
    ] {
        let err = validate_placement(&placement_config(&["cpu"]), backend).unwrap_err();
        assert!(
            err.contains("only supported by HPC schedulers") && err.contains(&backend.to_string()),
            "{err}"
        );
    }
}

#[test]
fn probe_names_match_each_backend_and_auto_resolves() {
    for (backend, native) in [
        (ClusterBackend::Slurm, "scontrol"),
        (ClusterBackend::Pbs, "pbsnodes"),
        (ClusterBackend::Sge, "qhost"),
        (ClusterBackend::Lsf, "bhosts"),
    ] {
        let mut raw = placement_config(&["q"]);
        raw.probe = Some("auto".into());
        assert_eq!(
            validate_placement(&raw, backend).unwrap().probe.as_str(),
            native
        );
        raw.probe = Some(native.into());
        assert_eq!(
            validate_placement(&raw, backend).unwrap().probe.as_str(),
            native
        );
    }
}

#[test]
fn lenient_memory_parser_handles_scheduler_units() {
    assert_eq!(parse_memory_mb_lenient("8G"), Some(8192));
    assert_eq!(parse_memory_mb_lenient("394618508kb"), Some(385370));
    assert_eq!(parse_memory_mb_lenient("126.1G"), Some(129126));
    assert_eq!(parse_memory_mb_lenient("806.5M"), Some(807));
    assert_eq!(parse_memory_mb_lenient("515000"), Some(515000));
    assert_eq!(parse_memory_mb_lenient("992G"), Some(1015808));
    assert_eq!(parse_memory_mb_lenient("1.5tb"), Some(1572864));
    assert_eq!(parse_memory_mb_lenient("-"), None);
    assert_eq!(parse_memory_mb_lenient("bogus"), None);
    assert_eq!(parse_memory_mb_lenient(""), None);
}

// ── parser tests (representative real-shaped outputs) ──────────────────

const SLURM_SAMPLE: &str = "\
NodeName=cu01 Arch=x86_64 CPUAlloc=32 CPUEfctv=64 CPUTot=64 Gres=(null) RealMemory=515000 AllocMem=0 FreeMem=46032 State=MIXED Partitions=CU CfgTRES=cpu=64,mem=515000M,billing=64 AllocTRES=cpu=32
NodeName=cu07 Arch=x86_64 CPUAlloc=0 CPUEfctv=64 CPUTot=64 Gres=(null) RealMemory=515000 AllocMem=0 FreeMem=155829 State=IDLE+DRAIN Partitions=CU CfgTRES=cpu=64,mem=515000M,billing=64 AllocTRES= Reason=Kill task failed [root@2026-12-17]
NodeName=gpu01 Arch=x86_64 CPUAlloc=0 CPUEfctv=128 CPUTot=128 Gres=gpu:l20:4 RealMemory=1031676 AllocMem=0 FreeMem=67084 State=IDLE Partitions=gpu CfgTRES=cpu=128,mem=1031676M,billing=128,gres/gpu=4 AllocTRES=
NodeName=cu03 Arch=x86_64 CPUAlloc=92 CPUEfctv=128 CPUTot=128 Gres=(null) RealMemory=1031677 AllocMem=1015808 FreeMem=92468 State=MIXED Partitions=cu CfgTRES=cpu=128,mem=1031677M,billing=128 AllocTRES=cpu=92,mem=992G
";

#[test]
fn parse_slurm_real_shaped_output() {
    let nodes = probes::parse_slurm_nodes(SLURM_SAMPLE).unwrap();
    assert_eq!(nodes.len(), 4);
    let cu01 = &nodes["cu01"];
    assert!(cu01.usable);
    assert_eq!(cu01.partitions, ["CU".to_string()].into_iter().collect());
    assert_eq!(cu01.free_cpus(), Some(32));
    assert_eq!(cu01.free_memory_mb(), Some(515000));
    assert_eq!(cu01.gpus_total, None);

    let cu07 = &nodes["cu07"];
    assert!(!cu07.usable, "IDLE+DRAIN must be excluded");

    let gpu01 = &nodes["gpu01"];
    assert!(gpu01.usable);
    assert_eq!(gpu01.gpus_total, Some(4));
    assert_eq!(gpu01.gpus_allocated, Some(0));
    assert_eq!(gpu01.free_gpus(), Some(4));
    assert_eq!(gpu01.free_cpus(), Some(128));

    let cu03 = &nodes["cu03"];
    assert_eq!(
        cu03.free_memory_mb(),
        Some(15869),
        "992G AllocTRES wins over AllocMem"
    );
}

#[test]
fn parse_slurm_malformed_and_unusable_states() {
    assert!(probes::parse_slurm_nodes("").is_err());
    assert!(probes::parse_slurm_nodes("garbage line").is_err());
    assert!(
        probes::parse_slurm_nodes("NodeName=x CPUAlloc=1 CPUTot=2 State=IDLE Partitions=a")
            .is_err()
    );
    assert!(
        probes::parse_slurm_nodes(
            "NodeName=x CPUAlloc=oops CPUTot=2 RealMemory=10 State=IDLE Partitions=a"
        )
        .is_err()
    );
    let dup = "NodeName=x CPUAlloc=0 CPUTot=2 RealMemory=10 State=IDLE Partitions=a\n\
               NodeName=x CPUAlloc=0 CPUTot=2 RealMemory=10 State=IDLE Partitions=a\n";
    assert!(probes::parse_slurm_nodes(dup).is_err());
    for state in [
        "DOWN",
        "DOWN+NOT_RESPONDING",
        "DRAIN",
        "IDLE+DRAIN",
        "MIXED+DRAINING",
        "ALLOCATED+FAIL",
        "UNKNOWN",
    ] {
        let text =
            format!("NodeName=n CPUAlloc=0 CPUTot=2 RealMemory=10 State={state} Partitions=a\n");
        let nodes = probes::parse_slurm_nodes(&text).unwrap();
        assert!(!nodes["n"].usable, "{state} must be unusable");
    }
    for state in ["IDLE", "MIXED", "ALLOCATED"] {
        let text =
            format!("NodeName=n CPUAlloc=1 CPUTot=2 RealMemory=10 State={state} Partitions=a\n");
        let nodes = probes::parse_slurm_nodes(&text).unwrap();
        assert!(nodes["n"].usable, "{state} must be usable");
    }
}

const PBS_SAMPLE: &str = "\
node1
    Mom = node1
    ntype = PBS
    state = free
    pcpus = 72
    queue = gpu
    resources_available.ncpus = 72
    resources_available.mem = 394618508kb
    resources_available.ngpus = 4
    resources_assigned.ncpus = 0
    resources_assigned.mem = 0kb
    resources_assigned.ngpus = 0
node2
    Mom = node2
    state = job-exclusive
    resources_available.ncpus = 64
    resources_available.mem = 512gb
    resources_assigned.ncpus = 64
    resources_assigned.mem = 250gb
node3
    Mom = node3
    state = down
    resources_available.ncpus = 8
    resources_available.mem = 32gb
";

#[test]
fn parse_pbsnodes_text_and_json() {
    let pool = vec!["cpu".to_string(), "gpu".to_string()];
    let nodes = probes::parse_pbsnodes_nodes(PBS_SAMPLE, &pool).unwrap();
    assert_eq!(nodes.len(), 3);
    let n1 = &nodes["node1"];
    assert!(n1.usable);
    assert_eq!(n1.partitions, ["gpu".to_string()].into_iter().collect());
    assert_eq!(n1.free_cpus(), Some(72));
    assert_eq!(n1.mem_total_mb, 385370);
    assert_eq!(n1.gpus_total, Some(4));
    assert_eq!(n1.gpus_allocated, Some(0));

    let n2 = &nodes["node2"];
    assert!(n2.usable);
    assert!(
        n2.unrestricted_partitions,
        "no queue attribute → eligible for any pool partition"
    );
    assert_eq!(n2.cpus_allocated, Some(64));
    assert_eq!(n2.free_cpus(), Some(0));
    assert_eq!(n2.free_memory_mb(), Some(512 * 1024 - 250 * 1024));
    assert_eq!(n2.gpus_total, None);

    let n3 = &nodes["node3"];
    assert!(!n3.usable);
    assert_eq!(
        n3.cpus_allocated, None,
        "missing resources_assigned stays unknown"
    );
    assert_eq!(n3.mem_allocated_mb, None);

    let json = r#"{
      "nodes": {
        "j1": {
          "state": "free",
          "queue": "gpu",
          "resources_available": {"ncpus": 8, "mem": "32768mb", "ngpus": 2},
          "resources_assigned": {"ncpus": 2, "mem": "8192mb", "ngpus": 1}
        }
      }
    }"#;
    let parsed = probes::parse_pbsnodes_nodes(json, &pool).unwrap();
    let j1 = &parsed["j1"];
    assert!(j1.usable);
    assert_eq!(j1.free_cpus(), Some(6));
    assert_eq!(j1.mem_total_mb, 32768);
    assert_eq!(j1.mem_allocated_mb, Some(8192));
    assert_eq!(j1.gpus_total, Some(2));
    assert_eq!(j1.free_gpus(), Some(1));
}

#[test]
fn parse_pbsnodes_malformed_output_fails_closed() {
    let pool = vec!["cpu".to_string()];
    assert!(probes::parse_pbsnodes_nodes("", &pool).is_err());
    assert!(probes::parse_pbsnodes_nodes("state = free", &pool).is_err());
    assert!(
        probes::parse_pbsnodes_nodes(
            "node1\n  resources_available.ncpus = 8\n  resources_available.mem = 8gb\n",
            &pool
        )
        .is_err()
    );
    assert!(
        probes::parse_pbsnodes_nodes(
            "node1\n  state = free\n  resources_available.mem = 8gb\n",
            &pool
        )
        .is_err()
    );
    assert!(
        probes::parse_pbsnodes_nodes(
            "node1\n  state = free\n  resources_available.ncpus = 8\n",
            &pool
        )
        .is_err()
    );
    assert!(probes::parse_pbsnodes_nodes("{\"nodes\": [1, 2]}", &pool).is_err());
    assert!(probes::parse_pbsnodes_nodes("{not json", &pool).is_err());
}

const QHOST_SAMPLE: &str = "\
HOSTNAME                ARCH         NCPU  NSOCK LOAD_AVG MEMTOT MEMUSE SWAPTO SWAPUS
------------------------------------------------------------------------------------------
global                  -               -      -      -       -       -       -      -
node1                   lx-amd64       32      2    2.96  126.1G  806.5M  125.0G     0.0
   standard.q           BP    0/5/20
   gpu.q                B     0/0/4
   hc:gpu=2/2
node2                   lx-amd64       16      1    0.00   62.8G   1.0G      -      -
   all.q                BIP   0/16/16
dead03                  lx-amd64        -      -       -       -       -       -      -
";

#[test]
fn parse_qhost_queues_gpus_and_unreachable_hosts() {
    let nodes = probes::parse_qhost_nodes(QHOST_SAMPLE).unwrap();
    let n1 = &nodes["node1"];
    assert!(n1.usable);
    assert_eq!(n1.cpus_total, 32);
    assert_eq!(n1.cpus_allocated, Some(5));
    assert_eq!(n1.free_cpus(), Some(27));
    assert_eq!(n1.mem_total_mb, 129126);
    assert_eq!(n1.mem_allocated_mb, Some(807));
    assert_eq!(n1.partitions.len(), 2);
    assert!(n1.partitions.contains("standard.q") && n1.partitions.contains("gpu.q"));
    assert_eq!(n1.gpus_total, Some(2));
    assert_eq!(n1.free_gpus(), Some(2));

    let n2 = &nodes["node2"];
    assert_eq!(n2.free_cpus(), Some(0));
    assert_eq!(n2.gpus_total, None);

    let dead = &nodes["dead03"];
    assert!(!dead.usable);
}

#[test]
fn parse_qhost_malformed_output_fails_closed() {
    assert!(probes::parse_qhost_nodes("").is_err());
    assert!(
        probes::parse_qhost_nodes("HOSTNAME ARCH NCPU MEMTOT\n---- ---- ---- ------\n").is_err()
    );
    assert!(
        probes::parse_qhost_nodes("HOSTNAME ARCH NCPU MEMTOT MEMUSE\n----------\nn1 lx 16 100G\n")
            .is_err()
    );
    assert!(
        probes::parse_qhost_nodes(
            "HOSTNAME ARCH NCPU MEMTOT MEMUSE\n----------\nn1 lx many 100G 1G\n"
        )
        .is_err()
    );
}

fn lsf_input<'a>(
    bhosts: &'a str,
    lshosts: &'a str,
    lsload: &'a str,
    gpu: Option<&'a str>,
    queues: &'a BTreeMap<String, String>,
) -> probes::LsfProbeInput<'a> {
    probes::LsfProbeInput {
        bhosts,
        lshosts,
        lsload,
        gpu,
        queues,
    }
}

const BHOSTS: &str = "\
HOST_NAME          STATUS       JL/U    MAX  NJOBS    RUN  SSUSP  USUSP    RSV
hostA              ok              -     16      4      4      0      0      0
hostB              ok              -     16     10      8      0      2      0
hostC              closed          -      8      0      0      0      0      0
";
const LSHOSTS: &str = "\
HOST_NAME      type       model          cpuf  ncpus maxmem maxswp server RESOURCES
hostA          X86_64     Intel_Platinum 100.0     16   126.1G    -    Yes    (ngpus=2)
hostB          X86_64     Intel_Platinum 100.0     16    62.8G    -    Yes    ()
hostC          X86_64     Intel_Platinum 100.0      8    31.9G    -    Yes    ()
";
const LSLOAD: &str = "\
HOST_NAME       status  r15s   r1m  r15m   ut    pg  ls  it   tmp   swp   mem
hostA           ok       0.0   0.0   0.0   0%   0.0   0  0   10G    0G  100G
hostB           ok       0.0   0.0   0.0   0%   0.0   0  0   10G    0G   20G
hostC           ok       0.0   0.0   0.0   0%   0.0   0  0   10G    0G   10G
";
const BHOSTS_GPU: &str = "\
HOST_NAME   ID   MODEL   MUSED   MRSV   NJOBS   RUN   SUSP   RSV
hostA       0    L20     0M      0M     0       0     0      0
hostA       1    L20     0M      0M     0       1     0      0
";

#[test]
fn parse_lsf_inventory_and_queue_membership() {
    let mut queues = BTreeMap::new();
    queues.insert(
        "gpu".to_string(),
        "QUEUE: gpu\n  HOSTS: hostA\n".to_string(),
    );
    queues.insert(
        "cpu".to_string(),
        "QUEUE: cpu\n  HOSTS: all ~hostC\n".to_string(),
    );
    let nodes = probes::parse_lsf_nodes(&lsf_input(
        BHOSTS,
        LSHOSTS,
        LSLOAD,
        Some(BHOSTS_GPU),
        &queues,
    ))
    .unwrap();
    let a = &nodes["hostA"];
    assert!(a.usable);
    assert_eq!(a.cpus_total, 16);
    assert_eq!(a.cpus_allocated, Some(4));
    assert_eq!(a.free_memory_mb(), Some(100 * 1024));
    assert_eq!(a.gpus_total, Some(2));
    assert_eq!(a.gpus_allocated, Some(1));
    assert_eq!(a.free_gpus(), Some(1));
    assert_eq!(
        a.partitions,
        ["cpu".to_string(), "gpu".to_string()].into_iter().collect()
    );

    let b = &nodes["hostB"];
    assert_eq!(b.free_memory_mb(), Some(20 * 1024));
    assert_eq!(
        b.partitions,
        ["cpu".to_string()].into_iter().collect(),
        "cpu HOSTS all minus ~hostC"
    );
    assert_eq!(b.free_gpus(), None, "no gpu rows → unknown");

    let c = &nodes["hostC"];
    assert!(!c.usable, "closed hosts are excluded");
    assert!(c.partitions.is_empty(), "excluded from HOSTS all ~hostC");
}

#[test]
fn parse_lsf_fails_closed_on_inconsistent_or_malformed_output() {
    let mut queues = BTreeMap::new();
    queues.insert(
        "gpu".to_string(),
        "QUEUE: gpu\n  HOSTS: hostA\n".to_string(),
    );

    // lsload missing a host → host-set mismatch (partial snapshot).
    let short_lsload = LSLOAD.replace(
        "hostC           ok       0.0   0.0   0.0   0%   0.0   0  0   10G    0G   10G\n",
        "",
    );
    assert!(
        probes::parse_lsf_nodes(&lsf_input(BHOSTS, LSHOSTS, &short_lsload, None, &queues)).is_err()
    );

    // bqueues output without HOSTS → refuse to guess.
    let mut missing_hosts = BTreeMap::new();
    missing_hosts.insert("gpu".to_string(), "QUEUE: gpu\n".to_string());
    assert!(
        probes::parse_lsf_nodes(&lsf_input(BHOSTS, LSHOSTS, LSLOAD, None, &missing_hosts)).is_err()
    );

    // HOSTS naming an unknown host → incomplete snapshot.
    let mut unknown_host = BTreeMap::new();
    unknown_host.insert(
        "gpu".to_string(),
        "QUEUE: gpu\n  HOSTS: ghost99\n".to_string(),
    );
    assert!(
        probes::parse_lsf_nodes(&lsf_input(BHOSTS, LSHOSTS, LSLOAD, None, &unknown_host)).is_err()
    );

    assert!(probes::parse_lsf_nodes(&lsf_input("", LSHOSTS, LSLOAD, None, &queues)).is_err());
    assert!(
        probes::parse_lsf_nodes(&lsf_input("garbage\n", LSHOSTS, LSLOAD, None, &queues)).is_err()
    );
}

// ── selection engine ────────────────────────────────────────────────────

fn gpu_cpu_snapshot() -> BTreeMap<String, NodeInfo> {
    snapshot(vec![
        // CPU-saturated node: 8G free memory, 1 free CPU.
        node("cpu01", &["cpu"], 64, 63, 131_072, 122_880, None),
        node("gpu01", &["gpu"], 128, 0, 131_072, 8_192, Some((4, 0))),
    ])
}

#[test]
fn most_free_prefers_the_free_gpu_node_for_12g_and_only_it_fits_84g() {
    let mut raw = placement_config(&["cpu", "gpu"]);
    raw.strategy = Some("most-free".into());
    let policy = validate_placement(&raw, ClusterBackend::Slurm).unwrap();
    let snap = gpu_cpu_snapshot();

    let small = rule_with("small", 1, Some("12G"), None, None);
    let decision = decide_placement(
        &policy,
        "small",
        &small,
        None,
        Some("cpu"),
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.partition, "gpu");
    assert_eq!(decision.node, "gpu01");
    assert_eq!(decision.source, SOURCE_PLACEMENT);
    assert_eq!(decision.strategy.as_deref(), Some("most-free"));

    let big = rule_with("big", 1, Some("84G"), None, None);
    let decision = decide_placement(
        &policy,
        "big",
        &big,
        None,
        Some("cpu"),
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.node, "gpu01");
}

#[test]
fn first_fit_walks_pool_order_then_node_name() {
    let policy = validated(&["cpu", "gpu"], "first-fit", ClusterBackend::Slurm);
    let snap = gpu_cpu_snapshot();
    let rule = rule_with("tiny", 1, Some("1G"), None, None);
    let decision = decide_placement(
        &policy,
        "tiny",
        &rule,
        None,
        Some("cpu"),
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.partition, "cpu");
    assert_eq!(decision.node, "cpu01", "first fitting node in name order");
}

#[test]
fn state_exclusion_skips_drain_and_down_nodes_even_when_they_are_biggest() {
    let mut drained = node("cpu01", &["cpu"], 256, 0, 2_000_000, 0, None);
    drained.usable = false;
    let mut down = node("gpu01", &["gpu"], 256, 0, 2_000_000, 0, Some((8, 0)));
    down.usable = false;
    let ok = node("cpu02", &["cpu"], 8, 0, 16_384, 0, None);
    let snap = snapshot(vec![drained, down, ok]);
    let policy = validated(&["cpu", "gpu"], "most-free", ClusterBackend::Slurm);
    let rule = rule_with("r", 1, Some("1G"), None, None);
    let decision = decide_placement(
        &policy,
        "r",
        &rule,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.node, "cpu02");
}

#[test]
fn gpu_rules_only_match_nodes_with_gpus() {
    let policy = validated(&["cpu", "gpu"], "first-fit", ClusterBackend::Slurm);
    let snap = gpu_cpu_snapshot();
    let gpu_rule = rule_with("train", 1, Some("1G"), Some(1), None);
    let decision = decide_placement(
        &policy,
        "train",
        &gpu_rule,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.partition, "gpu");
    assert_eq!(decision.node, "gpu01");

    // Too many GPUs for the only GPU node → no candidate, not a CPU node.
    let mut too_many = gpu_rule.clone();
    too_many.resources.gpu = Some(8);
    let err = decide_placement(
        &validated_with_fallback(&["cpu", "gpu"], "first-fit", "fail"),
        "train",
        &too_many,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap_err();
    assert!(err.contains("no usable eligible node"), "{err}");
}

fn validated_with_fallback(
    partitions: &[&str],
    strategy: &str,
    fallback: &str,
) -> ValidatedPlacement {
    let mut raw = placement_config(partitions);
    raw.strategy = Some(strategy.to_string());
    raw.fallback = Some(fallback.to_string());
    validate_placement(&raw, ClusterBackend::Slurm).expect("test policy validates")
}

#[test]
fn match_dimensions_control_fit_and_unknown_fields_fail_closed() {
    // Memory fit is skipped when `match` excludes memory.
    let mut raw = placement_config(&["cpu"]);
    raw.match_dims = Some(vec!["cpus".to_string()]);
    let policy = validate_placement(&raw, ClusterBackend::Slurm).unwrap();
    let mut snap = snapshot(vec![node("n", &["cpu"], 8, 0, 1024, 0, None)]);
    let rule = rule_with("r", 2, Some("64G"), None, None);
    let decision = decide_placement(
        &policy,
        "r",
        &rule,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.node, "n");

    // Unknown free memory fails a memory match closed.
    let mem_policy = validated(&["cpu"], "first-fit", ClusterBackend::Slurm);
    snap.get_mut("n").unwrap().mem_allocated_mb = None;
    let err = decide_placement(
        &validated_with_fallback(&["cpu"], "first-fit", "fail"),
        "r",
        &rule,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap_err();
    assert!(err.contains("no usable eligible node"), "{err}");
    // ...but a rule that declares no memory is unaffected when allocation unknown.
    let no_mem_rule = rule_with("r", 2, None, None, None);
    assert!(
        decide_placement(
            &mem_policy,
            "r",
            &no_mem_rule,
            None,
            None,
            1,
            Ok(&snap),
            &mut PlacementState::default(),
        )
        .is_ok()
    );
}

#[test]
fn load_aware_tie_breaks_are_deterministic() {
    // Equal metrics: pool order, then node name.
    let policy = validated(&["p1", "p2"], "most-free", ClusterBackend::Slurm);
    let snap = snapshot(vec![
        node("b", &["p1"], 8, 0, 10_000, 0, None),
        node("a", &["p1"], 8, 0, 10_000, 0, None),
        node("c", &["p2"], 8, 0, 10_000, 0, None),
    ]);
    let rule = rule_with("r", 1, Some("1G"), None, None);
    let decision = decide_placement(
        &policy,
        "r",
        &rule,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(
        (decision.partition.as_str(), decision.node.as_str()),
        ("p1", "a")
    );

    // most-free breaks equal memory by free CPUs.
    let p1_policy = validated(&["p1"], "most-free", ClusterBackend::Slurm);
    let mut snap = snapshot(vec![
        node("a", &["p1"], 4, 4, 10_000, 8_000, None),
        node("b", &["p1"], 8, 0, 10_000, 8_000, None),
    ]);
    let decision = decide_placement(
        &p1_policy,
        "r",
        &rule,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.node, "b");

    // least-allocated compares exact fractions: 1/4 < 2/8? equal → tie-break.
    let least = validated(&["p"], "least-allocated", ClusterBackend::Slurm);
    snap = snapshot(vec![
        node("b", &["p"], 8, 2, 10_000, 2_500, None),
        node("a", &["p"], 4, 1, 10_000, 2_500, None),
    ]);
    let decision = decide_placement(
        &least,
        "r",
        &rule,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.node, "a", "equal fractions fall back to node name");
    snap.get_mut("a").unwrap().mem_allocated_mb = Some(5_000); // 1/2 vs 1/4
    let decision = decide_placement(
        &least,
        "r",
        &rule,
        None,
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.node, "b", "lower allocated fraction wins");
}

#[test]
fn in_flight_reservations_spread_consecutive_submissions() {
    let policy = validated(&["p"], "first-fit", ClusterBackend::Slurm);
    let snap = snapshot(vec![
        node("nodeA", &["p"], 8, 0, 100_000, 0, None),
        node("nodeB", &["p"], 8, 0, 100_000, 0, None),
    ]);
    let rule = rule_with("r", 5, Some("1G"), None, None);
    let mut state = PlacementState::default();

    let first =
        decide_placement(&policy, "r1", &rule, None, None, 1, Ok(&snap), &mut state).unwrap();
    let second =
        decide_placement(&policy, "r2", &rule, None, None, 1, Ok(&snap), &mut state).unwrap();
    assert_eq!(first.node, "nodeA");
    assert_eq!(
        second.node, "nodeB",
        "nodeA's reservation leaves 3 CPUs < 5"
    );
    assert_eq!(state.len(), 2);
    let id = first.reservation.expect("reservation id");
    assert!(state.release(id));
    assert!(!state.release(id), "release is idempotent");
    let third =
        decide_placement(&policy, "r3", &rule, None, None, 1, Ok(&snap), &mut state).unwrap();
    assert_eq!(third.node, "nodeA", "released capacity is selectable again");
}

#[test]
fn array_chunks_check_per_element_but_reserve_every_element() {
    let policy = validated(&["p"], "first-fit", ClusterBackend::Slurm);
    let snap = snapshot(vec![node("nodeA", &["p"], 8, 0, 100_000, 0, None)]);
    let rule = rule_with("arr", 5, Some("1G"), None, None);
    let mut state = PlacementState::default();
    // 2 elements on an 8-CPU node: per-element 5 fits; reservation is 10.
    let decision =
        decide_placement(&policy, "arr", &rule, None, None, 2, Ok(&snap), &mut state).unwrap();
    assert_eq!(decision.node, "nodeA");
    assert_eq!(state.reserved_on("nodeA").cpus, 10);
    let next = rule_with("next", 1, Some("1G"), None, None);
    let fallback = decide_placement(
        &validated_with_fallback(&["p"], "first-fit", "profile-partition"),
        "next",
        &next,
        None,
        Some("p"),
        1,
        Ok(&snap),
        &mut state,
    )
    .unwrap();
    assert_eq!(fallback.source, SOURCE_FALLBACK_PROFILE_PARTITION);
    assert_eq!(fallback.partition, "p");
    assert_eq!(fallback.node, SCHEDULER_NODE);
    assert!(fallback.reservation.is_none());
    assert!(
        fallback
            .fallback_reason
            .unwrap()
            .contains("no usable eligible node")
    );
}

#[test]
fn respect_rule_partition_narrows_or_is_superseded() {
    let snap = snapshot(vec![
        node("cpu01", &["cpu"], 8, 0, 2000, 0, None),
        node("gpu01", &["gpu"], 8, 0, 200_000, 0, None),
    ]);
    let rule = rule_with("r", 1, Some("1G"), None, Some("gpu"));
    let respect = validated(&["cpu", "gpu"], "most-free", ClusterBackend::Slurm);
    let decision = decide_placement(
        &respect,
        "r",
        &rule,
        Some("gpu"),
        Some("cpu"),
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.partition, "gpu");
    assert_eq!(decision.node, "gpu01");

    // Narrowing to a less-free partition forces it despite most-free.
    let rule_cpu = rule_with("r", 1, Some("1G"), None, Some("cpu"));
    let decision = decide_placement(
        &respect,
        "r",
        &rule_cpu,
        Some("cpu"),
        Some("gpu"),
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(
        (decision.partition.as_str(), decision.node.as_str()),
        ("cpu", "cpu01")
    );

    let mut raw = placement_config(&["cpu", "gpu"]);
    raw.strategy = Some("most-free".into());
    raw.respect_rule_partition = Some(false);
    let ignore = validate_placement(&raw, ClusterBackend::Slurm).unwrap();
    let decision = decide_placement(
        &ignore,
        "r",
        &rule_cpu,
        Some("cpu"),
        Some("gpu"),
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(
        decision.partition, "gpu",
        "placement supersedes the rule partition"
    );
}

#[test]
fn rule_partition_outside_pool_triggers_fallback_modes() {
    let snap = snapshot(vec![node("cpu01", &["cpu"], 8, 0, 100_000, 0, None)]);
    let rule = rule_with("r", 1, Some("1G"), None, Some("other"));

    let profile = validated_with_fallback(&["cpu"], "first-fit", "profile-partition");
    let decision = decide_placement(
        &profile,
        "r",
        &rule,
        Some("other"),
        Some("cpu"),
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.source, SOURCE_FALLBACK_PROFILE_PARTITION);
    assert_eq!(
        decision.partition, "other",
        "existing precedence: rule partition wins"
    );
    assert_eq!(decision.node, SCHEDULER_NODE);
    assert!(
        decision
            .fallback_reason
            .unwrap()
            .contains("not in the placement pool")
    );

    let fail = validated_with_fallback(&["cpu"], "first-fit", "fail");
    let err = decide_placement(
        &fail,
        "r",
        &rule,
        Some("other"),
        None,
        1,
        Ok(&snap),
        &mut PlacementState::default(),
    )
    .unwrap_err();
    assert!(
        err.contains("fallback = \"fail\"") && err.contains("rule partition 'other'"),
        "{err}"
    );
}

#[test]
fn failed_or_partial_probe_uses_configured_fallback_after_validation() {
    let rule = rule_with("r", 1, Some("1G"), None, None);
    let partial = snapshot(vec![node("cpu01", &["cpu"], 8, 0, 100_000, 0, None)]);

    // Partial snapshot: pool partition `gpu` has no reported nodes.
    let profile = validated_with_fallback(&["cpu", "gpu"], "first-fit", "profile-partition");
    let decision = decide_placement(
        &profile,
        "r",
        &rule,
        None,
        Some("compute"),
        1,
        Ok(&partial),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.source, SOURCE_FALLBACK_PROFILE_PARTITION);
    assert_eq!(decision.partition, "compute");
    assert_eq!(decision.node, SCHEDULER_NODE);
    let reason = decision.fallback_reason.unwrap();
    assert!(
        reason.contains("incomplete") && reason.contains("gpu"),
        "{reason}"
    );

    // Probe failure + scheduler fallback hands the pool list to the scheduler.
    let scheduler = validated_with_fallback(&["cpu", "gpu"], "first-fit", "scheduler");
    let decision = decide_placement(
        &scheduler,
        "r",
        &rule,
        None,
        Some("compute"),
        1,
        Err("'scontrol' timed out after 5s (after 2 attempts)".to_string()),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.source, SOURCE_FALLBACK_SCHEDULER);
    assert_eq!(decision.partition, "cpu,gpu");
    assert_eq!(decision.node, SCHEDULER_NODE);
    assert!(
        decision
            .fallback_reason
            .as_deref()
            .unwrap()
            .contains("timed out")
    );

    // Probe failure + fail closes without any decision.
    let fail = validated_with_fallback(&["cpu", "gpu"], "first-fit", "fail");
    let err = decide_placement(
        &fail,
        "r",
        &rule,
        None,
        None,
        1,
        Err("malformed output".to_string()),
        &mut PlacementState::default(),
    )
    .unwrap_err();
    assert!(
        err.contains("probe failed: malformed output") && err.contains("fallback = \"fail\""),
        "{err}"
    );

    // No profile partition: profile-partition fallback reports scheduler.
    let profile = validated_with_fallback(&["cpu"], "first-fit", "profile-partition");
    let decision = decide_placement(
        &profile,
        "r",
        &rule,
        None,
        None,
        1,
        Err("empty inventory".to_string()),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.partition, SCHEDULER_NODE);
}

#[test]
fn snapshot_coverage_requires_every_configured_pool_partition() {
    let snap = snapshot(vec![node("cpu01", &["cpu"], 8, 0, 100_000, 0, None)]);
    assert!(validate_snapshot_coverage(&snap, &["cpu".to_string()]).is_ok());
    let err =
        validate_snapshot_coverage(&snap, &["cpu".to_string(), "gpu".to_string()]).unwrap_err();
    assert!(err.contains("incomplete") && err.contains("'gpu'"), "{err}");
    assert!(validate_snapshot_coverage(&BTreeMap::new(), &["cpu".to_string()]).is_err());
}

#[test]
fn placement_request_derives_threads_memory_and_gpu_max() {
    let mut rule = rule_with("r", 8, Some("12G"), Some(1), None);
    rule.resources.gpu_spec = Some(crate::rule::GpuSpec {
        count: 3,
        ..Default::default()
    });
    let request = PlacementRequest::from_rule(&rule).unwrap();
    assert_eq!(request.cpus, 8);
    assert_eq!(request.memory_mb, Some(12 * 1024));
    assert_eq!(request.gpus, 3, "max(resources.gpu, gpu_spec.count)");
    let bad = rule_with("bad", 1, Some("lots"), None, None);
    assert!(PlacementRequest::from_rule(&bad).is_err());
}

// ── submit override rendering ───────────────────────────────────────────

fn decision(partition: &str, node: &str, source: &str) -> PlacementDecision {
    PlacementDecision {
        partition: partition.to_string(),
        node: node.to_string(),
        source: source.to_string(),
        strategy: Some("first-fit".to_string()),
        fallback_reason: None,
        reservation: None,
    }
}

#[test]
fn override_flags_match_each_scheduler_cli() {
    let pinned = decision("gpu", "gpu01", SOURCE_PLACEMENT);
    assert_eq!(
        placement_override_args(ClusterBackend::Slurm, &pinned),
        vec!["--partition=gpu", "--nodelist=gpu01"]
    );
    assert_eq!(
        placement_override_args(ClusterBackend::Pbs, &pinned),
        vec!["-q", "gpu", "-l", "host=gpu01"]
    );
    assert_eq!(
        placement_override_args(ClusterBackend::Sge, &pinned),
        vec!["-q", "gpu", "-l", "h=gpu01"]
    );
    assert_eq!(
        placement_override_args(ClusterBackend::Lsf, &pinned),
        vec!["-q", "gpu", "-m", "gpu01"]
    );

    let scheduler_only = decision("gpu", SCHEDULER_NODE, SOURCE_PLACEMENT);
    assert_eq!(
        placement_override_args(ClusterBackend::Slurm, &scheduler_only),
        vec!["--partition=gpu"]
    );
    assert_eq!(
        placement_override_args(ClusterBackend::Pbs, &scheduler_only),
        vec!["-q", "gpu"]
    );

    let pool = decision("cpu,gpu", SCHEDULER_NODE, SOURCE_FALLBACK_SCHEDULER);
    assert_eq!(
        placement_override_args(ClusterBackend::Slurm, &pool),
        vec!["--partition=cpu,gpu"]
    );
    assert_eq!(
        placement_override_args(ClusterBackend::Sge, &pool),
        vec!["-q", "cpu,gpu"]
    );
    assert_eq!(
        placement_override_args(ClusterBackend::Lsf, &pool),
        vec!["-q", "cpu gpu"]
    );

    // Existing-precedence fallback leaves the rendered script's directives
    // as the source of truth: no CLI override.
    let fallback = decision("compute", SCHEDULER_NODE, SOURCE_FALLBACK_PROFILE_PARTITION);
    for backend in [
        ClusterBackend::Slurm,
        ClusterBackend::Pbs,
        ClusterBackend::Sge,
        ClusterBackend::Lsf,
    ] {
        assert!(placement_override_args(backend, &fallback).is_empty());
    }
}

#[test]
fn decision_labels_and_error_context_name_partition_and_node() {
    let pinned = decision("gpu", "gpu01", SOURCE_PLACEMENT);
    assert_eq!(pinned.label(), "gpu/gpu01");
    assert_eq!(
        pinned.error_context(),
        "chosen placement: partition 'gpu', node 'gpu01'"
    );
    let unpinned = decision("gpu", SCHEDULER_NODE, SOURCE_PLACEMENT);
    assert_eq!(unpinned.label(), "gpu");
    assert_eq!(
        unpinned.error_context(),
        "chosen placement: partition 'gpu' (node chosen by scheduler)"
    );
}
