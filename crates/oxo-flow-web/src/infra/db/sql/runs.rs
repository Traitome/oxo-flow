//! Shared SQL builders for the runs lifecycle (issue #1490 P2 / Wave C3).
//!
//! These statements were hand-mirrored between `sqlite.rs` and `postgres.rs`
//! with only the bind markers differing. Each builder here produces the same
//! SQL text both backends used, rendered for the requested [`SqlDialect`];
//! callers keep their existing bind values and order.

use super::{SqlDialect, placeholder_list};
use crate::infra::db::models;

/// Columns written by every run insert (plain and guarded), in bind order.
///
/// Both the guarded insert and the plain `create_run` insert are built from
/// this one list, so a column added to one path cannot silently drift from
/// the other (audit RB-02).
///
/// The trailing `owner_instance`/`heartbeat_at` pair is the owner lease
/// (issue #1402): every insert is owned by the inserting process and starts
/// heartbeating immediately, so a run whose owning web process dies can be
/// reclaimed by another instance after the lease TTL expires. Both columns
/// are nullable only for rows written before the lease migration.
pub(crate) const RUN_INSERT_COLUMNS: &str = "id, user_id, pipeline_id, pipeline_snapshot, \
     workflow_name, status, phase, dry_run, pid, workdir, config_overrides, \
     artifacts_incomplete, cluster_id, started_at, finished_at, created_at, \
     owner_instance, heartbeat_at";

/// Run statuses that count as live for admission and lease guards.
pub(crate) const RUN_LIVE_STATUSES_SQL: &str = "('queued', 'running', 'paused')";

/// Run statuses that are terminal — final and never overwritable.
///
/// Must agree with [`models::is_terminal_run_status`], the Rust predicate the
/// handlers use; `terminal_status_list_matches_the_rust_predicate` pins the
/// agreement so the SQL filter cannot drift from the code.
pub(crate) const RUN_TERMINAL_STATUSES_SQL: &str = "('completed', 'failed', 'cancelled')";

/// Number of bound values in [`RUN_INSERT_COLUMNS`], derived from the one
/// list so the placeholders and the binds cannot drift when a column is
/// added.
fn run_insert_value_count() -> usize {
    RUN_INSERT_COLUMNS.split(',').count()
}

/// Build the unguarded run insert used by `create_run`.
pub(crate) fn plain_run_insert_sql(dialect: SqlDialect) -> String {
    let values = placeholder_list(dialect, 1, run_insert_value_count());
    format!("INSERT INTO runs ({RUN_INSERT_COLUMNS}) VALUES ({values})")
}

/// Build the guarded run insert shared by the workdir and pipeline claims.
///
/// The insert names the row values followed by one guard value; the statement
/// only lands while no live run matches `guard_column`. `placeholder(i)`
/// yields the dialect's bind marker for the 1-based i-th canonical value (see
/// [`SqlDialect`]).
///
/// The `NOT EXISTS` predicate handles the ordinary case; the `ON CONFLICT DO
/// NOTHING` clause is what makes the claim atomic under PostgreSQL READ
/// COMMITTED, where two concurrent transactions can both evaluate
/// `NOT EXISTS` before either commits. It relies on the partial unique
/// indexes below (created by both schema bootstraps):
///
/// - `idx_runs_live_pipeline` on `runs(pipeline_id)` where the run is live,
/// - `idx_runs_live_workdir` on `runs(workdir)` where the run is live.
///
/// A loser inserts zero rows either way and callers map that to the
/// documented `409 RUN_NOT_TERMINAL`.
pub(crate) fn guarded_run_insert_sql(dialect: SqlDialect, guard_column: &str) -> String {
    let value_count = run_insert_value_count();
    let values = placeholder_list(dialect, 1, value_count);
    // The guard value is bound after every row value.
    let guard = dialect.placeholder(value_count + 1);
    format!(
        "INSERT INTO runs ({RUN_INSERT_COLUMNS}) SELECT {values} WHERE NOT EXISTS \
         (SELECT 1 FROM runs WHERE {guard_column} = {guard} AND status IN {RUN_LIVE_STATUSES_SQL}) \
         ON CONFLICT DO NOTHING"
    )
}

