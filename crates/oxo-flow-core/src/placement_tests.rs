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
        unresolved_partitions: BTreeSet::new(),
        unrestricted_partitions: false,
        usable: true,
        cpus_total,
        cpus_allocated: Some(cpus_allocated),
        mem_total_mb,
        mem_allocated_mb: Some(mem_allocated_mb),
        gpus_total: gpus.map(|(total, _)| total),
        gpus_allocated: gpus.map(|(_, alloc)| alloc),
        gpus_free_observed: None,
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

    for bad_entry in ["", "a b", "cpu,gpu", "-cpu", "cpu\x1b[31m", "cpu\nname"] {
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
    let option_err =
        validate_placement(&placement_config(&["-cpu"]), ClusterBackend::Slurm).unwrap_err();
    assert!(
        option_err.contains("starts with '-'") && option_err.contains("option injection"),
        "{option_err}"
    );
    let control_err =
        validate_placement(&placement_config(&["cpu\x1b[31m"]), ClusterBackend::Slurm).unwrap_err();
    assert!(control_err.contains("control or ANSI"), "{control_err}");
    assert_eq!(
        format_duration_label(std::time::Duration::from_millis(500)),
        "500ms"
    );
    assert_eq!(
        format_duration_label(std::time::Duration::from_millis(1500)),
        "1.500s"
    );
    assert_eq!(
        format_duration_label(std::time::Duration::from_secs(5)),
        "5s"
    );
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
    let pbs_err = validate_placement(&raw, ClusterBackend::Pbs).unwrap_err();
    assert!(
        pbs_err.contains("not supported on PBS") && pbs_err.contains("single queue"),
        "{pbs_err}"
    );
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
    assert_eq!(
        cu01.free_memory_mb(),
        Some(46032),
        "CR_CPU output (AllocMem=0, no AllocTRES mem) uses FreeMem"
    );
    assert_eq!(cu01.mem_allocated_mb, Some(515000 - 46032));
    assert_eq!(cu01.gpus_total, None);

    let cu07 = &nodes["cu07"];
    assert!(!cu07.usable, "IDLE+DRAIN must be excluded");

    let gpu01 = &nodes["gpu01"];
    assert!(gpu01.usable);
    assert_eq!(gpu01.gpus_total, Some(4));
    assert_eq!(gpu01.gpus_allocated, Some(0));
    assert_eq!(gpu01.free_gpus(), Some(4));
    assert_eq!(gpu01.free_cpus(), Some(128));
    assert_eq!(
        gpu01.free_memory_mb(),
        Some(67084),
        "idle CR_CPU node also reports its FreeMem"
    );

    let cu03 = &nodes["cu03"];
    assert_eq!(
        cu03.free_memory_mb(),
        Some(15869),
        "992G AllocTRES wins over AllocMem"
    );
}

#[test]
fn parse_slurm_skips_partitionless_nodes_but_coverage_still_requires_pool_partition() {
    let text = "\
NodeName=fat07 Arch=x86_64 State=IDLE
NodeName=hpc-login01 Arch=x86_64 CPUAlloc=0 CPUTot=16 RealMemory=32000 State=IDLE Partitions=
NodeName=hpc-mu01 Arch=x86_64 CPUAlloc=0 CPUTot=16 RealMemory=32000 State=IDLE Partitions=(null)
NodeName=fr01 CPUTot=64 CPUAlloc=0 RealMemory=515000 AllocMem=0 FreeMem=511000 State=IDLE Partitions=fr Gres=(null) CfgTRES=cpu=64,mem=515000M
";
    let nodes = probes::parse_slurm_nodes(text).unwrap();
    assert_eq!(nodes.len(), 1, "partitionless nodes are skipped: {nodes:?}");
    assert!(nodes.contains_key("fr01"));
    assert!(!nodes.contains_key("fat07"));
    assert!(!nodes.contains_key("hpc-login01"));
    assert!(!nodes.contains_key("hpc-mu01"));
    assert!(validate_snapshot_coverage(&nodes, &["fr".to_string()]).is_ok());
    let err =
        validate_snapshot_coverage(&nodes, &["fr".to_string(), "gpu".to_string()]).unwrap_err();
    assert!(err.contains("incomplete") && err.contains("'gpu'"), "{err}");
    assert!(
        probes::parse_slurm_nodes("NodeName=hpc-login01 Arch=x86_64 State=IDLE").is_err(),
        "a snapshot with no partition member is still an empty inventory"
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
        "IDLE+RESERVED",
        "IDLE+MAINTENANCE+RESERVED",
        "IDLE+MAINT",
        "MIXED+MAINTENANCE",
        "ALLOCATED+RESERVED",
        "IDLE+POWERED_DOWN",
        "IDLE+POWER_DOWN",
        "IDLE+PLANNED",
        "IDLE+PERFCTRS",
        "IDLE+REBOOT_ISSUED",
        "IDLE+INVALID_REG",
    ] {
        let text =
            format!("NodeName=n CPUAlloc=0 CPUTot=2 RealMemory=10 State={state} Partitions=a\n");
        let nodes = probes::parse_slurm_nodes(&text).unwrap();
        assert!(!nodes["n"].usable, "{state} must be unusable");
    }
    for state in [
        "IDLE",
        "MIXED",
        "ALLOCATED",
        "IDLE+DYNAMIC",
        "IDLE+DYNAMIC_NORM",
        "MIXED+CLOUD",
        "ALLOCATED+DYNAMIC+CLOUD",
        "IDLE+CLOUD+DYNAMIC_NORM",
    ] {
        let text =
            format!("NodeName=n CPUAlloc=1 CPUTot=2 RealMemory=10 State={state} Partitions=a\n");
        let nodes = probes::parse_slurm_nodes(&text).unwrap();
        assert!(nodes["n"].usable, "{state} must be usable");
    }
}

