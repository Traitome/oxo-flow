//! Poll-path parse cache (issue #1520 OPT-06).
//!
//! The polled checkpoint-derived endpoints (`/status`, `/dag-status`,
//! `/instances`, `/ai-status`) re-did the same O(checkpoint) work on every
//! request: stat + read + serde-parse `.oxo-flow/checkpoint.json` (3.17 MB
//! on a noisy N=1000 run after OPT-02/03), derive the node-status vector,
//! read + parse the resolved workflow snapshot and build a full
//! [`oxo_flow_core::dag::WorkflowDag`], and (for `/ai-status`) re-run
//! monitor analysis. This
//! module caches those parsed/derived artifacts behind the files' stat
//! identity so an unchanged checkpoint answers from memory.
//!
//! # Key
//!
//! Entries are keyed by the file's stat identity — the SAME
//! [`ContentStatIdentity`] shape the engine's OPT-04 content-hash memo uses
//! (`dev + ino + size + mtime_ns` on Unix; canonical path + size + mtime
//! elsewhere), so a rewritten file is a NEW key. The engine persists every
//! checkpoint through the staged atomic-write protocol (temp file + rename),
//! which also swaps the inode, so a rewrite invalidates immediately even if
//! a filesystem coarsened the mtime. Vector- and workflow-derived entries
//! additionally key on the run record's `status` (the cancelled/running
//! demotions are status-dependent) and on a digest of the host snapshot
//! text (the DB-held document cannot be stat'ed).
//!
//! Staleness reasoning for the writer paths (cancel/retry/resume): every
//! engine-side checkpoint write goes through atomic rename (new inode) and
//! any same-inode rewrite still updates `mtime_ns`, so a poll after a write
//! sees a key mismatch and re-parses — the TTL below never has to save
//! correctness on a local filesystem. A key-stat taken BEFORE the value
//! read means a rewrite racing the stat can only make one answer FRESHER
//! than its key (new content under the old key, re-parsed on the next
//! poll), never pin old content under a new key.
//!
//! # TTL
//!
//! One second, from insertion. On local APFS/ext4/XFS the nanosecond key
//! invalidates immediately on every rewrite and the TTL never fires; it
//! bounds staleness only for coarse-timestamp filesystems (NFS exports and
//! some network mounts) where a same-size rewrite could alias the old key.
//!
//! # Concurrency
//!
//! Every mutex guards only its LRU map: cache-miss compute (checkpoint read,
//! node merge, DAG build) runs OUTSIDE the locks (issue #1610), so one slow
//! cold miss cannot serialize every `/status`, `/dag-status`, or `/ai-status`
//! poller. Concurrent misses on the same key may duplicate the parse; the
//! insertion double-check returns the already-cached value and keeps a single
//! entry, so duplicates never accumulate or churn the LRU.
//!
//! # What is never cached
//!
//! - A FAILED read: the OPT-05 stat-first gates stay upstream. A
//!   non-regular checkpoint path (pre-planted FIFO/socket/device) is
//!   delegated to [`checkpoint_status::load_node_statuses`] on EVERY poll,
//!   so the typed refusal surfaces fresh each time and nothing is cached
//!   as a failure and then served stale.
//! - A MISSING checkpoint (run never started): the cheap normalized-empty
//!   path is re-evaluated per poll — there is no stat identity to key on.
//! - The legacy log fallback (status `running` + empty persisted in-flight
//!   set): the derived vector then depends on `execution.log`, which can
//!   change without the checkpoint changing — that shape is derived fresh
//!   per poll and flagged un-cacheable to the merged layer too.
//! - A failed workflow/DAG parse: `dag_state_cached` returns `None`
//!   without inserting, so a broken snapshot re-parses per poll exactly
//!   like the uncached path.
//!
//! # Bound
//!
//! Eight entries per kind (parsed checkpoint, raw node vector, merged node
//! vector, workflow/DAG state, metrics window), least-recently-used
//! evicted. Worst case ≈ 8 × ~25 MB ≈ 200 MB (all slots holding noisy
//! N=1000 artifacts); a typical server polls a handful of runs and holds
//! one to three entries per kind. Entries die with the process; different
//! runs have different files, hence different keys — nothing leaks
//! cross-run. The engine writes through the same filesystem the web reads,
//! so no invalidation protocol beyond the key check exists or is needed.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oxo_flow_core::executor::CheckpointState;
use oxo_flow_core::executor::content_hash_memo::ContentStatIdentity;

use super::checkpoint_status;
use super::handlers::{dag_for_config, load_run_workflow_sourced};
use super::types::{DagEdge, NodeStatusItem};

/// How long an entry answers even when its stat key still matches (the
/// coarse-timestamp/NFS backstop; see the module docs).
const POLL_CACHE_TTL: Duration = Duration::from_secs(1);

/// Maximum entries per kind, least-recently-used evicted (see the module
/// docs for the memory bound).
const POLL_CACHE_CAP: usize = 8;