/// Timestamp behavior of a run status write, derived from the target status
/// by the ONE classifier both backends use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunStatusWrite {
    /// Target is terminal: stamp `finished_at`.
    Terminal,
    /// Target is `running`: fill `started_at` only when absent, so a
    /// pause/resume keeps the original start time and duration math reflects
    /// the whole run, not the last segment.
    Starting,
    /// Any other live transition: move status/phase only.
    Other,
}

impl RunStatusWrite {
    /// Classify a target status. Terminal takes precedence over `running`
    /// (`models::is_terminal_run_status` is the shared terminal definition).
    pub(crate) fn for_target(target: &str) -> Self {
        if models::is_terminal_run_status(target) {
            Self::Terminal
        } else if target == "running" {
            Self::Starting
        } else {
            Self::Other
        }
    }
}

/// Build the unconditional status update used by `update_run_status`.
pub(crate) fn update_run_status_sql(dialect: SqlDialect, write: RunStatusWrite) -> String {
    let status = dialect.placeholder(1);
    let phase = dialect.placeholder(2);
    match write {
        RunStatusWrite::Terminal => format!(
            "UPDATE runs SET status = {status}, phase = {phase}, finished_at = {} WHERE id = {}",
            dialect.placeholder(3),
            dialect.placeholder(4)
        ),
        RunStatusWrite::Starting => format!(
            "UPDATE runs SET status = {status}, phase = {phase}, \
             started_at = COALESCE(started_at, {}) WHERE id = {}",
            dialect.placeholder(3),
            dialect.placeholder(4)
        ),
        RunStatusWrite::Other => format!(
            "UPDATE runs SET status = {status}, phase = {phase} WHERE id = {}",
            dialect.placeholder(3)
        ),
    }
}

/// Build the compare-and-set status update used by `transition_run_status`
/// (RB-07 / #1256).
///
/// Bind order: target status, phase, the optional timestamp (terminal or
/// `running` target), id, then the `origin_count` admissible origins — the
/// same order both backends have always bound.
pub(crate) fn transition_run_status_sql(
    dialect: SqlDialect,
    write: RunStatusWrite,
    origin_count: usize,
) -> String {
    debug_assert!(origin_count > 0, "transition_run_status needs a from set");
    let (prefix, marks_start) = match write {
        RunStatusWrite::Terminal => (
            format!(
                "UPDATE runs SET status = {}, phase = {}, finished_at = {} \
                 WHERE id = {} AND status IN (",
                dialect.placeholder(1),
                dialect.placeholder(2),
                dialect.placeholder(3),
                dialect.placeholder(4)
            ),
            5,
        ),
        RunStatusWrite::Starting => (
            format!(
                "UPDATE runs SET status = {}, phase = {}, \
                 started_at = COALESCE(started_at, {}) \
                 WHERE id = {} AND status IN (",
                dialect.placeholder(1),
                dialect.placeholder(2),
                dialect.placeholder(3),
                dialect.placeholder(4)
            ),
            5,
        ),
        RunStatusWrite::Other => (
            format!(
                "UPDATE runs SET status = {}, phase = {} WHERE id = {} AND status IN (",
                dialect.placeholder(1),
                dialect.placeholder(2),
                dialect.placeholder(3)
            ),
            4,
        ),
    };
    format!(
        "{prefix}{})",
        placeholder_list(dialect, marks_start, origin_count)
    )
}

/// Build the first-terminal-write-wins update (`record_run_terminal`).
pub(crate) fn record_run_terminal_sql(dialect: SqlDialect) -> String {
    format!(
        "UPDATE runs SET status = {}, phase = {}, finished_at = {} \
         WHERE id = {} AND status NOT IN {RUN_TERMINAL_STATUSES_SQL}",
        dialect.placeholder(1),
        dialect.placeholder(2),
        dialect.placeholder(3),
        dialect.placeholder(4)
    )
}

