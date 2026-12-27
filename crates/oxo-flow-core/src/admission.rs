//! Shared run-admission helpers: job-width suggestion, the effective thread
//! ceiling, and `[resource_budget]` clamping.
//!
//! The CLI (`run -j 0`, `--dry-run` preview) and the web quota admission
//! both derive the effective concurrency from these functions, so the two
//! surfaces cannot disagree on the width a run is actually admitted at.
//! Everything here is pure and side-effect free — user-facing notices stay
//! in the CLI wrapper.

use crate::config::WorkflowConfig;

/// Suggest a `-j` (max concurrent jobs) value for the workflow on this
/// machine, evaluated **per parallel group** (issue #361).
///
/// For every wave: the wider of (wave width) and (cores ÷ heaviest rule in
/// that wave) is the number of jobs that wave can sustain. The suggestion
/// is the maximum across waves, so a light wide wave is never starved by
/// an unrelated heavy wave elsewhere in the DAG — the old global
/// `cores / max_threads_per_rule` formula measured 1.7–3.7× makespan loss
/// on mixed DAGs. The engine's resource pool already enforces declared
/// threads, so a generous suggestion is safe: this is a performance hint,
/// not an oversubscription gate.
#[must_use]
pub fn suggest_jobs(config: &WorkflowConfig, groups: &[Vec<String>], system_threads: u32) -> u32 {
    let system_threads = system_threads.max(1);
    let wave_capacity = |names: &[String]| -> u32 {
        let max_threads = names
            .iter()
            .filter_map(|n| config.get_rule(n))
            .map(|r| r.effective_threads())
            .max()
            .unwrap_or(1)
            .max(1);
        (system_threads / max_threads)
            .min(names.len() as u32)
            .max(1)
    };
    groups
        .iter()
        .map(|g| wave_capacity(g))
        .max()
        .unwrap_or(1)
        .clamp(1, system_threads)
}

/// Effective thread ceiling for a LOCAL run: host-detected threads bounded
/// by `[resource_budget] max_threads` and, when supplied, the `--max-threads`
/// request (`0` = auto/unset). This is the same ceiling `dry-run` previews
/// (issue #1080), factored out so `-j 0` auto (issue #1562) cannot propose
/// more concurrency than the run is actually allowed to use.
#[must_use]
pub fn effective_thread_ceiling(config: &WorkflowConfig, cli_max_threads: u32) -> u32 {
    let detected = crate::executor::process::detect_system_threads();
    let budget_cap = config
        .resource_budget
        .as_ref()
        .and_then(|budget| budget.max_threads);
    let ceiling = budget_cap.map_or(detected, |cap| detected.min(cap));
    let ceiling = if cli_max_threads > 0 {
        ceiling.min(cli_max_threads)
    } else {
        ceiling
    };
    ceiling.max(1)
}

/// Resolve the requested `-j` value. `0` is the "auto" sentinel (issue
/// #1562): it becomes the per-wave parallel width from [`suggest_jobs`],
/// bounded by `system_threads`. Any other value is honored verbatim. The
/// caller is responsible for the `>= 1` clamp.
#[must_use]
pub fn resolve_jobs(
    requested: usize,
    config: &WorkflowConfig,
    groups: &[Vec<String>],
    system_threads: u32,
) -> usize {
    if requested == 0 {
        suggest_jobs(config, groups, system_threads) as usize
    } else {
        requested
    }
}

/// Clamp a job count to `[resource_budget] max_jobs` (issue #1013 E1),
/// returning `Some(capped)` only when the cap is set and strictly tighter
/// than `jobs`.
///
/// The cap is on TOTAL concurrency, so it is re-applied after `-j 0`
/// auto-resolution — otherwise auto could propose more jobs than the
/// workflow budget allows (issue #1562). Pure: the CLI wrapper prints the
/// user-facing warning.
#[must_use]
pub fn clamp_jobs_to_budget(config: &WorkflowConfig, jobs: usize) -> Option<usize> {
    let max_jobs = config.resource_budget.as_ref().and_then(|b| b.max_jobs)?;
    (jobs > max_jobs).then_some(max_jobs)
}

