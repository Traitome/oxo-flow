use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use sysinfo::{ProcessesToUpdate, System};

static SYS: LazyLock<Mutex<Option<System>>> = LazyLock::new(|| Mutex::new(System::new_all().ok()));

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostResources {
    pub cpu_usage_percent: f32,
    pub total_memory_mb: u64,
    pub used_memory_mb: u64,
    pub total_swap_mb: u64,
    pub used_swap_mb: u64,
}

/// Retrieve current host resource metrics.
pub fn get_host_resources() -> HostResources {
    // Recover from a poisoned lock instead of panicking: the System payload is
    // plain metrics data and remains usable after another thread panicked.
    // `System::new_all()` is fallible since sysinfo 0.40 — a `None` payload
    // (init failure) reports zeroed metrics instead of panicking the caller.
    let mut sys_guard = SYS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(sys) = sys_guard.as_mut() else {
        return HostResources {
            cpu_usage_percent: 0.0,
            total_memory_mb: 0,
            used_memory_mb: 0,
            total_swap_mb: 0,
            used_swap_mb: 0,
        };
    };
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    let cpu_usage_percent = sys.global_cpu_usage();
    let total_memory_mb = sys.total_memory() / 1024 / 1024;
    let used_memory_mb = sys.used_memory() / 1024 / 1024;
    let total_swap_mb = sys.total_swap() / 1024 / 1024;
    let used_swap_mb = sys.used_swap() / 1024 / 1024;

    HostResources {
        cpu_usage_percent,
        total_memory_mb,
        used_memory_mb,
        total_swap_mb,
        used_swap_mb,
    }
}

/// Effective memory ceiling in MB used to judge a run's memory usage
/// (issue #1721): the cgroup-aware system limit when it is usable, else the
/// host's physical total (floored at 1 MB so a percentage never divides by
/// zero). Pure so both branches are testable without a cgroup.
pub fn effective_memory_limit_mb(cgroup_limit_mb: u64, host_total_mb: u64) -> u64 {
    if cgroup_limit_mb > 0 {
        cgroup_limit_mb
    } else {
        host_total_mb.max(1)
    }
}

/// Memory ceiling in MB for the current process (cgroup-aware: honours the
/// container's `memory.max` on Linux via
/// [`oxo_flow_core::scheduler::detect_system_limits`]), falling back to the
/// host's physical total when the limit probe reports `0`.
pub fn system_memory_limit_mb() -> u64 {
    let limits = oxo_flow_core::scheduler::detect_system_limits();
    let host_total_mb = get_host_resources().total_memory_mb;
    effective_memory_limit_mb(limits.memory_mb, host_total_mb)
}

/// Parse the `Pss:` line of a `/proc/<pid>/smaps_rollup` dump into MB.
/// Returns `None` when the line is missing, malformed, or negative.
#[cfg(any(target_os = "linux", test))]
fn parse_smaps_rollup_pss_mb(content: &str) -> Option<f64> {
    let line = content
        .lines()
        .find(|line| line.trim_start().starts_with("Pss:"))?;
    let mut parts = line.split_whitespace();
    let _label = parts.next()?;
    let kb: f64 = parts.next()?.parse().ok()?;
    if !kb.is_finite() || kb < 0.0 {
        return None;
    }
    Some(kb / 1024.0)
}

/// Memory attributed to one process: on Linux the proportional set size
/// (PSS) from `/proc/<pid>/smaps_rollup` — shared pages are divided between
/// the processes mapping them, so summing a 16-process tree no longer
/// double-counts shared libraries/interpreter frames (issue #1721). Falls
/// back to the sysinfo RSS when the file is unreadable (permissions,
/// process gone, restricted /proc). Other platforms use sysinfo RSS.
#[cfg(target_os = "linux")]
fn process_tree_process_mb(pid: u32, fallback_rss_bytes: u64) -> f64 {
    std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup"))
        .ok()
        .and_then(|content| parse_smaps_rollup_pss_mb(&content))
        .unwrap_or(fallback_rss_bytes as f64 / 1024.0 / 1024.0)
}

#[cfg(not(target_os = "linux"))]
fn process_tree_process_mb(_pid: u32, fallback_rss_bytes: u64) -> f64 {
    fallback_rss_bytes as f64 / 1024.0 / 1024.0
}

/// Walk `path` up to its nearest existing ancestor (relative paths anchor to
/// cwd first), falling back to `/`.
fn nearest_existing_ancestor(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let mut cur = abs.as_path();
    while !cur.exists() {
        match cur.parent() {
            Some(parent) if parent != cur => cur = parent,
            _ => return PathBuf::from("/"),
        }
    }
    cur.to_path_buf()
}