/// Build the queued-only spawner transition (`mark_run_running`).
///
/// The spawner also (re)takes ownership: a queued row created before the
/// lease migration, or inserted by a previous process in a rolling upgrade,
/// is adopted by the process that actually starts the CLI (issue #1402).
pub(crate) fn mark_run_running_sql(dialect: SqlDialect) -> String {
    format!(
        "UPDATE runs SET status = 'running', phase = 'executing', started_at = {}, \
         owner_instance = {}, heartbeat_at = {} WHERE id = {} AND status = 'queued'",
        dialect.placeholder(1),
        dialect.placeholder(2),
        dialect.placeholder(3),
        dialect.placeholder(4)
    )
}

/// Build the owner-lease claim used by crash recovery (`claim_run_owner`).
///
/// Only an unowned row, a row this instance already owns, or a row whose
/// heartbeat is older than `stale_before` may be claimed. The instance id is
/// referenced twice; PostgreSQL reuses `$1`, SQLite receives it as two `?`
/// binds (matching each driver's historical bind count).
pub(crate) fn claim_run_owner_sql(dialect: SqlDialect) -> String {
    let instance = dialect.placeholder(1);
    format!(
        "UPDATE runs SET owner_instance = {instance}, heartbeat_at = {} \
         WHERE id = {} AND status IN {RUN_LIVE_STATUSES_SQL} \
           AND (owner_instance IS NULL OR owner_instance = {instance} \
                OR heartbeat_at IS NULL OR heartbeat_at < {})",
        dialect.placeholder(2),
        dialect.placeholder(3),
        dialect.placeholder(4)
    )
}

/// Build the heartbeat renewal for a non-empty batch of `run_count` runs.
pub(crate) fn heartbeat_runs_sql(dialect: SqlDialect, run_count: usize) -> String {
    debug_assert!(run_count > 0, "heartbeat_runs skips an empty batch");
    format!(
        "UPDATE runs SET heartbeat_at = {} \
         WHERE owner_instance = {} AND status IN {RUN_LIVE_STATUSES_SQL} \
           AND id IN ({})",
        dialect.placeholder(1),
        dialect.placeholder(2),
        placeholder_list(dialect, 3, run_count)
    )
}

/// Build the stale-lease scan used by the reaper (`stale_run_leases`).
///
/// `heartbeat_at` is always written by `run_lease::heartbeat_timestamp` (UTC
/// RFC 3339 with a fixed `+00:00` suffix), so lexicographic ordering is
/// chronological ordering here. Self-owned rows are included; the reaper
/// filters the ones it is still monitoring.
pub(crate) fn stale_run_leases_sql(dialect: SqlDialect) -> String {
    format!(
        "SELECT id, status, workdir, owner_instance, heartbeat_at, started_at FROM runs \
         WHERE status IN {RUN_LIVE_STATUSES_SQL} \
           AND owner_instance IS NOT NULL \
           AND heartbeat_at IS NOT NULL AND heartbeat_at < {} \
         ORDER BY heartbeat_at ASC LIMIT {}",
        dialect.placeholder(1),
        dialect.placeholder(2)
    )
}

/// Build the run-by-id lookup (`get_run`).
pub(crate) fn get_run_sql(dialect: SqlDialect) -> String {
    format!("SELECT * FROM runs WHERE id = {}", dialect.placeholder(1))
}

/// Build the run-pid lookup (`get_run_pid`).
pub(crate) fn get_run_pid_sql(dialect: SqlDialect) -> String {
    format!("SELECT pid FROM runs WHERE id = {}", dialect.placeholder(1))
}

/// Build the pid update (`update_run_pid`).
pub(crate) fn update_run_pid_sql(dialect: SqlDialect) -> String {
    format!(
        "UPDATE runs SET pid = {} WHERE id = {}",
        dialect.placeholder(1),
        dialect.placeholder(2)
    )
}

