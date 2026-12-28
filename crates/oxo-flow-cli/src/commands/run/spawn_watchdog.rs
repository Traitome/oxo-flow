//! Per-rule bookkeeping of the spawn watchdog (issues #685, #847, #872).

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// What the engine knows about a Running rule at one watchdog tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuleActivity {
    /// The rule has a live child process.
    Live,
    /// The rule waits in the resource pool.
    Queued,
    /// Neither: environment setup, or the lost-wakeup signature.
    Idle,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WatchdogVerdict {
    /// Nothing to report.
    Quiet,
    /// Benign wait in the resource pool, past the threshold.
    Queued { fires: u32 },
    /// Idle for longer than the threshold, below the requeue limit.
    Stalled { fires: u32, idle: Duration },
    /// Idle fire number `requeue_fires` or later: requeue the rule.
    Requeue { fires: u32, idle: Duration },
}

/// Only time without progress counts towards a requeue. Waiting for resources
/// and running a child are both progress, so either one restarts the idle
/// clock and clears the idle fires. A rule that leaves a long pool wait
/// therefore gets the full threshold to spawn its child.
#[derive(Debug)]
pub(crate) struct SpawnWatchdog {
    threshold: Duration,
    requeue_fires: u32,
    last_active: HashMap<String, Instant>,
    idle_fires: HashMap<String, u32>,
    queued_fires: HashMap<String, u32>,
}

impl SpawnWatchdog {
    pub(crate) fn new(threshold: Duration, requeue_fires: u32) -> Self {
        Self {
            threshold,
            requeue_fires,
            last_active: HashMap::new(),
            idle_fires: HashMap::new(),
            queued_fires: HashMap::new(),
        }
    }

    /// Record one tick for `rule`, which was dispatched at `started`.
    pub(crate) fn observe(
        &mut self,
        rule: &str,
        activity: RuleActivity,
        started: Instant,
        now: Instant,
    ) -> WatchdogVerdict {
        if activity != RuleActivity::Idle {
            self.last_active.insert(rule.to_string(), now);
            self.idle_fires.remove(rule);
        }
        match activity {
            RuleActivity::Live => {
                self.queued_fires.remove(rule);
                WatchdogVerdict::Quiet
            }
            RuleActivity::Queued => {
                if now.duration_since(started) < self.threshold {
                    return WatchdogVerdict::Quiet;
                }
                let fires = self.queued_fires.entry(rule.to_string()).or_insert(0);
                *fires += 1;
                WatchdogVerdict::Queued { fires: *fires }
            }
            RuleActivity::Idle => {
                let since = self.last_active.get(rule).map_or(started, |t| *t);
                let idle = now.duration_since(since);
                if idle < self.threshold {
                    return WatchdogVerdict::Quiet;
                }
                let fires = self.idle_fires.entry(rule.to_string()).or_insert(0);
                *fires += 1;
                let fires = *fires;
                if fires < self.requeue_fires {
                    WatchdogVerdict::Stalled { fires, idle }
                } else {
                    WatchdogVerdict::Requeue { fires, idle }
                }
            }
        }
    }

    /// Drop everything known about `rule` (it completed or was requeued).
    pub(crate) fn forget(&mut self, rule: &str) {
        self.last_active.remove(rule);
        self.idle_fires.remove(rule);
        self.queued_fires.remove(rule);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: u64 = 30;

    /// Feed one tick every 30 s from `from` to `to` (seconds after dispatch).
    fn ticks(
        dog: &mut SpawnWatchdog,
        start: Instant,
        activity: RuleActivity,
        from: u64,
        to: u64,
    ) -> Vec<WatchdogVerdict> {
        (from..=to)
            .step_by(TICK as usize)
            .map(|s| dog.observe("r", activity, start, start + Duration::from_secs(s)))
            .collect()
    }

    fn dog() -> SpawnWatchdog {
        SpawnWatchdog::new(Duration::from_secs(600), 6)
    }

    #[test]
    fn long_pool_wait_does_not_count_towards_requeue() {
        // A rule waited 1015 s for cores, then set up its environment. The
        // shared counter stood at 14, so its first idle tick requeued it.
        let (mut dog, start) = (dog(), Instant::now());
        let waits = ticks(&mut dog, start, RuleActivity::Queued, 30, 1020);
        assert_eq!(waits.last(), Some(&WatchdogVerdict::Queued { fires: 15 }));
        let idle = ticks(&mut dog, start, RuleActivity::Idle, 1050, 1590);
        assert!(
            idle.iter().all(|v| *v == WatchdogVerdict::Quiet),
            "{idle:?}"
        );
    }

    #[test]
    fn wedge_after_pool_wait_is_still_requeued() {
        let (mut dog, start) = (dog(), Instant::now());
        ticks(&mut dog, start, RuleActivity::Queued, 30, 1020);
        let idle = ticks(&mut dog, start, RuleActivity::Idle, 1050, 1770);
        assert_eq!(
            idle.last(),
            Some(&WatchdogVerdict::Requeue {
                fires: 6,
                idle: Duration::from_secs(750)
            })
        );
    }

    #[test]
    fn rule_that_never_spawned_is_requeued_as_before() {
        let (mut dog, start) = (dog(), Instant::now());
        let idle = ticks(&mut dog, start, RuleActivity::Idle, 30, 750);
        let first = idle.iter().position(|v| *v != WatchdogVerdict::Quiet);
        assert_eq!(first, Some(19), "first fire at 600 s");
        assert_eq!(
            idle.last(),
            Some(&WatchdogVerdict::Requeue {
                fires: 6,
                idle: Duration::from_secs(750)
            })
        );
    }

    #[test]
    fn finished_child_restarts_the_idle_clock() {
        let (mut dog, start) = (dog(), Instant::now());
        ticks(&mut dog, start, RuleActivity::Live, 30, 3600);
        let idle = ticks(&mut dog, start, RuleActivity::Idle, 3630, 4170);
        assert!(
            idle.iter().all(|v| *v == WatchdogVerdict::Quiet),
            "{idle:?}"
        );
    }

    #[test]
    fn forgotten_rule_starts_afresh() {
        let (mut dog, start) = (dog(), Instant::now());
        ticks(&mut dog, start, RuleActivity::Idle, 30, 720);
        dog.forget("r");
        let again = start + Duration::from_secs(720);
        assert_eq!(
            dog.observe(
                "r",
                RuleActivity::Idle,
                again,
                again + Duration::from_secs(TICK)
            ),
            WatchdogVerdict::Quiet
        );
    }
}