#[test]
fn parse_slurm_cr_cpu_memory_and_gpu_gres_variants() {
    // Real-shaped CR_CPU output: AllocMem=0, no mem in AllocTRES, CPUAlloc>0,
    // FreeMem well below RealMemory. Free memory must be FreeMem, not
    // RealMemory - 0.
    let cr_cpu = "\
NodeName=fr01 CPUTot=64 CPUAlloc=32 RealMemory=515000 AllocMem=0 FreeMem=33364 State=MIXED Partitions=fr Gres=gpu:quadro:4(S:0-1) CfgTRES=cpu=64,mem=515000M AllocTRES=cpu=32,node=1,billing=32
NodeName=fr02 CPUTot=64 CPUAlloc=0 RealMemory=515000 AllocMem=0 FreeMem=511000 State=IDLE Partitions=fr Gres=(null) CfgTRES=cpu=64,mem=515000M
NodeName=fr03 CPUTot=64 CPUAlloc=8 RealMemory=515000 AllocMem=0 State=MIXED Partitions=fr Gres=(null) CfgTRES=cpu=64,mem=515000M
NodeName=fr04 CPUTot=16 CPUAlloc=0 RealMemory=32000 AllocMem=0 State=IDLE Partitions=fr Gres=(null) CfgTRES=cpu=16,mem=32000M
";
    let nodes = probes::parse_slurm_nodes(cr_cpu).unwrap();
    let fr01 = &nodes["fr01"];
    assert_eq!(fr01.free_memory_mb(), Some(33364));
    assert_eq!(fr01.gpus_total, Some(4), "Gres suffix (S:0-1) stripped");
    assert_eq!(fr01.gpus_allocated, Some(0));
    assert_eq!(nodes["fr02"].free_memory_mb(), Some(511000));
    assert_eq!(
        nodes["fr03"].free_memory_mb(),
        None,
        "allocated CR_CPU node without FreeMem stays unknown rather than claiming all free"
    );
    assert_eq!(
        nodes["fr04"].free_memory_mb(),
        Some(32000),
        "idle node without FreeMem/AllocTRES uses zero allocation"
    );

    // Typed gres/gpu:<model> TRES keys are summed.
    let typed = "\
NodeName=g1 CPUTot=16 CPUAlloc=8 RealMemory=64000 AllocMem=4000 State=MIXED Partitions=gpu Gres=(null) CfgTRES=cpu=16,mem=64000M,gres/gpu:tesla=2,gres/gpu:a100=4 AllocTRES=cpu=8,mem=4000M,gres/gpu:tesla=1,gres/gpu:a100=2
";
    let parsed = probes::parse_slurm_nodes(typed).unwrap();
    assert_eq!(parsed["g1"].gpus_total, Some(6));
    assert_eq!(parsed["g1"].gpus_allocated, Some(3));
    assert_eq!(parsed["g1"].free_gpus(), Some(3));
    assert_eq!(parsed["g1"].free_memory_mb(), Some(60000));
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
fn parse_pbsnodes_torque_real_shape_and_flavor() {
    // Real-shaped TORQUE/torque pbsnodes output (reviewer's csu-bioinfo
    // slurm-torque sample): np/ntype/gpus plus a compound status line with
    // memory in kb and a top-level jobs slot list.
    let torque = "\
tq01
    state = mixed
    np = 128
    ntype = cluster
    status = rectime=1700000000,varattr=,jobs=2,state=free,size=104857600kb,availmem=52428800kb,totmem=104857600kb,ncpus=128,physmem=104857600kb,loadave=0.00,netload=0,
    jobs = 0-2/18.headnode, 5/19.headnode
    gpus = 4
    Mom = tq01
tq02
    state = free
    np = 64
    ntype = cluster
    status = rectime=1700000000,ncpus=64,totmem=52428800kb,availmem=52428800kb
    gres = gpu:tesla:2
    Mom = tq02
tq03
    state = busy
    np = 8
    ntype = cluster
    status = rectime=1700000000,ncpus=8,totmem=10485760kb,availmem=5242880kb
    jobs = 0/77.sdb
    Mom = tq03
";
    assert_eq!(probes::detect_pbsnodes_flavor(torque), PbsFlavor::Torque);
    let pool = vec!["cpu".to_string()];
    let nodes = probes::parse_pbsnodes_nodes(torque, &pool).unwrap();
    assert_eq!(nodes.len(), 3);

    let n1 = &nodes["tq01"];
    assert!(n1.usable, "TORQUE mixed is usable");
    assert!(n1.unrestricted_partitions, "no queue → any pool partition");
    assert_eq!(n1.cpus_total, 128);
    assert_eq!(n1.cpus_allocated, Some(4), "slot range 0-2 plus slot 5");
    assert_eq!(n1.free_cpus(), Some(124));
    assert_eq!(n1.mem_total_mb, 102_400);
    assert_eq!(n1.mem_allocated_mb, Some(51_200));
    assert_eq!(n1.free_memory_mb(), Some(51_200));
    assert_eq!(n1.gpus_total, Some(4));
    assert_eq!(
        n1.gpus_allocated, None,
        "TORQUE gpus= gives total but no allocation field"
    );
    assert_eq!(n1.free_gpus(), None, "unknown GPU free fails closed");

    let n2 = &nodes["tq02"];
    assert!(n2.usable);
    assert_eq!(n2.cpus_total, 64);
    assert_eq!(n2.cpus_allocated, Some(0), "no jobs + free state");
    assert_eq!(n2.gpus_total, Some(2), "gres gpu:<model>:<count>");
    assert_eq!(n2.mem_total_mb, 51_200);
    assert_eq!(n2.free_memory_mb(), Some(51_200));

    let n3 = &nodes["tq03"];
    assert!(n3.usable);
    assert_eq!(n3.cpus_allocated, Some(1));
    assert_eq!(n3.free_memory_mb(), Some(5_120));

    // Usable state set accepts TORQUE mixed/job-shared/job-sharing; rejects
    // administratively unavailable or unknown states.
    for state in [
        "free",
        "busy",
        "mixed",
        "job-exclusive",
        "job-shared",
        "job-sharing",
        "time-shared",
        "free,busy",
    ] {
        let sample = format!(
            "n\n    state = {state}\n    np = 4\n    status = rectime=1,ncpus=4,totmem=1048576kb,availmem=1048576kb\n"
        );
        let parsed = probes::parse_pbsnodes_nodes(&sample, &pool).unwrap();
        assert!(parsed["n"].usable, "{state} must be usable");
    }
    for state in [
        "down",
        "offline",
        "stale",
        "unknown",
        "state-unknown",
        "provisioning",
        "free,offline",
        "mixed,down",
    ] {
        let sample = format!(
            "n\n    state = {state}\n    np = 4\n    status = rectime=1,ncpus=4,totmem=1048576kb,availmem=1048576kb\n"
        );
        let parsed = probes::parse_pbsnodes_nodes(&sample, &pool).unwrap();
        assert!(!parsed["n"].usable, "{state} must be unusable");
    }

    // Torque node without jobs and not free: allocation stays unknown.
    let unknown_jobs = "n\n    state = mixed\n    np = 8\n    status = rectime=1,ncpus=8,totmem=1048576kb,availmem=524288kb\n";
    let parsed = probes::parse_pbsnodes_nodes(unknown_jobs, &pool).unwrap();
    assert_eq!(parsed["n"].cpus_allocated, None);
    assert_eq!(parsed["n"].mem_allocated_mb, Some(512));

    // PBS Pro detection remains distinct.
    assert_eq!(
        probes::detect_pbsnodes_flavor(PBS_SAMPLE),
        PbsFlavor::PbsPro
    );
    assert_eq!(
        probes::detect_pbsnodes_flavor(r#"{"nodes": {}}"#),
        PbsFlavor::PbsPro
    );
}

#[test]
fn parse_torque_jobs_formats_and_busy_capacity() {
    let sample = "\
n1
    state = busy
    np = 4
    ntype = cluster
    status = rectime=1,ncpus=4,totmem=1048576kb,availmem=1048576kb
    jobs = 110298.hpc-head01/0, 110298.hpc-head01/1
n2
    state = busy
    np = 8
    ntype = cluster
    status = rectime=1,ncpus=8,totmem=1048576kb,availmem=1048576kb
    jobs = 113.torque-devtest-01
n3
    state = mixed
    np = 8
    ntype = cluster
    status = rectime=1,ncpus=8,totmem=1048576kb,availmem=1048576kb
    jobs = 0/77.sdb, 1/77.sdb, 2-3/18.headnode, 5/19.headnode
n4
    state = mixed
    np = 8
    ntype = cluster
    status = rectime=1,ncpus=8,totmem=1048576kb,availmem=1048576kb
    jobs = 110298.hpc-head01/0, 110298.hpc-head01/1, 113.torque-devtest-01
n5
    state = mixed
    np = 8
    ntype = cluster
    status = rectime=1,ncpus=8,totmem=1048576kb,availmem=1048576kb
    jobs = 0/1.job, 0/1.job, 1/1.job
n6
    state = mixed
    np = 8
    ntype = cluster
    status = rectime=1,ncpus=8,totmem=1048576kb,availmem=1048576kb
    jobs = bogus/not-a-slot
n7
    state = free
    np = 16
    ntype = cluster
    status = rectime=1,ncpus=16,totmem=1048576kb,availmem=1048576kb
    jobs = 113.torque-devtest-01
    available_cores = 8
n8
    state = busy
    np = 16
    ntype = cluster
    status = rectime=1,ncpus=16,totmem=1048576kb,availmem=1048576kb
    jobs = 113.torque-devtest-01
    available_threads = 4
n9
    state = job-exclusive
    np = 16
    ntype = cluster
    status = rectime=1,ncpus=16,totmem=1048576kb,availmem=1048576kb
    jobs = 113.torque-devtest-01
n10
    state = job-exclusive
    np = 16
    ntype = cluster
    status = rectime=1,ncpus=16,totmem=1048576kb,availmem=1048576kb
    jobs = 113.torque-devtest-01
    available_cores = 0
n11
    state = mixed
    np = 8
    ntype = cluster
    status = rectime=1,ncpus=8,totmem=1048576kb,availmem=1048576kb
    jobs = garbage
";
    let pool = vec!["cpu".to_string()];
    let nodes = probes::parse_pbsnodes_nodes(sample, &pool).unwrap();
    assert_eq!(nodes["n1"].cpus_allocated, Some(2), "jobid/slot entries");
    assert_eq!(nodes["n1"].free_cpus(), Some(2));
    assert!(nodes["n1"].usable, "busy node remains usable");
    assert_eq!(
        nodes["n2"].cpus_allocated, None,
        "standalone jobid without NUMA capacity fails closed"
    );
    assert_eq!(nodes["n2"].free_cpus(), None);
    assert_eq!(
        nodes["n3"].cpus_allocated,
        Some(5),
        "slot/jobid mixed with ranges: 2 + 2 + 1"
    );
    assert_eq!(
        nodes["n4"].cpus_allocated, None,
        "slot entries plus a standalone jobid have unknown CPU allocation"
    );
    assert_eq!(
        nodes["n5"].cpus_allocated,
        Some(2),
        "duplicate slots are deduplicated: {{0,1}}"
    );
    assert_eq!(
        nodes["n6"].cpus_allocated, None,
        "malformed jobs value stays unknown"
    );
    assert_eq!(
        nodes["n7"].cpus_allocated,
        Some(8),
        "NUMA available_cores=8 on np=16 means 8 allocated"
    );
    assert_eq!(nodes["n7"].free_cpus(), Some(8));
    assert_eq!(
        nodes["n8"].cpus_allocated,
        Some(12),
        "NUMA available_threads=4 on np=16 means 12 allocated"
    );
    assert_eq!(nodes["n8"].free_cpus(), Some(4));
    assert_eq!(
        nodes["n9"].cpus_allocated, None,
        "job-exclusive standalone job without NUMA capacity stays unknown"
    );
    assert_eq!(
        nodes["n10"].cpus_allocated,
        Some(16),
        "job-exclusive with available_cores=0 is fully allocated"
    );
    assert_eq!(nodes["n10"].free_cpus(), Some(0));
    assert_eq!(
        nodes["n11"].cpus_allocated, None,
        "garbage standalone token stays unknown"
    );

    // A busy node with 2 free of 4 CPUs still accepts a 2-CPU rule and
    // rejects a 3-CPU request.
    let policy = validated_with_fallback(&["cpu"], "first-fit", "fail");
    let only_n1 = snapshot(vec![nodes["n1"].clone()]);
    let fits = rule_with("fits", 2, Some("1G"), None, None);
    let decision = decide_placement(
        &policy,
        "fits",
        &fits,
        None,
        None,
        1,
        Ok(&only_n1),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(decision.node, "n1");
    let too_big = rule_with("too_big", 3, Some("1G"), None, None);
    let err = decide_placement(
        &policy,
        "too_big",
        &too_big,
        None,
        None,
        1,
        Ok(&only_n1),
        &mut PlacementState::default(),
    )
    .unwrap_err();
    assert!(err.contains("no usable eligible node"), "{err}");

    // Standalone-unknown and job-exclusive nodes never satisfy CPU rules.
    for node_name in ["n2", "n9", "n10"] {
        let only = snapshot(vec![nodes[node_name].clone()]);
        let err = decide_placement(
            &policy,
            "one",
            &rule_with("one", 1, Some("1G"), None, None),
            None,
            None,
            1,
            Ok(&only),
            &mut PlacementState::default(),
        )
        .unwrap_err();
        assert!(
            err.contains("no usable eligible node"),
            "{node_name}: {err}"
        );
    }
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
fn parse_qhost_real_decimals_queue_states_and_availability_only_gpus() {
    let sample = "\
HOSTNAME                ARCH         NCPU  NSOCK LOAD_AVG MEMTOT MEMUSE SWAPTO SWAPUS
------------------------------------------------------------------------------------------
nodeA                   lx-amd64       72      2    0.50  515.0G  100.0G      -      -
   standard.q           BP          0/5/67
   gpu.q                B           0/0/4
   hc:gpu=2.000000
    hc:slots=72.000000
   hc:mem_free=415.0G
nodeB                   lx-amd64       16      1    0.00   62.8G    1.0G      -      -
   disabled.q           BP          0/1/15      d
   suspended.q          BP          0/0/16      s
   alarm.q              BP          0/0/16      a
   unknown.q            BP          0/0/16      u
   error.q              BP          0/0/16      E
   normal.q             BP          0/2/14      -
   all.q                BIP         0/0/16      S
";
    let sample_nodes = probes::parse_qhost_nodes(sample).unwrap();
    let a = &sample_nodes["nodeA"];
    assert!(a.usable);
    assert_eq!(a.cpus_total, 72);
    assert_eq!(a.cpus_allocated, Some(5));
    assert_eq!(a.free_cpus(), Some(67));
    assert_eq!(a.partitions.len(), 2);
    assert!(a.partitions.contains("standard.q") && a.partitions.contains("gpu.q"));
    // Decimal GPU value without `-st`: availability only. No fabricated
    // total/allocation (least-allocated sees unknown), but GPU requests work.
    assert_eq!(a.gpus_total, None);
    assert_eq!(a.gpus_allocated, None);
    assert_eq!(a.gpus_free_observed, Some(2));
    assert_eq!(a.free_gpus(), Some(2));
    assert!(a.has_gpus());

    let b = &sample_nodes["nodeB"];
    assert_eq!(
        b.partitions,
        ["normal.q".to_string()].into_iter().collect(),
        "disabled/suspended/alarm/unknown/error/subordinate queues excluded"
    );
    assert_eq!(
        b.cpus_allocated,
        Some(3),
        "used slots still count even when their queue is disabled"
    );

    // `-st` total/available decimals: total 4, allocated 2, free 2.
    let with_totals = "\
HOSTNAME ARCH NCPU MEMTOT MEMUSE
--------------------------------
nodeC lx-amd64 32 100G 1G
   gpu.q B 0/2/30
   hc:gpu=2.000000/4.000000
   hc:slots=30.000000/32.000000
";
    let nodes = probes::parse_qhost_nodes(with_totals).unwrap();
    let c = &nodes["nodeC"];
    assert_eq!(c.gpus_total, Some(4));
    assert_eq!(c.gpus_allocated, Some(2));
    assert_eq!(c.free_gpus(), Some(2));

    // Fractional GPU counts are rejected (unknown), never rounded: 0.5 is
    // not 1 GPU and 2.5 is not 3.
    for value in ["0.500000", "2.500000/4.000000", "2.000000/4.500000"] {
        let frac = format!(
            "HOSTNAME ARCH NCPU MEMTOT MEMUSE\n----------------------------\nnodeF lx-amd64 8 10G 1G\n   gpu.q B 0/0/7\n   hc:gpu={value}\n"
        );
        let parsed = probes::parse_qhost_nodes(&frac).unwrap();
        let f = &parsed["nodeF"];
        assert_eq!(f.gpus_total, None, "{value}");
        assert_eq!(f.gpus_allocated, None, "{value}");
        assert_eq!(f.gpus_free_observed, None, "{value}");
        assert!(!f.has_gpus(), "{value}");
    }

    // GPU placement works on real decimal availability-only output, and a
    // fresh probe showing the GPU consumed reduces (not double-counts) the
    // prior reservation.
    let policy = validated_with_fallback(&["gpu.q"], "first-fit", "fail");
    let gpu_rule = rule_with("train", 1, Some("1G"), Some(1), None);
    let mut state = PlacementState::default();
    let decision = decide_placement(
        &policy,
        "train",
        &gpu_rule,
        None,
        None,
        1,
        Ok(&sample_nodes),
        &mut state,
    )
    .unwrap();
    assert_eq!(decision.node, "nodeA");
    let mut one_free = sample_nodes.clone();
    one_free.get_mut("nodeA").unwrap().gpus_free_observed = Some(1);
    assert_eq!(
        state.reserved_on_node(&one_free["nodeA"]).gpus,
        0,
        "fresh qhost availability=1 already reflects the first GPU job"
    );
    let second_rule = rule_with("train2", 1, Some("1G"), Some(1), None);
    let second = decide_placement(
        &policy,
        "train2",
        &second_rule,
        None,
        None,
        1,
        Ok(&one_free),
        &mut state,
    )
    .expect("second GPU must fit the one remaining reported GPU");
    assert_eq!(second.node, "nodeA");
    // With the second job only reserved (still availability=1), a third GPU
    // request must fail closed rather than overcommit.
    let third_rule = rule_with("train3", 1, Some("1G"), Some(1), None);
    let err = decide_placement(
        &policy,
        "train3",
        &third_rule,
        None,
        None,
        1,
        Ok(&one_free),
        &mut state,
    )
    .unwrap_err();
    assert!(err.contains("no usable eligible node"), "{err}");
}

#[test]
fn parse_qhost_duplicate_host_reports_host_name() {
    let dup = "\
HOSTNAME ARCH NCPU MEMTOT MEMUSE
--------------------------------
nodeA lx-amd64 4 10G 1G
nodeA lx-amd64 4 10G 1G
";
    let err = probes::parse_qhost_nodes(dup).unwrap_err();
    assert!(
        err.contains("duplicate host 'nodeA'"),
        "must name the host, not a line number: {err}"
    );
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

    // HOSTS naming an unknown host/group is conservatively unresolved for
    // that queue only — it never fails the whole probe and never routes.
    let mut unknown_host = BTreeMap::new();
    unknown_host.insert(
        "gpu".to_string(),
        "QUEUE: gpu\n  HOSTS: ghost99\n".to_string(),
    );
    let parsed = probes::parse_lsf_nodes(&lsf_input(BHOSTS, LSHOSTS, LSLOAD, None, &unknown_host))
        .expect("unknown host group must not fail the whole probe");
    for node in parsed.values() {
        assert!(
            node.partitions.is_empty(),
            "unresolved queue must not be routed"
        );
        assert!(node.unresolved_partitions.contains("gpu"));
    }
    assert!(
        validate_snapshot_coverage(&parsed, &["gpu".to_string()]).is_ok(),
        "an unresolved queue keeps snapshot coverage from rejecting other usable queues"
    );

    assert!(probes::parse_lsf_nodes(&lsf_input("", LSHOSTS, LSLOAD, None, &queues)).is_err());
    assert!(
        probes::parse_lsf_nodes(&lsf_input("garbage\n", LSHOSTS, LSLOAD, None, &queues)).is_err()
    );
}

#[test]
fn parse_lsf_bqueues_host_groups_none_and_spaced_section_terminators() {
    // Real bqueues forms: host groups with `+N`, `HOSTS: none`, and a next
    // section key with spaces before the colon (`RERUNNABLE : yes`).
    let mut queues = BTreeMap::new();
    queues.insert(
        "cpu".to_string(),
        "QUEUE: cpu\n  HOSTS: hostA\n  RERUNNABLE : yes\n  NOTE: hostB\n".to_string(),
    );
    queues.insert(
        "gpu".to_string(),
        "QUEUE: gpu\n  HOSTS: monkey_ib+10 interconnect_ib+8\n  RERUNNABLE : yes\n".to_string(),
    );
    queues.insert(
        "empty".to_string(),
        "QUEUE: empty\n  HOSTS: none\n  RERUNNABLE : yes\n".to_string(),
    );
    queues.insert(
        "all_remote".to_string(),
        "QUEUE: all_remote\n  HOSTS: all allremote\n  RERUNNABLE : yes\n".to_string(),
    );
    queues.insert(
        "all_local".to_string(),
        "QUEUE: all_local\n  HOSTS: alllocal\n  RERUNNABLE : yes\n".to_string(),
    );
    let nodes = probes::parse_lsf_nodes(&lsf_input(BHOSTS, LSHOSTS, LSLOAD, None, &queues))
        .expect("host groups, none, and spaced keys must parse");
    assert_eq!(
        nodes["hostA"].partitions,
        [
            "all_local".to_string(),
            "all_remote".to_string(),
            "cpu".to_string(),
        ]
        .into_iter()
        .collect(),
        "RERUNNABLE : yes terminates HOSTS; NOTE content is not part of the list"
    );
    assert_eq!(
        nodes["hostB"].partitions,
        ["all_local".to_string(), "all_remote".to_string()]
            .into_iter()
            .collect(),
        "allremote/alllocal conservatively expand to every cluster host"
    );
    for node in nodes.values() {
        assert!(node.unresolved_partitions.contains("gpu"));
        assert!(node.unresolved_partitions.contains("empty"));
        assert!(!node.partitions.contains("gpu"));
        assert!(!node.partitions.contains("empty"));
    }
    // The known `cpu` queue remains usable alongside the unresolved queues.
    assert!(nodes["hostA"].in_partition("cpu"));
    assert!(
        validate_snapshot_coverage(
            &nodes,
            &[
                "cpu".to_string(),
                "gpu".to_string(),
                "empty".to_string(),
                "all_remote".to_string(),
                "all_local".to_string(),
            ]
        )
        .is_ok()
    );
    // Placement never routes to unresolved queues even though coverage passed.
    let rule = rule_with("r", 1, Some("1G"), None, None);
    let err = decide_placement(
        &validated_with_fallback(&["gpu"], "first-fit", "fail"),
        "r",
        &rule,
        None,
        None,
        1,
        Ok(&nodes),
        &mut PlacementState::default(),
    )
    .unwrap_err();
    assert!(err.contains("no usable eligible node"), "{err}");
    // `allremote`/`alllocal` queues route to both hosts.
    for partition in ["all_remote", "all_local"] {
        let decision = decide_placement(
            &validated(&[partition], "first-fit", ClusterBackend::Lsf),
            "r",
            &rule,
            None,
            None,
            1,
            Ok(&nodes),
            &mut PlacementState::default(),
        )
        .unwrap();
        assert_eq!(decision.partition, partition);
        assert_eq!(decision.node, "hostA");
    }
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
fn reservations_reconcile_with_fresh_snapshot_allocations() {
    // Reviewer repro: 8-CPU node, fallback=fail. r1 (5 CPU) is reserved;
    // the next fresh probe already reports CPUAlloc=5 / free=3; r2 (3 CPU)
    // must fit on the same node without double-counting r1.
    let policy = validated_with_fallback(&["p"], "first-fit", "fail");
    let first_rule = rule_with("r1", 5, Some("1G"), None, None);
    let mut state = PlacementState::default();
    let before = snapshot(vec![node("nodeA", &["p"], 8, 0, 100_000, 0, None)]);
    let r1 = decide_placement(
        &policy,
        "r1",
        &first_rule,
        None,
        None,
        1,
        Ok(&before),
        &mut state,
    )
    .unwrap();
    assert_eq!(r1.node, "nodeA");
    assert_eq!(
        state.reserved_on_node(&before["nodeA"]).cpus,
        5,
        "snapshot still shows the allocation unreflected, so full reservation counts"
    );

    let fresh = snapshot(vec![node("nodeA", &["p"], 8, 5, 100_000, 0, None)]);
    assert_eq!(
        state.reserved_on_node(&fresh["nodeA"]).cpus,
        0,
        "fresh CPUAlloc=5 already reflects r1's reservation"
    );
    let second_rule = rule_with("r2", 3, Some("1G"), None, None);
    let r2 = decide_placement(
        &policy,
        "r2",
        &second_rule,
        None,
        None,
        1,
        Ok(&fresh),
        &mut state,
    )
    .expect("r2 must fit the remaining 3 free CPUs");
    assert_eq!(r2.node, "nodeA");
    assert_eq!(
        state.reserved_on_node(&fresh["nodeA"]).cpus,
        3,
        "only r2's not-yet-reflected 3 CPUs remain reserved"
    );
    let third_rule = rule_with("r3", 1, Some("1G"), None, None);
    let err = decide_placement(
        &policy,
        "r3",
        &third_rule,
        None,
        None,
        1,
        Ok(&fresh),
        &mut state,
    )
    .unwrap_err();
    assert!(err.contains("no usable eligible node"), "{err}");
}

#[test]
fn partial_external_allocation_does_not_credit_pending_reservation() {
    // Reviewer repro R3: 8-CPU node, fallback=fail. r1 reserves 5 CPUs
    // (baseline 0, pending); another user's 4-CPU job starts (CPUAlloc=4).
    // The delta 4 is smaller than r1's reservation, so it must not be
    // partially credited to r1: only 4 CPUs are free while r1 still needs 5,
    // so r2 (3 CPU) must fail closed.
    let policy = validated_with_fallback(&["p"], "first-fit", "fail");
    let first_rule = rule_with("r1", 5, Some("1G"), None, None);
    let mut state = PlacementState::default();
    let before = snapshot(vec![node("nodeA", &["p"], 8, 0, 100_000, 0, None)]);
    let r1 = decide_placement(
        &policy,
        "r1",
        &first_rule,
        None,
        None,
        1,
        Ok(&before),
        &mut state,
    )
    .unwrap();
    assert_eq!(r1.node, "nodeA");

    let external = snapshot(vec![node("nodeA", &["p"], 8, 4, 100_000, 0, None)]);
    assert_eq!(
        state.reserved_on_node(&external["nodeA"]).cpus,
        5,
        "a partial external delta must not partially consume r1's reservation"
    );
    let second_rule = rule_with("r2", 3, Some("1G"), None, None);
    let err = decide_placement(
        &policy,
        "r2",
        &second_rule,
        None,
        None,
        1,
        Ok(&external),
        &mut state,
    )
    .unwrap_err();
    assert!(err.contains("no usable eligible node"), "{err}");
}

#[test]
fn array_chunk_reservation_is_refcounted_per_settling_element() {
    let request = PlacementRequest {
        cpus: 2,
        memory_mb: Some(1024),
        gpus: 1,
    };
    let mut state = PlacementState::default();
    let id = state.reserve("nodeA", "p", "arr", &request, 4);
    assert_eq!(state.reserved_on("nodeA").cpus, 8);
    assert_eq!(state.reserved_on("nodeA").memory_mb, 4096);
    assert_eq!(state.reserved_on("nodeA").gpus, 4);
    for expected_cpus in [6u64, 4, 2] {
        assert!(state.release(id));
        assert_eq!(state.reserved_on("nodeA").cpus, expected_cpus);
        assert_eq!(
            state.len(),
            1,
            "chunk reservation survives remaining elements"
        );
    }
    assert!(state.release(id));
    assert!(
        state.is_empty(),
        "reservation released after the last element"
    );
    assert!(!state.release(id), "release is idempotent");

    // A submission failure releases the whole remaining chunk at once.
    let id = state.reserve("nodeA", "p", "failed-arr", &request, 3);
    assert!(state.release_all(id));
    assert!(state.is_empty());
    assert!(!state.release_all(id));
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

    // fallback=scheduler with rule-partition narrowing hands only the
    // narrowed effective pool to the scheduler.
    let narrowed_rule = rule_with("r", 1, Some("1G"), None, Some("gpu"));
    let narrowed = decide_placement(
        &scheduler,
        "r",
        &narrowed_rule,
        Some("gpu"),
        Some("cpu"),
        1,
        Err("probe failed".to_string()),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(narrowed.source, SOURCE_FALLBACK_SCHEDULER);
    assert_eq!(narrowed.partition, "gpu");
    assert_eq!(narrowed.node, SCHEDULER_NODE);

    // respect_rule_partition=true still validates the FULL configured pool
    // cover: a partial snapshot missing another pool partition falls back
    // rather than silently selecting from the truncated view.
    let narrowed_partial = decide_placement(
        &validated_with_fallback(&["cpu", "gpu"], "first-fit", "profile-partition"),
        "r",
        &narrowed_rule,
        Some("cpu"),
        Some("cpu"),
        1,
        Ok(&partial),
        &mut PlacementState::default(),
    )
    .unwrap();
    assert_eq!(narrowed_partial.source, SOURCE_FALLBACK_PROFILE_PARTITION);
    assert!(
        narrowed_partial
            .fallback_reason
            .as_deref()
            .unwrap()
            .contains("incomplete"),
        "{narrowed_partial:?}"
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
        pinned_node: (source == SOURCE_PLACEMENT && node != SCHEDULER_NODE)
            .then(|| node.to_string()),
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
        placement_override_args_with_flavor(ClusterBackend::Pbs, &pinned, Some(PbsFlavor::Torque)),
        vec!["-q", "gpu", "-l", "nodes=gpu01"]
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
fn pbs_script_aware_overrides_preserve_full_node_resource_spec() {
    let script = "\
#!/bin/bash
#PBS -N train
#PBS -l nodes=1:ppn=8,mem=16384mb,gpu=1,walltime=02:00:00
#PBS -l software=genomics
#PBS -q cpu
set -e
true
";
    let pinned = decision("gpu", "gpu01", SOURCE_PLACEMENT);
    let torque = placement_override_args_for_script(
        ClusterBackend::Pbs,
        &pinned,
        Some(PbsFlavor::Torque),
        Some(script),
    );
    assert_eq!(
        torque,
        vec![
            "-q",
            "gpu",
            "-l",
            "nodes=gpu01:ppn=8,mem=16384mb,gpu=1,walltime=02:00:00,software=genomics",
        ]
    );
    let pbs_pro = placement_override_args_for_script(
        ClusterBackend::Pbs,
        &pinned,
        Some(PbsFlavor::PbsPro),
        Some(script),
    );
    assert_eq!(
        pbs_pro,
        vec![
            "-q",
            "gpu",
            "-l",
            "nodes=1:ppn=8,mem=16384mb,gpu=1,walltime=02:00:00,software=genomics,host=gpu01",
        ]
    );
    // A script with no resource directives keeps the minimal decision-level
    // override so existing bare-script callers are unchanged.
    let minimal = placement_override_args_for_script(
        ClusterBackend::Pbs,
        &pinned,
        Some(PbsFlavor::Torque),
        Some("#!/bin/bash\ntrue\n"),
    );
    assert_eq!(minimal, vec!["-q", "gpu", "-l", "nodes=gpu01"]);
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

#[test]
fn real_node_named_scheduler_is_still_pinned() {
    let snap = snapshot(vec![node("scheduler", &["gpu"], 8, 0, 100_000, 0, None)]);
    let policy = validated(&["gpu"], "first-fit", ClusterBackend::Slurm);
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
    assert_eq!(decision.node, "scheduler");
    assert_eq!(decision.node_pin(), Some("scheduler"));
    assert_eq!(
        placement_override_args(ClusterBackend::Slurm, &decision),
        vec!["--partition=gpu", "--nodelist=scheduler"]
    );
    assert_eq!(
        placement_override_args_with_flavor(
            ClusterBackend::Pbs,
            &decision,
            Some(PbsFlavor::Torque)
        ),
        vec!["-q", "gpu", "-l", "nodes=scheduler"]
    );
    let json = serde_json::to_value(&decision).unwrap();
    assert_eq!(json["node"], "scheduler");
    let restored: PlacementDecision = serde_json::from_value(json).unwrap();
    assert_eq!(
        restored.node_pin(),
        Some("scheduler"),
        "a deserialized placement decision for a real node named scheduler remains pinned"
    );
    let normal: PlacementDecision =
        serde_json::from_value(serde_json::to_value(pinned_decision_for_test()).unwrap()).unwrap();
    assert_eq!(normal.node_pin(), Some("gpu01"));
}

fn pinned_decision_for_test() -> PlacementDecision {
    decision("gpu", "gpu01", SOURCE_PLACEMENT)
}

#[test]
fn unpinned_fallback_keeps_scheduler_node_representation() {
    let unpinned = decision("compute", SCHEDULER_NODE, SOURCE_FALLBACK_PROFILE_PARTITION);
    assert_eq!(unpinned.node_pin(), None);
    assert_eq!(unpinned.label(), "compute");
    let json = serde_json::to_value(&unpinned).unwrap();
    assert_eq!(json["node"], "scheduler");
    assert_eq!(json["source"], "fallback:profile-partition");
    let restored: PlacementDecision = serde_json::from_value(json).unwrap();
    assert_eq!(restored.node_pin(), None);
    assert_eq!(restored.label(), "compute");
}

#[test]
fn validate_partition_name_is_shared_by_placement_and_directives() {
    assert!(validate_partition_name("gpu", "[cluster.placement]").is_ok());
    assert!(validate_partition_name("all.q", "rule 'x'").is_ok());
    for bad in ["", "a b", "cpu,gpu", "-cpu", "cpu\x1b[31m", "cpu\nname"] {
        let err = validate_partition_name(bad, "rule 'align'").unwrap_err();
        assert!(
            err.starts_with("rule 'align'") && err.contains("partition"),
            "{bad:?}: {err}"
        );
    }
    // The placement context still carries the pinned placement wording.
    let err = validate_partition_name("-cpu", "[cluster.placement]").unwrap_err();
    assert!(
        err.contains("[cluster.placement]")
            && err.contains("starts with '-'")
            && err.contains("option injection"),
        "{err}"
    );
    let err = validate_partition_name("cpu,gpu", "[cluster.placement]").unwrap_err();
    assert!(err.contains("contains a comma"), "{err}");
    let err = validate_partition_name("cpu\x1b[31m", "[cluster.placement]").unwrap_err();
    assert!(err.contains("control or ANSI"), "{err}");
}