/// Build the cancellation probe (`is_run_cancelled`).
pub(crate) fn is_run_cancelled_sql(dialect: SqlDialect) -> String {
    format!(
        "SELECT COUNT(*) FROM runs WHERE id = {} AND status = 'cancelled'",
        dialect.placeholder(1)
    )
}

/// Build the status-agnostic artifact-note update
/// (`record_artifacts_incomplete`, issue #1112 / audit RB-05).
pub(crate) fn record_artifacts_incomplete_sql(dialect: SqlDialect) -> String {
    format!(
        "UPDATE runs SET artifacts_incomplete = {} WHERE id = {}",
        dialect.placeholder(1),
        dialect.placeholder(2)
    )
}

/// Build the compensating run-row delete (`delete_run`, RB-03 / #1131).
pub(crate) fn delete_run_sql(dialect: SqlDialect) -> String {
    format!("DELETE FROM runs WHERE id = {}", dialect.placeholder(1))
}

#[cfg(test)]
mod sql_text_tests {
    use super::*;

    fn norm(sql: &str) -> String {
        sql.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn assert_sql(actual: String, expected: &str) {
        assert_eq!(norm(&actual), norm(expected));
    }

    #[test]
    fn run_insert_columns_are_the_documented_bind_order() {
        assert_eq!(
            RUN_INSERT_COLUMNS,
            "id, user_id, pipeline_id, pipeline_snapshot, workflow_name, status, phase, \
             dry_run, pid, workdir, config_overrides, artifacts_incomplete, cluster_id, \
             started_at, finished_at, created_at, owner_instance, heartbeat_at"
        );
        assert_eq!(RUN_INSERT_COLUMNS.split(',').count(), 18);
    }

    #[test]
    fn live_status_list_is_the_documented_set() {
        assert_eq!(RUN_LIVE_STATUSES_SQL, "('queued', 'running', 'paused')");
    }

    #[test]
    fn terminal_status_list_matches_the_rust_predicate() {
        assert_eq!(
            RUN_TERMINAL_STATUSES_SQL,
            "('completed', 'failed', 'cancelled')"
        );
        for status in [
            "",
            "queued",
            "running",
            "paused",
            "completed",
            "failed",
            "cancelled",
            "success",
        ] {
            let listed = RUN_TERMINAL_STATUSES_SQL.contains(&format!("'{status}'"));
            assert_eq!(
                listed,
                models::is_terminal_run_status(status),
                "status {status:?}"
            );
        }
    }

    #[test]
    fn plain_insert_renders_each_value_once_in_column_order() {
        assert_sql(
            plain_run_insert_sql(SqlDialect::Sqlite),
            "INSERT INTO runs (id, user_id, pipeline_id, pipeline_snapshot, workflow_name, \
             status, phase, dry_run, pid, workdir, config_overrides, artifacts_incomplete, \
             cluster_id, started_at, finished_at, created_at, owner_instance, heartbeat_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        );
        assert_sql(
            plain_run_insert_sql(SqlDialect::Postgres),
            "INSERT INTO runs (id, user_id, pipeline_id, pipeline_snapshot, workflow_name, \
             status, phase, dry_run, pid, workdir, config_overrides, artifacts_incomplete, \
             cluster_id, started_at, finished_at, created_at, owner_instance, heartbeat_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, \
             $16, $17, $18)",
        );
    }

    #[test]
    fn guarded_insert_binds_the_guard_after_the_row_values() {
        assert_sql(
            guarded_run_insert_sql(SqlDialect::Sqlite, "workdir"),
            "INSERT INTO runs (id, user_id, pipeline_id, pipeline_snapshot, workflow_name, \
             status, phase, dry_run, pid, workdir, config_overrides, artifacts_incomplete, \
             cluster_id, started_at, finished_at, created_at, owner_instance, heartbeat_at) \
             SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ? \
             WHERE NOT EXISTS (SELECT 1 FROM runs WHERE workdir = ? \
             AND status IN ('queued', 'running', 'paused')) ON CONFLICT DO NOTHING",
        );
        assert_sql(
            guarded_run_insert_sql(SqlDialect::Postgres, "pipeline_id"),
            "INSERT INTO runs (id, user_id, pipeline_id, pipeline_snapshot, workflow_name, \
             status, phase, dry_run, pid, workdir, config_overrides, artifacts_incomplete, \
             cluster_id, started_at, finished_at, created_at, owner_instance, heartbeat_at) \
             SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, \
             $16, $17, $18 \
             WHERE NOT EXISTS (SELECT 1 FROM runs WHERE pipeline_id = $19 \
             AND status IN ('queued', 'running', 'paused')) ON CONFLICT DO NOTHING",
        );
    }

    #[test]
    fn status_write_classification_shares_the_terminal_predicate() {
        assert_eq!(
            RunStatusWrite::for_target("completed"),
            RunStatusWrite::Terminal
        );
        assert_eq!(
            RunStatusWrite::for_target("failed"),
            RunStatusWrite::Terminal
        );
        assert_eq!(
            RunStatusWrite::for_target("cancelled"),
            RunStatusWrite::Terminal
        );
        assert_eq!(
            RunStatusWrite::for_target("running"),
            RunStatusWrite::Starting
        );
        assert_eq!(RunStatusWrite::for_target("paused"), RunStatusWrite::Other);
        assert_eq!(RunStatusWrite::for_target("queued"), RunStatusWrite::Other);
    }

    #[test]
    fn update_run_status_renders_all_three_timestamp_shapes() {
        assert_sql(
            update_run_status_sql(SqlDialect::Sqlite, RunStatusWrite::Terminal),
            "UPDATE runs SET status = ?, phase = ?, finished_at = ? WHERE id = ?",
        );
        assert_sql(
            update_run_status_sql(SqlDialect::Sqlite, RunStatusWrite::Starting),
            "UPDATE runs SET status = ?, phase = ?, \
             started_at = COALESCE(started_at, ?) WHERE id = ?",
        );
        assert_sql(
            update_run_status_sql(SqlDialect::Sqlite, RunStatusWrite::Other),
            "UPDATE runs SET status = ?, phase = ? WHERE id = ?",
        );
        assert_sql(
            update_run_status_sql(SqlDialect::Postgres, RunStatusWrite::Terminal),
            "UPDATE runs SET status = $1, phase = $2, finished_at = $3 WHERE id = $4",
        );
        assert_sql(
            update_run_status_sql(SqlDialect::Postgres, RunStatusWrite::Starting),
            "UPDATE runs SET status = $1, phase = $2, \
             started_at = COALESCE(started_at, $3) WHERE id = $4",
        );
        assert_sql(
            update_run_status_sql(SqlDialect::Postgres, RunStatusWrite::Other),
            "UPDATE runs SET status = $1, phase = $2 WHERE id = $3",
        );
    }

    #[test]
    fn transition_run_status_renders_all_shapes_and_marks() {
        // The shape from the issue's example (sqlite.rs:1532 / postgres.rs:1297):
        // a non-terminal, non-running target.
        assert_sql(
            transition_run_status_sql(SqlDialect::Sqlite, RunStatusWrite::Other, 2),
            "UPDATE runs SET status = ?, phase = ? WHERE id = ? AND status IN (?, ?)",
        );
        assert_sql(
            transition_run_status_sql(SqlDialect::Postgres, RunStatusWrite::Other, 2),
            "UPDATE runs SET status = $1, phase = $2 WHERE id = $3 AND status IN ($4, $5)",
        );
        assert_sql(
            transition_run_status_sql(SqlDialect::Sqlite, RunStatusWrite::Terminal, 1),
            "UPDATE runs SET status = ?, phase = ?, finished_at = ? \
             WHERE id = ? AND status IN (?)",
        );
        assert_sql(
            transition_run_status_sql(SqlDialect::Postgres, RunStatusWrite::Terminal, 3),
            "UPDATE runs SET status = $1, phase = $2, finished_at = $3 \
             WHERE id = $4 AND status IN ($5, $6, $7)",
        );
        assert_sql(
            transition_run_status_sql(SqlDialect::Sqlite, RunStatusWrite::Starting, 2),
            "UPDATE runs SET status = ?, phase = ?, \
             started_at = COALESCE(started_at, ?) \
             WHERE id = ? AND status IN (?, ?)",
        );
        assert_sql(
            transition_run_status_sql(SqlDialect::Postgres, RunStatusWrite::Starting, 2),
            "UPDATE runs SET status = $1, phase = $2, \
             started_at = COALESCE(started_at, $3) \
             WHERE id = $4 AND status IN ($5, $6)",
        );
    }

    #[test]
    fn record_run_terminal_uses_the_shared_terminal_list() {
        assert_sql(
            record_run_terminal_sql(SqlDialect::Sqlite),
            "UPDATE runs SET status = ?, phase = ?, finished_at = ? \
             WHERE id = ? AND status NOT IN ('completed', 'failed', 'cancelled')",
        );
        assert_sql(
            record_run_terminal_sql(SqlDialect::Postgres),
            "UPDATE runs SET status = $1, phase = $2, finished_at = $3 \
             WHERE id = $4 AND status NOT IN ('completed', 'failed', 'cancelled')",
        );
    }

    #[test]
    fn mark_run_running_keeps_the_queued_guard_and_lease_binds() {
        assert_sql(
            mark_run_running_sql(SqlDialect::Sqlite),
            "UPDATE runs SET status = 'running', phase = 'executing', started_at = ?, \
             owner_instance = ?, heartbeat_at = ? WHERE id = ? AND status = 'queued'",
        );
        assert_sql(
            mark_run_running_sql(SqlDialect::Postgres),
            "UPDATE runs SET status = 'running', phase = 'executing', started_at = $1, \
             owner_instance = $2, heartbeat_at = $3 WHERE id = $4 AND status = 'queued'",
        );
    }

    #[test]
    fn claim_run_owner_reuses_the_instance_bind_on_postgres_only() {
        assert_sql(
            claim_run_owner_sql(SqlDialect::Sqlite),
            "UPDATE runs SET owner_instance = ?, heartbeat_at = ? \
             WHERE id = ? AND status IN ('queued', 'running', 'paused') \
               AND (owner_instance IS NULL OR owner_instance = ? \
                    OR heartbeat_at IS NULL OR heartbeat_at < ?)",
        );
        assert_sql(
            claim_run_owner_sql(SqlDialect::Postgres),
            "UPDATE runs SET owner_instance = $1, heartbeat_at = $2 \
             WHERE id = $3 AND status IN ('queued', 'running', 'paused') \
               AND (owner_instance IS NULL OR owner_instance = $1 \
                    OR heartbeat_at IS NULL OR heartbeat_at < $4)",
        );
    }

    #[test]
    fn heartbeat_runs_numbers_the_id_marks_after_the_fixed_binds() {
        assert_sql(
            heartbeat_runs_sql(SqlDialect::Sqlite, 2),
            "UPDATE runs SET heartbeat_at = ? \
             WHERE owner_instance = ? AND status IN ('queued', 'running', 'paused') \
               AND id IN (?, ?)",
        );
        assert_sql(
            heartbeat_runs_sql(SqlDialect::Postgres, 2),
            "UPDATE runs SET heartbeat_at = $1 \
             WHERE owner_instance = $2 AND status IN ('queued', 'running', 'paused') \
               AND id IN ($3, $4)",
        );
        assert_sql(
            heartbeat_runs_sql(SqlDialect::Postgres, 1),
            "UPDATE runs SET heartbeat_at = $1 \
             WHERE owner_instance = $2 AND status IN ('queued', 'running', 'paused') \
               AND id IN ($3)",
        );
    }

    #[test]
    fn stale_run_leases_selects_the_reaper_columns_in_order() {
        assert_sql(
            stale_run_leases_sql(SqlDialect::Sqlite),
            "SELECT id, status, workdir, owner_instance, heartbeat_at, started_at FROM runs \
             WHERE status IN ('queued', 'running', 'paused') \
               AND owner_instance IS NOT NULL \
               AND heartbeat_at IS NOT NULL AND heartbeat_at < ? \
             ORDER BY heartbeat_at ASC LIMIT ?",
        );
        assert_sql(
            stale_run_leases_sql(SqlDialect::Postgres),
            "SELECT id, status, workdir, owner_instance, heartbeat_at, started_at FROM runs \
             WHERE status IN ('queued', 'running', 'paused') \
               AND owner_instance IS NOT NULL \
               AND heartbeat_at IS NOT NULL AND heartbeat_at < $1 \
             ORDER BY heartbeat_at ASC LIMIT $2",
        );
    }

    #[test]
    fn single_row_lifecycle_statements_render_both_dialects() {
        assert_sql(
            get_run_sql(SqlDialect::Sqlite),
            "SELECT * FROM runs WHERE id = ?",
        );
        assert_sql(
            get_run_sql(SqlDialect::Postgres),
            "SELECT * FROM runs WHERE id = $1",
        );
        assert_sql(
            get_run_pid_sql(SqlDialect::Sqlite),
            "SELECT pid FROM runs WHERE id = ?",
        );
        assert_sql(
            get_run_pid_sql(SqlDialect::Postgres),
            "SELECT pid FROM runs WHERE id = $1",
        );
        assert_sql(
            update_run_pid_sql(SqlDialect::Sqlite),
            "UPDATE runs SET pid = ? WHERE id = ?",
        );
        assert_sql(
            update_run_pid_sql(SqlDialect::Postgres),
            "UPDATE runs SET pid = $1 WHERE id = $2",
        );
        assert_sql(
            is_run_cancelled_sql(SqlDialect::Sqlite),
            "SELECT COUNT(*) FROM runs WHERE id = ? AND status = 'cancelled'",
        );
        assert_sql(
            is_run_cancelled_sql(SqlDialect::Postgres),
            "SELECT COUNT(*) FROM runs WHERE id = $1 AND status = 'cancelled'",
        );
        assert_sql(
            record_artifacts_incomplete_sql(SqlDialect::Sqlite),
            "UPDATE runs SET artifacts_incomplete = ? WHERE id = ?",
        );
        assert_sql(
            record_artifacts_incomplete_sql(SqlDialect::Postgres),
            "UPDATE runs SET artifacts_incomplete = $1 WHERE id = $2",
        );
        assert_sql(
            delete_run_sql(SqlDialect::Sqlite),
            "DELETE FROM runs WHERE id = ?",
        );
        assert_sql(
            delete_run_sql(SqlDialect::Postgres),
            "DELETE FROM runs WHERE id = $1",
        );
    }

    #[test]
    fn no_builder_embeds_a_value_literal() {
        // Every dynamic value must ride in a bind: the only quoted tokens a
        // builder may emit are the fixed status/phase literals.
        let allowed =
            format!("{RUN_LIVE_STATUSES_SQL}{RUN_TERMINAL_STATUSES_SQL}('running')('executing')");
        for sql in [
            update_run_status_sql(SqlDialect::Sqlite, RunStatusWrite::Terminal),
            transition_run_status_sql(SqlDialect::Postgres, RunStatusWrite::Other, 2),
            record_run_terminal_sql(SqlDialect::Sqlite),
            mark_run_running_sql(SqlDialect::Postgres),
            claim_run_owner_sql(SqlDialect::Sqlite),
            heartbeat_runs_sql(SqlDialect::Postgres, 2),
            stale_run_leases_sql(SqlDialect::Sqlite),
            is_run_cancelled_sql(SqlDialect::Postgres),
        ] {
            for token in sql.split('\'').skip(1).step_by(2) {
                assert!(
                    allowed.contains(&format!("'{token}'")),
                    "unexpected quoted token {token:?} in {sql}"
                );
            }
        }
    }
}