/// A bounded LRU with a per-entry TTL.
///
/// Deliberately tiny and dependency-free: the map is at most
/// [`POLL_CACHE_CAP`] entries, so the O(n) least-recently-used scan on
/// insert is a handful of pointer reads. `last_used` is a monotonic stamp
/// bumped on every hit; eviction removes the smallest stamp.
struct Lru<K, V> {
    cap: usize,
    ttl: Duration,
    map: HashMap<K, Slot<V>>,
    clock: u64,
}

struct Slot<V> {
    value: V,
    inserted: Instant,
    last_used: u64,
}

impl<K: Eq + Hash + Clone, V: Clone> Lru<K, V> {
    fn new(cap: usize, ttl: Duration) -> Self {
        Self {
            cap,
            ttl,
            map: HashMap::new(),
            clock: 0,
        }
    }

    /// A live (non-expired) value for `key`, or `None` (an expired entry is
    /// removed here — a TTL expiry is a miss, not a served value).
    fn get(&mut self, key: &K) -> Option<V> {
        match self.map.get_mut(key) {
            Some(slot) if slot.inserted.elapsed() <= self.ttl => {
                self.clock += 1;
                slot.last_used = self.clock;
                Some(slot.value.clone())
            }
            Some(_) => {
                self.map.remove(key);
                None
            }
            None => None,
        }
    }