/// Disk utilization percentage (`0.0..=100.0`) for the volume containing `path`
/// (measuring its nearest existing ancestor via a single-path `statvfs` call so
/// unrelated or stalled mounts are never touched). Returns `0.0` when the
/// measurement is unavailable or reports zero total capacity.
pub fn disk_used_percent(path: &Path) -> f64 {
    let target = nearest_existing_ancestor(path);
    let (Some(total_mb), Some(avail_mb)) = (
        oxo_flow_core::scheduler::check_total_disk_mb(&target),
        oxo_flow_core::scheduler::check_available_disk_mb(&target),
    ) else {
        return 0.0;
    };
    if total_mb == 0 {
        return 0.0;
    }
    let used_mb = total_mb.saturating_sub(avail_mb);
    let pct = ((used_mb as f64 / total_mb as f64) * 100.0 * 10.0).round() / 10.0;
    if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Aggregate memory/cpu/process-count of a process tree rooted at
/// `root_pid` (issue #82 P1-2: per-run resource sampling). Walks
/// parent→child links in one sysinfo refresh.
///
/// Memory is the proportional set size (PSS) sum on Linux — shared pages
/// counted once, split across the processes that map them — falling back to
/// RSS per process when `/proc/<pid>/smaps_rollup` is unreadable, and to
/// sysinfo RSS on non-Linux hosts (issue #1721).
///
/// Returns `(memory_mb, cpu_pct, process_count)`.
pub fn process_tree_usage(root_pid: u32) -> Option<(f64, f64, usize)> {
    let mut guard = SYS.lock().ok()?;
    let sys = guard.as_mut()?;
    sys.refresh_processes(ProcessesToUpdate::All, true);

    // parent map: pid -> parent pid
    let parents: HashMap<sysinfo::Pid, sysinfo::Pid> = sys
        .processes()
        .iter()
        .filter_map(|(pid, p)| p.parent().map(|parent| (*pid, parent)))
        .collect();

    let mut memory_mb: f64 = 0.0;
    let mut cpu: f32 = 0.0;
    let mut count = 0;
    let mut seen: HashSet<sysinfo::Pid> = HashSet::new();
    let mut frontier: Vec<sysinfo::Pid> = vec![sysinfo::Pid::from_u32(root_pid)];
    while let Some(pid) = frontier.pop() {
        if !seen.insert(pid) {
            continue;
        }
        for (child, parent) in &parents {
            if *parent == pid {
                frontier.push(*child);
            }
        }
        if let Some(proc) = sys.process(pid) {
            memory_mb += process_tree_process_mb(pid.as_u32(), proc.memory());
            cpu += proc.cpu_usage();
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some((memory_mb, cpu as f64, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_resources_returns_valid_values() {
        let resources = get_host_resources();
        assert!(resources.cpu_usage_percent >= 0.0);
        assert!(resources.cpu_usage_percent <= 100.0);
        assert!(resources.total_memory_mb > 0);
        assert!(resources.used_memory_mb <= resources.total_memory_mb);
    }

    #[test]
    fn host_resources_serialization() {
        let resources = get_host_resources();
        let json = serde_json::to_string(&resources).unwrap();
        assert!(json.contains("cpu_usage_percent"));
        assert!(json.contains("total_memory_mb"));
        let parsed: HostResources = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.total_memory_mb, resources.total_memory_mb);
    }

    #[test]
    fn effective_memory_limit_prefers_cgroup_and_falls_back_to_host() {
        assert_eq!(effective_memory_limit_mb(2048, 4096), 2048);
        assert_eq!(effective_memory_limit_mb(0, 4096), 4096);
        // Unknown host total floors at 1 MB so percentages never divide by 0.
        assert_eq!(effective_memory_limit_mb(0, 0), 1);
        assert!(system_memory_limit_mb() > 0);
    }

    #[cfg(any(target_os = "linux", test))]
    #[test]
    fn smaps_rollup_pss_parser_reads_kb_and_rejects_malformed() {
        let sample = "00400000-00401000 r--p 00000000 08:01 123 /bin/foo\n\
                      Rss:   1234 kB\n\
                      Pss:    512 kB\n\
                      Pss_Dirty: 0 kB\n";
        let pss = parse_smaps_rollup_pss_mb(sample).expect("Pss line must parse");
        assert!((pss - 0.5).abs() < 1e-9, "512 kB = 0.5 MB, got {pss}");
        assert_eq!(parse_smaps_rollup_pss_mb("Rss: 100 kB\n"), None);
        assert_eq!(parse_smaps_rollup_pss_mb("Pss: notanumber kB\n"), None);
        assert_eq!(parse_smaps_rollup_pss_mb("Pss: -5 kB\n"), None);
        assert_eq!(parse_smaps_rollup_pss_mb(""), None);
    }

    #[test]
    fn disk_used_percent_reports_valid_range() {
        let pct = disk_used_percent(Path::new("/"));
        assert!(
            (0.0..=100.0).contains(&pct),
            "disk_used_percent must be in 0..=100, got {pct}"
        );
        // Non-existent nested path walks up to its nearest existing ancestor.
        let nested = disk_used_percent(Path::new("/tmp/oxo-flow-nonexistent-audit-path/sub/dir"));
        assert!(
            (0.0..=100.0).contains(&nested),
            "non-existent nested path must stay in 0..=100, got {nested}"
        );
    }
}