/// The width `dry-run` advertises and `run -j 0` resolves to: the
/// per-wave suggestion bounded by the same `[resource_budget] max_jobs`
/// clamp the run applies. Keeping this in one helper prevents the preview
/// from advertising more concurrency than the run will actually use.
#[must_use]
pub fn suggest_jobs_for_preview(
    config: &WorkflowConfig,
    groups: &[Vec<String>],
    system_threads: u32,
) -> u32 {
    let jobs = suggest_jobs(config, groups, system_threads) as usize;
    let jobs = clamp_jobs_to_budget(config, jobs).unwrap_or(jobs);
    jobs.min(u32::MAX as usize) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_rules(rules_toml: &str) -> WorkflowConfig {
        WorkflowConfig::parse(rules_toml).expect("valid test workflow config")
    }

    #[test]
    fn suggest_jobs_evaluates_each_wave_against_its_own_heaviest_rule() {
        // Waves: 20×t1, 2×t16, 20×t1 on a 64-core box. The old global
        // formula suggested 4; the per-group form keeps the wide light
        // waves at 20 (issue #361 measured 11.0 s vs 3.0 s makespan on
        // this exact shape).
        let mut toml = String::from("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        for i in 0..20 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"a{i}\"\noutput = [\"a{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 1\n"
            ));
        }
        for i in 0..2 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"b{i}\"\noutput = [\"b{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 16\n"
            ));
        }
        for i in 0..20 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"c{i}\"\noutput = [\"c{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 1\n"
            ));
        }
        let config = config_with_rules(&toml);
        let groups = vec![
            (0..20).map(|i| format!("a{i}")).collect::<Vec<_>>(),
            (0..2).map(|i| format!("b{i}")).collect::<Vec<_>>(),
            (0..20).map(|i| format!("c{i}")).collect::<Vec<_>>(),
        ];
        assert_eq!(suggest_jobs(&config, &groups, 64), 20);
        // The old global formula would have said 4 here.
        assert_ne!(suggest_jobs(&config, &groups, 64), 4);
    }

    #[test]
    fn suggest_jobs_clamps_to_the_wave_width_and_system_threads() {
        // A single wave of 5 heavy rules on 4 cores: 4/16 → 0 → clamped
        // to at least 1 job, and never above the wave width (5).
        let mut toml = String::from("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        for i in 0..5 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"h{i}\"\noutput = [\"h{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 16\n"
            ));
        }
        let config = config_with_rules(&toml);
        let groups = vec![(0..5).map(|i| format!("h{i}")).collect::<Vec<_>>()];
        assert_eq!(suggest_jobs(&config, &groups, 4), 1);
        // Wide light wave on a big machine: the 16-job legacy ceiling is gone.
        let mut toml = String::from("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        for i in 0..20 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"l{i}\"\noutput = [\"l{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 1\n"
            ));
        }
        let config = config_with_rules(&toml);
        let groups = vec![(0..20).map(|i| format!("l{i}")).collect::<Vec<_>>()];
        assert_eq!(suggest_jobs(&config, &groups, 64), 20);
    }

    #[test]
    fn suggest_jobs_defaults_to_one_without_rules() {
        let config = config_with_rules("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        assert_eq!(suggest_jobs(&config, &[], 64), 1);
        assert_eq!(suggest_jobs(&config, &[vec![]], 64), 1);
    }

    #[test]
    fn resolve_jobs_treats_zero_as_auto_and_honors_explicit_values() {
        // Issue #1562: `-j 0` was clamped to 1 (serial) while the help text
        // claimed "no explicit limit". It is now the auto sentinel and must
        // resolve to the same width `suggest_jobs` computes.
        let mut toml = String::from("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        for i in 0..8 {
            toml.push_str(&format!(
                "\n[[rules]]\nname = \"a{i}\"\noutput = [\"a{i}.txt\"]\nshell = \"true\"\n\n[rules.resources]\nthreads = 1\n"
            ));
        }
        let config = config_with_rules(&toml);
        let groups = vec![(0..8).map(|i| format!("a{i}")).collect::<Vec<_>>()];
        assert_eq!(resolve_jobs(0, &config, &groups, 4), 4);
        // An explicit request is never rewritten by auto resolution.
        assert_eq!(resolve_jobs(3, &config, &groups, 64), 3);
        assert_eq!(resolve_jobs(1, &config, &groups, 64), 1);
    }

    #[test]
    fn effective_thread_ceiling_honors_budget_and_cli_caps() {
        // A declared budget cap must bound the auto width; `--max-threads`
        // wins when tighter (issue #1080 semantics, shared with dry-run).
        let config = config_with_rules(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[resource_budget]\nmax_threads = 2\n",
        );
        assert_eq!(effective_thread_ceiling(&config, 0), 2);
        assert_eq!(effective_thread_ceiling(&config, 1), 1);
        // 0 on both means the host detection, which is always >= 1.
        let no_budget = config_with_rules("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        assert!(effective_thread_ceiling(&no_budget, 0) >= 1);
    }

    #[test]
    fn clamp_jobs_to_budget_caps_auto_after_resolution() {
        // Issue #1562: `-j 0` skips the pre-expansion clamp (0 > max_jobs is
        // false), so the resolved auto width must be clamped afterwards.
        let config = config_with_rules(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[resource_budget]\nmax_jobs = 2\n",
        );
        assert_eq!(clamp_jobs_to_budget(&config, 8), Some(2));
        // A value already within the cap is not capped.
        assert_eq!(clamp_jobs_to_budget(&config, 2), None);
        // No budget means no cap.
        let no_budget = config_with_rules("[workflow]\nname = \"t\"\nversion = \"0.1\"\n");
        assert_eq!(clamp_jobs_to_budget(&no_budget, 64), None);
    }

    #[test]
    fn preview_suggestion_is_bounded_by_max_jobs() {
        // The dry-run preview and `run -j 0` must advertise the same width:
        // `[resource_budget] max_jobs` caps the auto suggestion too.
        let config = config_with_rules(
            "[workflow]\nname = \"t\"\nversion = \"0.1\"\n\n[resource_budget]\nmax_jobs = 2\n",
        );
        let groups = vec![
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
            vec!["d".to_string(), "e".to_string(), "f".to_string()],
        ];
        assert_eq!(suggest_jobs(&config, &groups, 64), 3);
        assert_eq!(suggest_jobs_for_preview(&config, &groups, 64), 2);
    }
}