    fn insert(&mut self, key: K, value: V) {
        // Defensive loop: also correct if a caller shrinks `cap` (tests).
        while self.map.len() >= self.cap.max(1) {
            let Some(oldest) = self
                .map
                .iter()
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.map.remove(&oldest);
        }
        self.clock += 1;
        self.map.insert(
            key,
            Slot {
                value,
                inserted: Instant::now(),
                last_used: self.clock,
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

/// Take a lock, recovering a poisoned guard instead of panicking: a cache
/// must degrade to recompute, never take down a polled endpoint.
fn lock<K, V>(mutex: &Mutex<Lru<K, V>>) -> MutexGuard<'_, Lru<K, V>> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cached value for `key`, or compute it OUTSIDE the lock and insert it.
///
/// The mutex guards only the LRU map, never the producer: a cold miss parses
/// a checkpoint (or merges a node vector) and can take milliseconds, so
/// holding the global cache lock across `compute` serialized every concurrent
/// poller behind one slow miss. Concurrent misses on the same key may both
/// compute (accepted — a duplicate parse is visible to at most the racing
/// pollers); the second one double-checks under the lock and returns the
/// first entry instead of re-inserting or churning the LRU. An `Err` is
/// returned WITHOUT being inserted (a failed read is never cached).
fn cached_or_try_compute<K, V, E>(
    mutex: &Mutex<Lru<K, V>>,
    key: K,
    compute: impl FnOnce() -> Result<V, E>,
) -> Result<V, E>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    let hit = { lock(mutex).get(&key) };
    if let Some(hit) = hit {
        return Ok(hit);
    }
    let value = compute()?;
    let mut lru = lock(mutex);
    if let Some(hit) = lru.get(&key) {
        return Ok(hit);
    }
    lru.insert(key, value.clone());
    Ok(value)
}

/// Infallible [`cached_or_try_compute`].
fn cached_or_compute<K, V>(mutex: &Mutex<Lru<K, V>>, key: K, compute: impl FnOnce() -> V) -> V
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    match cached_or_try_compute::<K, V, std::convert::Infallible>(mutex, key, || Ok(compute())) {
        Ok(value) => value,
        Err(never) => match never {},
    }
}

/// The parsed-checkpoint + raw-node + merged-node + workflow + metrics
/// caches. Five independent bounded LRUs so one endpoint's burst cannot
/// evict another kind's entries.
static POLL_CACHE: LazyLock<PollCache> = LazyLock::new(|| PollCache {
    checkpoints: Mutex::new(Lru::new(POLL_CACHE_CAP, POLL_CACHE_TTL)),
    raw_nodes: Mutex::new(Lru::new(POLL_CACHE_CAP, POLL_CACHE_TTL)),
    merged_nodes: Mutex::new(Lru::new(POLL_CACHE_CAP, POLL_CACHE_TTL)),
    workflows: Mutex::new(Lru::new(POLL_CACHE_CAP, POLL_CACHE_TTL)),
    metrics: Mutex::new(Lru::new(POLL_CACHE_CAP, POLL_CACHE_TTL)),
});

struct PollCache {
    checkpoints: Mutex<Lru<ContentStatIdentity, std::sync::Arc<CheckpointState>>>,
    raw_nodes: Mutex<Lru<RawNodesKey, std::sync::Arc<Vec<NodeStatusItem>>>>,
    merged_nodes: Mutex<Lru<MergedNodesKey, std::sync::Arc<Vec<NodeStatusItem>>>>,
    workflows: Mutex<Lru<WorkflowKey, std::sync::Arc<CachedDagState>>>,
    metrics: Mutex<Lru<ContentStatIdentity, std::sync::Arc<Vec<serde_json::Value>>>>,
}

/// Key of a derived raw node vector: the checkpoint's stat identity plus
/// the run record status the derivation was parameterized by.
#[derive(Clone, PartialEq, Eq, Hash)]
struct RawNodesKey {
    checkpoint: ContentStatIdentity,
    run_status: String,
}

/// Digest-and-stat key of the workflow a run executes (see
/// [`workflow_key`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct WorkflowKey {
    /// The resolved-workflow snapshot's stat identity when it is a regular
    /// file within the read cap (the source `load_run_workflow` prefers).
    resolved: Option<ContentStatIdentity>,
    /// `workflow.oxoflow` in the run workdir (the legacy last-resort
    /// source). Stat'ed on every poll even when unused so a repair rewrite
    /// always churns the key.
    workdir_file: Option<ContentStatIdentity>,
    /// Digest of the run row's host snapshot text (a DB-held document with
    /// no stat identity).
    host_text: u64,
}

/// Key of the merged (`with_all_rules`) node vector: the raw derivation
/// inputs plus the workflow the merge attributes instances against.
#[derive(Clone, PartialEq, Eq, Hash)]
struct MergedNodesKey {
    checkpoint: ContentStatIdentity,
    run_status: String,
    workflow: WorkflowKey,
}

/// The workflow-derived products the polled endpoints consume, computed
/// once per resolved snapshot and shared by `/status`, `/dag-status`, and
/// `/instances`.
///
/// `env_by_rule` is folded through `WorkflowConfig::apply_defaults` (the
/// same precedence fold `/dag-status` performs today); the DAG products are
/// built from the NON-defaulted config exactly like every existing call
/// site, so cached and uncached payloads agree byte for byte.
#[derive(Clone)]
pub(crate) struct CachedDagState {
    /// `dag.execution_order()` (empty when the DAG could not be built).
    pub order: std::sync::Arc<Vec<String>>,
    /// Per-base-rule environment label after `apply_defaults`
    /// (issue #1149).
    pub env_by_rule: std::sync::Arc<HashMap<String, String>>,
    pub edges: std::sync::Arc<Vec<DagEdge>>,
    pub parallel_groups: std::sync::Arc<Vec<Vec<String>>>,
    pub critical_path: std::sync::Arc<Vec<String>>,
}

/// The result of [`cached_node_statuses`].
pub(crate) struct CachedNodeStatuses {
    /// The checkpoint's stat identity when one was stat'ed (absent for a
    /// run that never started — there is nothing to key on).
    pub checkpoint: Option<ContentStatIdentity>,
    /// `false` when `items` must not feed the merged cache (missing
    /// checkpoint, or the legacy log fallback whose output tracks
    /// `execution.log` rather than the checkpoint).
    pub cacheable: bool,
    /// The checkpoint-derived node vector WITH tails (internal consumers —
    /// the AI monitor classification and the chat status tool — read them;
    /// polled responses strip at the boundary exactly as before).
    pub items: std::sync::Arc<Vec<NodeStatusItem>>,
}

/// The stat identity of `path` when it is a regular file within
/// `max_bytes`. Stat-first by construction: the identity is ALWAYS taken
/// before the value read so a racing rewrite can only make an answer
/// fresher than its key, never pin stale content.
fn gated_identity(path: &Path, max_bytes: u64) -> Option<ContentStatIdentity> {
    let md = std::fs::symlink_metadata(path).ok()?;
    if md.file_type().is_symlink() || !md.is_file() || md.len() > max_bytes {
        return None;
    }
    Some(ContentStatIdentity::of(path, &md))
}

/// The stat identity of a regular file of any size.
fn regular_identity(path: &Path) -> Option<ContentStatIdentity> {
    gated_identity(path, u64::MAX)
}

/// The workflow key for a run: stat identities of both snapshot files plus
/// a digest of the host snapshot text. Two extra stats per polled request
/// (the resolved snapshot is stat'ed anyway; `workflow.oxoflow` is stat'ed
/// even when unused so a repair rewrite always invalidates).
fn workflow_key(snapshot: &str, workdir: Option<&str>) -> WorkflowKey {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    snapshot.hash(&mut hasher);
    WorkflowKey {
        resolved: workdir
            .map(Path::new)
            .map(super::handlers::run_resolved_snapshot_path)
            .and_then(|p| gated_identity(&p, super::handlers::RESOLVED_SNAPSHOT_MAX_BYTES)),
        workdir_file: workdir
            .map(|wd| regular_identity(&Path::new(wd).join("workflow.oxoflow")))
            .unwrap_or(None),
        host_text: hasher.finish(),
    }
}

/// Checkpoint-derived node statuses for a polled endpoint, cached by the
/// checkpoint's stat identity (issue #1520 OPT-06).
///
/// Errors propagate uncached (a FIFO/oversized/corrupt checkpoint is
/// refused fresh on every poll through the same OPT-05-gated loader as
/// before), and a missing checkpoint keeps its normalized empty contract
/// per poll.
pub(crate) fn cached_node_statuses(
    run_dir: &Path,
    run_status: &str,
) -> oxo_flow_core::Result<CachedNodeStatuses> {
    let path = CheckpointState::default_path(run_dir);
    // Identity FIRST, through the SHARED chain gate (workdir -> .oxo-flow ->
    // leaf): a planted intermediate `.oxo-flow` symlink must be refused, not
    // keyed and surfaced (issue #1520 fourth delta). A gated refusal
    // delegates to the canonical loader, which returns the typed error on
    // every poll (never cached); a missing checkpoint keeps the normalized
    // empty contract.
    let identity = match checkpoint_status::checkpoint_chain_metadata(run_dir) {
        Ok(Some(md)) => Some(ContentStatIdentity::of(&path, &md)),
        Ok(None) => {
            let items = checkpoint_status::load_node_statuses(run_dir, run_status)?;
            return Ok(CachedNodeStatuses {
                checkpoint: None,
                cacheable: false,
                items: std::sync::Arc::new(items),
            });
        }
        Err(_e) => {
            // Surface the refusal on every poll (uncached); `load_node_statuses`
            // propagates the same typed error.
            let items = checkpoint_status::load_node_statuses(run_dir, run_status)?;
            return Ok(CachedNodeStatuses {
                checkpoint: None,
                cacheable: false,
                items: std::sync::Arc::new(items),
            });
        }
    };
    let Some(identity) = identity else {
        unreachable!("the match above returns on both non-Some arms");
    };

    let checkpoint = cached_or_try_compute(&POLL_CACHE.checkpoints, identity.clone(), || {
        // The value read goes through the SAME chain gate as the identity.
        checkpoint_status::load_web_checkpoint(run_dir)
            .map(|opt| std::sync::Arc::new(opt.unwrap_or_else(CheckpointState::new)))
    })?;

    // The legacy log fallback makes the derived vector depend on
    // execution.log, which can change WITHOUT the checkpoint changing —
    // derive fresh and mark un-cacheable so the merged layer skips too.
    // A modern checkpoint always persists its in-flight set (issue #685),
    // so this branch is legacy-checkpoint-only.
    if run_status == "running" && checkpoint.running.is_empty() {
        let items = checkpoint_status::load_node_statuses(run_dir, run_status)?;
        return Ok(CachedNodeStatuses {
            checkpoint: Some(identity),
            cacheable: false,
            items: std::sync::Arc::new(items),
        });
    }

    let key = RawNodesKey {
        checkpoint: identity.clone(),
        run_status: run_status.to_string(),
    };
    let items = cached_or_compute(&POLL_CACHE.raw_nodes, key, || {
        std::sync::Arc::new(checkpoint_status::node_statuses_from_checkpoint(
            &checkpoint,
            run_status,
        ))
    });
    Ok(CachedNodeStatuses {
        checkpoint: Some(identity),
        cacheable: true,
        items,
    })
}

/// The workflow-derived products for a run, cached by
/// ([`WorkflowKey`]) — issue #1520 OPT-06.
///
/// `None` (workflow unparseable) is NOT cached: the next poll re-parses,
/// exactly like the uncached path. Source precedence and the OPT-05
/// stat-first gates live in the shared
/// [`load_run_workflow_sourced`]/[`super::handlers::load_resolved_snapshot`]
/// loader — this wrapper never re-implements them.
pub(crate) fn dag_state_cached(
    snapshot: &str,
    workdir: Option<&str>,
) -> Option<std::sync::Arc<CachedDagState>> {
    let key = workflow_key(snapshot, workdir);
    cached_or_try_compute(&POLL_CACHE.workflows, key, || -> Result<_, ()> {
        // `None` (unparseable workflow) is the unit-error signal: it is
        // returned WITHOUT being cached, exactly like the uncached path.
        let (wf, _source) = load_run_workflow_sourced(snapshot, workdir).ok_or(())?;
        Ok(build_dag_state(wf))
    })
    .ok()
}

/// Build the cached workflow products from one parsed config (cache miss
/// only). The environment labels come from a DEFAULTED clone; the DAG
/// products from the config as-parsed, matching the existing call sites.
fn build_dag_state(wf: oxo_flow_core::config::WorkflowConfig) -> std::sync::Arc<CachedDagState> {
    let dag = dag_for_config(&wf);
    let order = std::sync::Arc::new(
        dag.as_ref()
            .and_then(|d| d.execution_order().ok())
            .unwrap_or_default(),
    );
    let mut defaulted = wf.clone();
    defaulted.apply_defaults();
    // Issue #1605: the label names the backend selection the resolver
    // would choose (`prefer` order + operator preference), not the legacy
    // first-declared field.
    let operator_prefer = crate::domains::workflow::service::web_operator_prefer(&defaulted);
    let env_by_rule = std::sync::Arc::new(
        defaulted
            .rules
            .iter()
            .map(|rule| {
                (
                    rule.name.clone(),
                    rule.environment
                        .selected_backend_offline(operator_prefer.as_deref())
                        .to_string(),
                )
            })
            .collect(),
    );
    let edges = std::sync::Arc::new(
        dag.as_ref()
            .map(|d| {
                let mut edge_list = Vec::new();
                for node_name in d.execution_order().unwrap_or_default() {
                    if let Ok(deps) = d.dependencies(&node_name) {
                        for dep in deps {
                            edge_list.push(DagEdge {
                                source: dep,
                                target: node_name.clone(),
                            });
                        }
                    }
                }
                edge_list
            })
            .unwrap_or_default(),
    );
    let parallel_groups = std::sync::Arc::new(
        dag.as_ref()
            .and_then(|d| d.parallel_groups().ok())
            .unwrap_or_default(),
    );
    let critical_path = std::sync::Arc::new(
        dag.as_ref()
            .and_then(|d| d.critical_path().ok())
            .unwrap_or_default(),
    );
    std::sync::Arc::new(CachedDagState {
        order,
        env_by_rule,
        edges,
        parallel_groups,
        critical_path,
    })
}

/// Checkpoint-derived node statuses MERGED with the run's rule list
/// (`with_all_rules`), cached by (checkpoint identity, run status,
/// workflow key) — the shape `/status` and `/dag-status` both consume.
///
/// When either input is un-cacheable (missing checkpoint, legacy log
/// fallback, unparseable workflow) the merge still happens — just without
/// inserting into the merged cache, so those shapes recompute per poll
/// exactly like the uncached path.
pub(crate) fn cached_merged_nodes(
    run_dir: &Path,
    run_status: &str,
    snapshot: &str,
    workdir: Option<&str>,
) -> oxo_flow_core::Result<std::sync::Arc<Vec<NodeStatusItem>>> {
    let nodes = cached_node_statuses(run_dir, run_status)?;
    let wf_key = workflow_key(snapshot, workdir);
    if !nodes.cacheable {
        return Ok(std::sync::Arc::new(merge_with_workflow(
            &nodes.items,
            snapshot,
            workdir,
        )));
    }
    let identity = nodes
        .checkpoint
        .clone()
        .expect("cacheable nodes always carry the checkpoint identity");
    let key = MergedNodesKey {
        checkpoint: identity,
        run_status: run_status.to_string(),
        workflow: wf_key,
    };
    let items = nodes.items.clone();
    // The merge runs OUTSIDE every cache lock (`cached_or_compute`), so its
    // producer may safely consult the workflow cache (`dag_state_cached`)
    // without nesting locks. Keep producers out of the guards: never hold one
    // cache's lock while acquiring another.
    Ok(cached_or_compute(&POLL_CACHE.merged_nodes, key, || {
        std::sync::Arc::new(merge_with_workflow(&items, snapshot, workdir))
    }))
}

/// The uncached merge, used on cache misses and un-cacheable shapes.
fn merge_with_workflow(
    items: &[NodeStatusItem],
    snapshot: &str,
    workdir: Option<&str>,
) -> Vec<NodeStatusItem> {
    match dag_state_cached(snapshot, workdir) {
        Some(state) => checkpoint_status::with_all_rules_slice(items, &state.order),
        None => items.to_vec(),
    }
}

/// Bounded metrics window (`workdir/metrics.jsonl` tail, the same
/// `load_metrics_bounded(dir, 256 KiB)` read `/status` and `/ai-status`
/// already did), cached by the file's stat identity. The sampler APPENDS
/// while a run is live, so every append is a new identity and a live run's
/// timeline stays fresh per poll; a terminal run's window answers from
/// memory. A missing file keeps the uncached empty contract (no identity
/// to key on).
pub(crate) fn cached_metrics(run_dir: &Path) -> std::sync::Arc<Vec<serde_json::Value>> {
    let path = run_dir.join("metrics.jsonl");
    let Some(identity) = regular_identity(&path) else {
        return std::sync::Arc::new(Vec::new());
    };
    cached_or_compute(&POLL_CACHE.metrics, identity, || {
        std::sync::Arc::new(checkpoint_status::load_metrics_bounded(run_dir, 256 * 1024))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn identity_of(path: &Path) -> ContentStatIdentity {
        let md = std::fs::metadata(path).expect("stat");
        ContentStatIdentity::of(path, &md)
    }

    /// Force the file's mtime forward deterministically so a same-size
    /// rewrite is a distinct stat identity without a sleep race (the same
    /// test-only role `filetime` plays in the core content-hash memo tests).
    fn bump_mtime(path: &Path) {
        let md = std::fs::metadata(path).expect("stat");
        let age = md
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("positive clock");
        let next = age + std::time::Duration::from_secs(1);
        filetime::set_file_mtime(
            path,
            filetime::FileTime::from_unix_time(next.as_secs() as i64, next.subsec_nanos()),
        )
        .expect("set mtime");
    }

    #[test]
    fn lru_hit_is_served_without_recompute() {
        let cache: Mutex<Lru<u64, Arc<u64>>> = Mutex::new(Lru::new(4, Duration::from_secs(60)));
        let mut calls = 0u64;
        let v = cached_or_compute(&cache, 1, || {
            calls += 1;
            Arc::new(42)
        });
        assert_eq!(*v, 42);
        let v2 = cached_or_compute(&cache, 1, || {
            calls += 1;
            Arc::new(7)
        });
        assert_eq!(*v2, 42, "cache hit must serve the first value");
        assert_eq!(calls, 1, "producer must run once");
    }

    #[test]
    fn lru_evicts_least_recently_used_at_capacity() {
        let mut lru: Lru<u64, u64> = Lru::new(2, Duration::from_secs(60));
        lru.insert(1, 10);
        lru.insert(2, 20);
        // Touch 1 so 2 becomes the LRU entry.
        assert_eq!(lru.get(&1), Some(10));
        lru.insert(3, 30);
        assert_eq!(lru.get(&2), None, "LRU entry evicted");
        assert_eq!(lru.get(&1), Some(10));
        assert_eq!(lru.get(&3), Some(30));
        assert_eq!(lru.len(), 2);
    }

    #[test]
    fn lru_expired_entry_is_removed_not_served() {
        let cache: Mutex<Lru<u64, u64>> = Mutex::new(Lru::new(4, Duration::from_millis(20)));
        lock(&cache).insert(1, 10);
        assert_eq!(lock(&cache).get(&1), Some(10));
        std::thread::sleep(Duration::from_millis(40));
        let mut recomputed = 0;
        let v = cached_or_compute(&cache, 1, || {
            recomputed += 1;
            99
        });
        assert_eq!(v, 99, "TTL-expired entry is a miss");
        assert_eq!(recomputed, 1);
    }

    #[test]
    fn failed_producer_is_never_inserted() {
        #[derive(Debug)]
        struct Boom;
        let cache: Mutex<Lru<u64, u64>> = Mutex::new(Lru::new(4, Duration::from_secs(60)));
        assert!(cached_or_try_compute(&cache, 1, || Err::<u64, Boom>(Boom)).is_err());
        assert_eq!(
            lock(&cache).len(),
            0,
            "an Err producer must not populate the cache"
        );
        // A later success is cached normally.
        let v = cached_or_try_compute(&cache, 1, || Ok::<u64, Boom>(5)).unwrap();
        assert_eq!(v, 5);
        assert_eq!(lock(&cache).len(), 1);
    }

    #[test]
    fn rewrite_is_a_new_key_and_next_lookup_recomputes() {
        // The freshness contract at the LRU level: a same-size rewrite with
        // a distinct mtime is a NEW stat identity, so the next poll cannot
        // answer from the old entry.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checkpoint.json");
        std::fs::write(&path, b"{\"v\":1}").unwrap();
        let key = identity_of(&path);
        let cache: Mutex<Lru<ContentStatIdentity, Arc<String>>> =
            Mutex::new(Lru::new(4, Duration::from_secs(60)));
        let first = cached_or_compute(&cache, key.clone(), || Arc::new("v1".to_string()));
        assert_eq!(&*first, "v1");

        // Same size, new mtime: the normal engine rewrite shape. The mtime
        // is set deterministically (no sleep race on coarse clocks).
        std::fs::write(&path, b"{\"v\":2}").unwrap();
        bump_mtime(&path);
        let key2 = identity_of(&path);
        assert_ne!(key, key2, "rewrite must change the stat identity");
        let second = cached_or_compute(&cache, key2, || Arc::new("v2".to_string()));
        assert_eq!(&*second, "v2", "new key must recompute, not serve v1");
    }

    /// Two-thread rendezvous with a timeout: a compute closure enters and
    /// waits for the sibling. If the global cache lock were held across the
    /// producer (the pre-#1610 bug), the first closure would time out waiting
    /// for the second and the test would fail cleanly instead of hanging.
    struct TwoPartyGate {
        state: (Mutex<usize>, std::sync::Condvar),
    }

    impl TwoPartyGate {
        fn new() -> Self {
            Self {
                state: (Mutex::new(0), std::sync::Condvar::new()),
            }
        }

        fn arrive_and_wait_for_two(&self) -> bool {
            let (lock, cv) = &self.state;
            let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
            *count += 1;
            cv.notify_all();
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                if *count >= 2 {
                    return true;
                }
                let now = std::time::Instant::now();
                if now >= deadline {
                    return false;
                }
                let (guard, timeout) = cv
                    .wait_timeout(count, deadline - now)
                    .unwrap_or_else(|e| e.into_inner());
                count = guard;
                if timeout.timed_out() && *count < 2 {
                    return false;
                }
            }
        }
    }

    /// Cold misses on DISTINCT keys must compute concurrently: holding the
    /// cache mutex across the producer serialized every poller behind one
    /// slow parse. Both producers rendezvous while inside their closure; if
    /// the lock serialized them, the first would time out (overlapped=false).
    #[test]
    fn concurrent_misses_for_distinct_keys_compute_off_the_lock() {
        let cache: Mutex<Lru<u64, (u64, bool)>> = Mutex::new(Lru::new(4, Duration::from_secs(60)));
        let gate = Arc::new(TwoPartyGate::new());
        let results: Vec<(u64, bool)> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2u64)
                .map(|key| {
                    let gate = Arc::clone(&gate);
                    let cache = &cache;
                    scope.spawn(move || {
                        cached_or_compute(cache, key, || {
                            let overlapped = gate.arrive_and_wait_for_two();
                            (key, overlapped)
                        })
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("compute thread"))
                .collect()
        });
        for (key, overlapped) in &results {
            assert!(
                *overlapped,
                "cold miss for key {key} waited on the global cache lock while another key computed"
            );
        }
        assert_eq!(lock(&cache).len(), 2);
    }

    /// Concurrent misses on the SAME key may duplicate the parse (accepted),
    /// but the double-check keeps one cached value: both callers return the
    /// same value (the one first inserted) and the LRU holds a single entry.
    #[test]
    fn concurrent_same_key_misses_return_one_cached_value() {
        let cache: Mutex<Lru<u64, u64>> = Mutex::new(Lru::new(4, Duration::from_secs(60)));
        let gate = Arc::new(TwoPartyGate::new());
        let results: Vec<u64> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2u64)
                .map(|id| {
                    let gate = Arc::clone(&gate);
                    let cache = &cache;
                    scope.spawn(move || {
                        cached_or_compute(cache, 7u64, || {
                            gate.arrive_and_wait_for_two();
                            id + 100
                        })
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("compute thread"))
                .collect()
        });
        assert_eq!(
            results[0], results[1],
            "the second finisher must return the already-cached value"
        );
        assert_eq!(
            lock(&cache).len(),
            1,
            "double-check must keep one entry for the same key"
        );
        let cached = cached_or_compute(&cache, 7u64, || panic!("hit must not recompute"));
        assert_eq!(
            cached, results[0],
            "cache must hold the value both callers saw"
        );
    }

    /// The workflow key must churn when the host snapshot text changes and
    /// when either snapshot file is rewritten — the invalidation surface
    /// for the workflow/DAG cache.
    #[test]
    fn workflow_key_tracks_text_and_file_identity() {
        let dir = tempfile::tempdir().unwrap();
        let wd = dir.path().to_str().unwrap().to_string();
        let oxo = dir.path().join(".oxo-flow");
        std::fs::create_dir_all(&oxo).unwrap();
        let snap_a = "[workflow]\nname = \"a\"\nversion = \"1\"\n";
        let k1 = workflow_key(snap_a, Some(&wd));
        let k1_again = workflow_key(snap_a, Some(&wd));
        assert_eq!(k1, k1_again, "unchanged inputs → stable key");

        // Same text, same workdir, rewritten resolved snapshot → new key.
        let resolved = oxo.join("resolved-workflow.oxoflow");
        std::fs::write(&resolved, snap_a).unwrap();
        let k2 = workflow_key(snap_a, Some(&wd));
        assert_ne!(k1, k2, "resolved-snapshot rewrite must churn the key");

        // Same files, different host text → new key.
        let snap_b = "[workflow]\nname = \"b\"\nversion = \"1\"\n";
        let k3 = workflow_key(snap_b, Some(&wd));
        assert_ne!(k2, k3, "host-text change must churn the key");

        // Rewrite workflow.oxoflow → new key even though the resolved
        // snapshot is the source that parses.
        std::fs::write(dir.path().join("workflow.oxoflow"), snap_a).unwrap();
        let k4 = workflow_key(snap_a, Some(&wd));
        assert_ne!(k2, k4, "workdir workflow rewrite must churn the key");

        // No workdir: text-only key.
        assert_ne!(
            workflow_key(snap_a, None),
            workflow_key(snap_b, None),
            "text-only keys still separate texts"
        );
    }

    #[test]
    #[cfg(unix)]
    fn non_regular_checkpoint_path_is_refused_every_poll_and_not_cached() {
        // The OPT-05 gate must stay upstream of the cache: a planted FIFO
        // at the checkpoint path is refused (typed error) on EVERY call,
        // and nothing enters any cache as a "failure".
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join(".oxo-flow").join("checkpoint.json");
        std::fs::create_dir_all(fifo.parent().unwrap()).unwrap();
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo must exist on unix");
        assert!(status.success(), "mkfifo failed");

        // The global cache is shared by sibling tests in this binary, so
        // assert a DELTA: a refused FIFO path must not add anything.
        let before_cp = lock(&POLL_CACHE.checkpoints).len();
        let before_raw = lock(&POLL_CACHE.raw_nodes).len();
        for _ in 0..3 {
            let res = cached_node_statuses(dir.path(), "completed");
            assert!(res.is_err(), "FIFO checkpoint must error every poll");
        }
        assert_eq!(
            lock(&POLL_CACHE.checkpoints).len(),
            before_cp,
            "a refused FIFO must not populate the checkpoint cache"
        );
        assert_eq!(
            lock(&POLL_CACHE.raw_nodes).len(),
            before_raw,
            "a refused FIFO must not populate the node cache"
        );
    }

    #[test]
    fn missing_checkpoint_is_never_cached_but_stays_ok() {
        let dir = tempfile::tempdir().unwrap();
        // The global cache is shared by sibling tests in this binary — the
        // contract asserted here is that THIS shape inserts nothing.
        let before = lock(&POLL_CACHE.raw_nodes).len();
        for _ in 0..2 {
            let res = cached_node_statuses(dir.path(), "completed").unwrap();
            assert!(!res.cacheable);
            assert!(res.checkpoint.is_none());
            assert!(res.items.is_empty());
        }
        assert_eq!(
            lock(&POLL_CACHE.raw_nodes).len(),
            before,
            "a missing checkpoint must not populate the node cache"
        );
    }

    /// Byte-identity of the cached derivation: two polls against an
    /// unchanged checkpoint return vector-equal items (the cached Arc and
    /// a fresh derivation agree field for field).
    #[test]
    fn cached_items_are_identical_across_polls() {
        let dir = tempfile::tempdir().unwrap();
        let oxo = dir.path().join(".oxo-flow");
        std::fs::create_dir_all(&oxo).unwrap();
        std::fs::write(
            oxo.join("checkpoint.json"),
            r#"{
                "completed_rules": ["fastqc", "align"],
                "failed_rules": [],
                "benchmarks": {
                    "fastqc": {"rule": "fastqc", "wall_time_secs": 1.5, "retries": 0},
                    "align": {"rule": "align", "wall_time_secs": 2.0, "retries": 0}
                }
            }"#,
        )
        .unwrap();

        let first = cached_node_statuses(dir.path(), "completed").unwrap();
        assert!(first.cacheable);
        let second = cached_node_statuses(dir.path(), "completed").unwrap();
        assert_eq!(first.items.len(), second.items.len());
        for (a, b) in first.items.iter().zip(second.items.iter()) {
            assert_eq!(a.rule, b.rule);
            assert_eq!(a.status, b.status);
            assert_eq!(a.started_at, b.started_at);
            assert_eq!(a.duration_ms, b.duration_ms);
            assert_eq!(a.exit_code, b.exit_code);
        }

        // And the merged cache agrees with an uncache-forced merge.
        let snapshot = "[workflow]\nname = \"t\"\nversion = \"1\"\n[[rules]]\nname = \"fastqc\"\noutput = [\"a\"]\nshell = \"true\"\n[[rules]]\nname = \"align\"\ninput = [\"a\"]\noutput = [\"b\"]\nshell = \"true\"\n";
        let wd = dir.path().to_str().unwrap().to_string();
        let merged = cached_merged_nodes(dir.path(), "completed", snapshot, Some(&wd)).unwrap();
        let direct = checkpoint_status::with_all_rules_slice(
            &first.items,
            &[("fastqc".into()), ("align".into())],
        );
        assert_eq!(merged.len(), direct.len());
        for (a, b) in merged.iter().zip(direct.iter()) {
            assert_eq!(a.rule, b.rule);
            assert_eq!(a.status, b.status);
        }
    }

    /// A same-size checkpoint rewrite must be visible on the NEXT poll
    /// even inside the one-second TTL window (nanosecond identity, not the
    /// TTL, is what invalidates on local filesystems).
    #[test]
    fn rewrite_is_visible_on_the_next_poll_within_the_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let oxo = dir.path().join(".oxo-flow");
        std::fs::create_dir_all(&oxo).unwrap();
        let path = oxo.join("checkpoint.json");
        std::fs::write(
            &path,
            r#"{"completed_rules": ["r1"], "failed_rules": [], "benchmarks": {}}"#,
        )
        .unwrap();

        let first = cached_node_statuses(dir.path(), "completed").unwrap();
        let rules_v1: Vec<&str> = first.items.iter().map(|i| i.rule.as_str()).collect();
        assert_eq!(rules_v1, ["r1"]);

        // Same byte size ("r1" → "r2"), deterministically distinct mtime —
        // the engine's own writes also swap the inode via atomic rename;
        // here mtime alone must already invalidate.
        std::fs::write(
            &path,
            r#"{"completed_rules": ["r2"], "failed_rules": [], "benchmarks": {}}"#,
        )
        .unwrap();
        bump_mtime(&path);

        let second = cached_node_statuses(dir.path(), "completed").unwrap();
        let rules_v2: Vec<&str> = second.items.iter().map(|i| i.rule.as_str()).collect();
        assert_eq!(rules_v2, ["r2"], "rewrite must be visible on the next poll");
    }
}
