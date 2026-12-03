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

    let mut memory_bytes: u64 = 0;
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
            memory_bytes += proc.memory();
            cpu += proc.cpu_usage();
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some((memory_bytes as f64 / 1024.0 / 1024.0, cpu as f64, count))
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
