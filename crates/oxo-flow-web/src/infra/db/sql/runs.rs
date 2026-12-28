//! Shared SQL builders for the runs lifecycle (issue #1490 P2 / Wave C3).
//!
//! These statements were hand-mirrored between `sqlite.rs` and `postgres.rs`
//! with only the bind markers differing. Each builder here produces the same
//! SQL text both backends used, rendered for the requested
//! [`SqlPlaceholder`]; callers keep their existing bind values and order.

use super::{SqlPlaceholder, placeholder_list};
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

/// Render a status set as a quoted SQL `IN (...)` list.
///
/// The values are internal constants, never user input, so direct quoting is
/// safe; a unit test pins the terminal list to the one Rust array.
fn quoted_status_list(statuses: &[&str]) -> String {
    format!(
        "({})",
        statuses
            .iter()
            .map(|status| format!("'{status}'"))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Render the terminal status set ([`models::TERMINAL_RUN_STATUSES`]) as a
/// quoted SQL `IN (...)` list.
///
/// This is the ONE place the terminal set becomes SQL: `record_run_terminal`'s
/// `NOT IN` predicate and the latest-terminal-run lookup both render from the
/// same Rust array, so adding or removing a terminal status is a one-line
/// change that cannot leave a stale SQL literal behind.
pub(crate) fn terminal_statuses_sql() -> String {
    quoted_status_list(&models::TERMINAL_RUN_STATUSES)
}

/// Number of bound values in [`RUN_INSERT_COLUMNS`], derived from the one
/// list so the placeholders and the binds cannot drift when a column is
/// added.
fn run_insert_value_count() -> usize {
    RUN_INSERT_COLUMNS.split(',').count()
}

/// Build the unguarded run insert used by `create_run`.
pub(crate) fn plain_run_insert_sql(dialect: SqlPlaceholder) -> String {
    let values = placeholder_list(dialect, 1, run_insert_value_count());
    format!("INSERT INTO runs ({RUN_INSERT_COLUMNS}) VALUES ({values})")
}

/// Guard column for [`guarded_run_insert_sql`] — the only two scopes the
/// admission guard supports. An enum (not a free-form `&str`) means no caller
/// can interpolate an arbitrary identifier into the statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunGuardColumn {
    Workdir,
    PipelineId,
}

impl RunGuardColumn {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Workdir => "workdir",
            Self::PipelineId => "pipeline_id",
        }
    }
}

/// Build the guarded run insert shared by the workdir and pipeline claims.
///
/// The insert names the row values followed by one guard value; the statement
/// only lands while no live run matches the guard column.
/// [`SqlPlaceholder::placeholder`] yields the dialect's bind marker for the
/// 1-based i-th canonical value.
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
pub(crate) fn guarded_run_insert_sql(dialect: SqlPlaceholder, guard: RunGuardColumn) -> String {
    let value_count = run_insert_value_count();
    let values = placeholder_list(dialect, 1, value_count);
    let guard_column = guard.as_str();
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
pub(crate) fn update_run_status_sql(dialect: SqlPlaceholder, write: RunStatusWrite) -> String {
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
    dialect: SqlPlaceholder,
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
pub(crate) fn record_run_terminal_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "UPDATE runs SET status = {}, phase = {}, finished_at = {} \
         WHERE id = {} AND status NOT IN {}",
        dialect.placeholder(1),
        dialect.placeholder(2),
        dialect.placeholder(3),
        dialect.placeholder(4),
        terminal_statuses_sql()
    )
}

/// Build the latest-terminal-run lookup for a saved pipeline
/// (`get_latest_terminal_run_for_pipeline`). Renders the terminal set from
/// [`models::TERMINAL_RUN_STATUSES`], so it cannot carry a stale copy.
pub(crate) fn latest_terminal_run_for_pipeline_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "SELECT status, finished_at FROM runs WHERE pipeline_id = {} \
         AND status IN {} ORDER BY created_at DESC LIMIT 1",
        dialect.placeholder(1),
        terminal_statuses_sql()
    )
}

/// Build the queued-only spawner transition (`mark_run_running`).
///
/// The spawner also (re)takes ownership: a queued row created before the
/// lease migration, or inserted by a previous process in a rolling upgrade,
/// is adopted by the process that actually starts the CLI (issue #1402).
pub(crate) fn mark_run_running_sql(dialect: SqlPlaceholder) -> String {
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
pub(crate) fn claim_run_owner_sql(dialect: SqlPlaceholder) -> String {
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
pub(crate) fn heartbeat_runs_sql(dialect: SqlPlaceholder, run_count: usize) -> String {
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
pub(crate) fn stale_run_leases_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "SELECT id, status, workdir, owner_instance, heartbeat_at, started_at, user_id FROM runs \
         WHERE status IN {RUN_LIVE_STATUSES_SQL} \
           AND owner_instance IS NOT NULL \
           AND heartbeat_at IS NOT NULL AND heartbeat_at < {} \
         ORDER BY heartbeat_at ASC LIMIT {}",
        dialect.placeholder(1),
        dialect.placeholder(2)
    )
}

/// Build the run-by-id lookup (`get_run`).
pub(crate) fn get_run_sql(dialect: SqlPlaceholder) -> String {
    format!("SELECT * FROM runs WHERE id = {}", dialect.placeholder(1))
}

/// Build the run-pid lookup (`get_run_pid`).
pub(crate) fn get_run_pid_sql(dialect: SqlPlaceholder) -> String {
    format!("SELECT pid FROM runs WHERE id = {}", dialect.placeholder(1))
}

/// Build the pid update (`update_run_pid`).
pub(crate) fn update_run_pid_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "UPDATE runs SET pid = {} WHERE id = {}",
        dialect.placeholder(1),
        dialect.placeholder(2)
    )
}

/// Build the cancellation probe (`is_run_cancelled`).
pub(crate) fn is_run_cancelled_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "SELECT COUNT(*) FROM runs WHERE id = {} AND status = 'cancelled'",
        dialect.placeholder(1)
    )
}

/// Build the status-agnostic artifact-note update
/// (`record_artifacts_incomplete`, issue #1112 / audit RB-05).
pub(crate) fn record_artifacts_incomplete_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "UPDATE runs SET artifacts_incomplete = {} WHERE id = {}",
        dialect.placeholder(1),
        dialect.placeholder(2)
    )
}

/// Build the compensating run-row delete (`delete_run`, RB-03 / #1131).
pub(crate) fn delete_run_sql(dialect: SqlPlaceholder) -> String {
    format!("DELETE FROM runs WHERE id = {}", dialect.placeholder(1))
}

/// Build the other-live-run-on-workdir lookup (`live_run_for_workdir`).
///
/// The admission guard admits at most one live run per workdir
/// (`idx_runs_live_workdir`), and retry / resume-checkpoint / apply-repair
/// successors reuse their predecessor's workdir — so run administration on
/// a terminal predecessor asks this whether a live successor is executing
/// in that workdir before touching it. The live status set is rendered from
/// [`RUN_LIVE_STATUSES_SQL`], the one literal the admission guards use.
pub(crate) fn live_run_for_workdir_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "SELECT id FROM runs WHERE workdir = {} AND status IN {} AND id <> {} LIMIT 1",
        dialect.placeholder(1),
        RUN_LIVE_STATUSES_SQL,
        dialect.placeholder(2)
    )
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
    fn terminal_status_sql_is_rendered_from_the_one_rust_array() {
        let rendered = terminal_statuses_sql();
        // The rendered set is derived from the array, value for value: adding
        // a status to `TERMINAL_RUN_STATUSES` changes the SQL without a second
        // literal to edit.
        let expected = format!(
            "({})",
            models::TERMINAL_RUN_STATUSES
                .iter()
                .map(|status| format!("'{status}'"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert_eq!(rendered, expected);
        assert_eq!(
            rendered.matches('\'').count(),
            models::TERMINAL_RUN_STATUSES.len() * 2,
            "exactly one quoted token per terminal status"
        );
        // Membership in the rendered SQL agrees with the Rust predicate for a
        // broad candidate set — including a status that is NOT terminal today.
        let listed = |status: &str| {
            let token = format!("'{status}'");
            rendered
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split(", ")
                .any(|entry| entry == token)
        };
        for status in [
            "",
            "queued",
            "running",
            "paused",
            "completed",
            "failed",
            "cancelled",
            "success",
            "timed_out",
        ] {
            assert_eq!(
                listed(status),
                models::is_terminal_run_status(status),
                "status {status:?}"
            );
        }
        // Every dependent statement renders the same set.
        assert!(
            record_run_terminal_sql(SqlPlaceholder::QuestionMark)
                .contains(&format!("NOT IN {rendered}")),
            "record_run_terminal must render the shared terminal list"
        );
        assert!(
            latest_terminal_run_for_pipeline_sql(SqlPlaceholder::DollarNumber)
                .contains(&format!("status IN {rendered}")),
            "latest-terminal lookup must render the shared terminal list"
        );
    }

    #[test]
    fn plain_insert_renders_each_value_once_in_column_order() {
        assert_sql(
            plain_run_insert_sql(SqlPlaceholder::QuestionMark),
            "INSERT INTO runs (id, user_id, pipeline_id, pipeline_snapshot, workflow_name, \
             status, phase, dry_run, pid, workdir, config_overrides, artifacts_incomplete, \
             cluster_id, started_at, finished_at, created_at, owner_instance, heartbeat_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        );
        assert_sql(
            plain_run_insert_sql(SqlPlaceholder::DollarNumber),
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
            guarded_run_insert_sql(SqlPlaceholder::QuestionMark, RunGuardColumn::Workdir),
            "INSERT INTO runs (id, user_id, pipeline_id, pipeline_snapshot, workflow_name, \
             status, phase, dry_run, pid, workdir, config_overrides, artifacts_incomplete, \
             cluster_id, started_at, finished_at, created_at, owner_instance, heartbeat_at) \
             SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ? \
             WHERE NOT EXISTS (SELECT 1 FROM runs WHERE workdir = ? \
             AND status IN ('queued', 'running', 'paused')) ON CONFLICT DO NOTHING",
        );
        assert_sql(
            guarded_run_insert_sql(SqlPlaceholder::DollarNumber, RunGuardColumn::PipelineId),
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
    fn guard_column_is_an_enum_not_a_free_form_identifier() {
        // The only interpolated identifier is the guard column; the enum makes
        // the set of possible columns exhaustive and internal.
        assert_eq!(RunGuardColumn::Workdir.as_str(), "workdir");
        assert_eq!(RunGuardColumn::PipelineId.as_str(), "pipeline_id");
        assert!(
            guarded_run_insert_sql(SqlPlaceholder::QuestionMark, RunGuardColumn::Workdir)
                .contains("WHERE NOT EXISTS (SELECT 1 FROM runs WHERE workdir = ?")
        );
        assert!(
            guarded_run_insert_sql(SqlPlaceholder::DollarNumber, RunGuardColumn::PipelineId)
                .contains("WHERE NOT EXISTS (SELECT 1 FROM runs WHERE pipeline_id = $19")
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
            update_run_status_sql(SqlPlaceholder::QuestionMark, RunStatusWrite::Terminal),
            "UPDATE runs SET status = ?, phase = ?, finished_at = ? WHERE id = ?",
        );
        assert_sql(
            update_run_status_sql(SqlPlaceholder::QuestionMark, RunStatusWrite::Starting),
            "UPDATE runs SET status = ?, phase = ?, \
             started_at = COALESCE(started_at, ?) WHERE id = ?",
        );
        assert_sql(
            update_run_status_sql(SqlPlaceholder::QuestionMark, RunStatusWrite::Other),
            "UPDATE runs SET status = ?, phase = ? WHERE id = ?",
        );
        assert_sql(
            update_run_status_sql(SqlPlaceholder::DollarNumber, RunStatusWrite::Terminal),
            "UPDATE runs SET status = $1, phase = $2, finished_at = $3 WHERE id = $4",
        );
        assert_sql(
            update_run_status_sql(SqlPlaceholder::DollarNumber, RunStatusWrite::Starting),
            "UPDATE runs SET status = $1, phase = $2, \
             started_at = COALESCE(started_at, $3) WHERE id = $4",
        );
        assert_sql(
            update_run_status_sql(SqlPlaceholder::DollarNumber, RunStatusWrite::Other),
            "UPDATE runs SET status = $1, phase = $2 WHERE id = $3",
        );
    }

    #[test]
    fn transition_run_status_renders_all_shapes_and_marks() {
        // The shape from the issue's example (sqlite.rs:1532 / postgres.rs:1297):
        // a non-terminal, non-running target.
        assert_sql(
            transition_run_status_sql(SqlPlaceholder::QuestionMark, RunStatusWrite::Other, 2),
            "UPDATE runs SET status = ?, phase = ? WHERE id = ? AND status IN (?, ?)",
        );
        assert_sql(
            transition_run_status_sql(SqlPlaceholder::DollarNumber, RunStatusWrite::Other, 2),
            "UPDATE runs SET status = $1, phase = $2 WHERE id = $3 AND status IN ($4, $5)",
        );
        assert_sql(
            transition_run_status_sql(SqlPlaceholder::QuestionMark, RunStatusWrite::Terminal, 1),
            "UPDATE runs SET status = ?, phase = ?, finished_at = ? \
             WHERE id = ? AND status IN (?)",
        );
        assert_sql(
            transition_run_status_sql(SqlPlaceholder::DollarNumber, RunStatusWrite::Terminal, 3),
            "UPDATE runs SET status = $1, phase = $2, finished_at = $3 \
             WHERE id = $4 AND status IN ($5, $6, $7)",
        );
        assert_sql(
            transition_run_status_sql(SqlPlaceholder::QuestionMark, RunStatusWrite::Starting, 2),
            "UPDATE runs SET status = ?, phase = ?, \
             started_at = COALESCE(started_at, ?) \
             WHERE id = ? AND status IN (?, ?)",
        );
        assert_sql(
            transition_run_status_sql(SqlPlaceholder::DollarNumber, RunStatusWrite::Starting, 2),
            "UPDATE runs SET status = $1, phase = $2, \
             started_at = COALESCE(started_at, $3) \
             WHERE id = $4 AND status IN ($5, $6)",
        );
    }

    #[test]
    fn record_run_terminal_uses_the_shared_terminal_list() {
        // Deriving the expected list from the same renderer means adding a
        // status to `TERMINAL_RUN_STATUSES` needs no second edit here; the
        // renderer itself is pinned against the array above.
        let terminal = terminal_statuses_sql();
        assert_sql(
            record_run_terminal_sql(SqlPlaceholder::QuestionMark),
            &format!(
                "UPDATE runs SET status = ?, phase = ?, finished_at = ? \
                 WHERE id = ? AND status NOT IN {terminal}"
            ),
        );
        assert_sql(
            record_run_terminal_sql(SqlPlaceholder::DollarNumber),
            &format!(
                "UPDATE runs SET status = $1, phase = $2, finished_at = $3 \
                 WHERE id = $4 AND status NOT IN {terminal}"
            ),
        );
    }

    #[test]
    fn mark_run_running_keeps_the_queued_guard_and_lease_binds() {
        assert_sql(
            mark_run_running_sql(SqlPlaceholder::QuestionMark),
            "UPDATE runs SET status = 'running', phase = 'executing', started_at = ?, \
             owner_instance = ?, heartbeat_at = ? WHERE id = ? AND status = 'queued'",
        );
        assert_sql(
            mark_run_running_sql(SqlPlaceholder::DollarNumber),
            "UPDATE runs SET status = 'running', phase = 'executing', started_at = $1, \
             owner_instance = $2, heartbeat_at = $3 WHERE id = $4 AND status = 'queued'",
        );
    }

    #[test]
    fn claim_run_owner_reuses_the_instance_bind_on_postgres_only() {
        assert_sql(
            claim_run_owner_sql(SqlPlaceholder::QuestionMark),
            "UPDATE runs SET owner_instance = ?, heartbeat_at = ? \
             WHERE id = ? AND status IN ('queued', 'running', 'paused') \
               AND (owner_instance IS NULL OR owner_instance = ? \
                    OR heartbeat_at IS NULL OR heartbeat_at < ?)",
        );
        assert_sql(
            claim_run_owner_sql(SqlPlaceholder::DollarNumber),
            "UPDATE runs SET owner_instance = $1, heartbeat_at = $2 \
             WHERE id = $3 AND status IN ('queued', 'running', 'paused') \
               AND (owner_instance IS NULL OR owner_instance = $1 \
                    OR heartbeat_at IS NULL OR heartbeat_at < $4)",
        );
    }

    #[test]
    fn heartbeat_runs_numbers_the_id_marks_after_the_fixed_binds() {
        assert_sql(
            heartbeat_runs_sql(SqlPlaceholder::QuestionMark, 2),
            "UPDATE runs SET heartbeat_at = ? \
             WHERE owner_instance = ? AND status IN ('queued', 'running', 'paused') \
               AND id IN (?, ?)",
        );
        assert_sql(
            heartbeat_runs_sql(SqlPlaceholder::DollarNumber, 2),
            "UPDATE runs SET heartbeat_at = $1 \
             WHERE owner_instance = $2 AND status IN ('queued', 'running', 'paused') \
               AND id IN ($3, $4)",
        );
        assert_sql(
            heartbeat_runs_sql(SqlPlaceholder::DollarNumber, 1),
            "UPDATE runs SET heartbeat_at = $1 \
             WHERE owner_instance = $2 AND status IN ('queued', 'running', 'paused') \
               AND id IN ($3)",
        );
    }

    #[test]
    fn stale_run_leases_selects_the_reaper_columns_in_order() {
        assert_sql(
            stale_run_leases_sql(SqlPlaceholder::QuestionMark),
            "SELECT id, status, workdir, owner_instance, heartbeat_at, started_at, user_id FROM runs \
             WHERE status IN ('queued', 'running', 'paused') \
               AND owner_instance IS NOT NULL \
               AND heartbeat_at IS NOT NULL AND heartbeat_at < ? \
             ORDER BY heartbeat_at ASC LIMIT ?",
        );
        assert_sql(
            stale_run_leases_sql(SqlPlaceholder::DollarNumber),
            "SELECT id, status, workdir, owner_instance, heartbeat_at, started_at, user_id FROM runs \
             WHERE status IN ('queued', 'running', 'paused') \
               AND owner_instance IS NOT NULL \
               AND heartbeat_at IS NOT NULL AND heartbeat_at < $1 \
             ORDER BY heartbeat_at ASC LIMIT $2",
        );
    }

    #[test]
    fn single_row_lifecycle_statements_render_both_dialects() {
        assert_sql(
            get_run_sql(SqlPlaceholder::QuestionMark),
            "SELECT * FROM runs WHERE id = ?",
        );
        assert_sql(
            get_run_sql(SqlPlaceholder::DollarNumber),
            "SELECT * FROM runs WHERE id = $1",
        );
        assert_sql(
            get_run_pid_sql(SqlPlaceholder::QuestionMark),
            "SELECT pid FROM runs WHERE id = ?",
        );
        assert_sql(
            get_run_pid_sql(SqlPlaceholder::DollarNumber),
            "SELECT pid FROM runs WHERE id = $1",
        );
        assert_sql(
            update_run_pid_sql(SqlPlaceholder::QuestionMark),
            "UPDATE runs SET pid = ? WHERE id = ?",
        );
        assert_sql(
            update_run_pid_sql(SqlPlaceholder::DollarNumber),
            "UPDATE runs SET pid = $1 WHERE id = $2",
        );
        assert_sql(
            is_run_cancelled_sql(SqlPlaceholder::QuestionMark),
            "SELECT COUNT(*) FROM runs WHERE id = ? AND status = 'cancelled'",
        );
        assert_sql(
            is_run_cancelled_sql(SqlPlaceholder::DollarNumber),
            "SELECT COUNT(*) FROM runs WHERE id = $1 AND status = 'cancelled'",
        );
        assert_sql(
            record_artifacts_incomplete_sql(SqlPlaceholder::QuestionMark),
            "UPDATE runs SET artifacts_incomplete = ? WHERE id = ?",
        );
        assert_sql(
            record_artifacts_incomplete_sql(SqlPlaceholder::DollarNumber),
            "UPDATE runs SET artifacts_incomplete = $1 WHERE id = $2",
        );
        assert_sql(
            delete_run_sql(SqlPlaceholder::QuestionMark),
            "DELETE FROM runs WHERE id = ?",
        );
        assert_sql(
            delete_run_sql(SqlPlaceholder::DollarNumber),
            "DELETE FROM runs WHERE id = $1",
        );
    }

    #[test]
    fn live_run_for_workdir_selects_the_other_live_run_and_renders_both_dialects() {
        let live = RUN_LIVE_STATUSES_SQL;
        assert_sql(
            live_run_for_workdir_sql(SqlPlaceholder::QuestionMark),
            &format!(
                "SELECT id FROM runs WHERE workdir = ? AND status IN {live} AND id <> ? LIMIT 1"
            ),
        );
        assert_sql(
            live_run_for_workdir_sql(SqlPlaceholder::DollarNumber),
            &format!(
                "SELECT id FROM runs WHERE workdir = $1 AND status IN {live} AND id <> $2 LIMIT 1"
            ),
        );
        // The live set is rendered from the ONE constant the admission
        // guards use — the literal appears once in the statement.
        assert_eq!(
            live_run_for_workdir_sql(SqlPlaceholder::QuestionMark)
                .matches(live)
                .count(),
            1
        );
    }

    #[test]
    fn latest_terminal_run_lookup_renders_both_dialects() {
        let terminal = terminal_statuses_sql();
        assert_sql(
            latest_terminal_run_for_pipeline_sql(SqlPlaceholder::QuestionMark),
            &format!(
                "SELECT status, finished_at FROM runs WHERE pipeline_id = ? \
                 AND status IN {terminal} ORDER BY created_at DESC LIMIT 1"
            ),
        );
        assert_sql(
            latest_terminal_run_for_pipeline_sql(SqlPlaceholder::DollarNumber),
            &format!(
                "SELECT status, finished_at FROM runs WHERE pipeline_id = $1 \
                 AND status IN {terminal} ORDER BY created_at DESC LIMIT 1"
            ),
        );
    }

    #[test]
    fn no_builder_embeds_a_value_literal() {
        // Every dynamic value must ride in a bind: the only quoted tokens a
        // builder may emit are the fixed status/phase literals.
        let allowed = format!(
            "{RUN_LIVE_STATUSES_SQL}{}('running')('executing')",
            terminal_statuses_sql()
        );
        for sql in [
            plain_run_insert_sql(SqlPlaceholder::QuestionMark),
            guarded_run_insert_sql(SqlPlaceholder::DollarNumber, RunGuardColumn::Workdir),
            guarded_run_insert_sql(SqlPlaceholder::QuestionMark, RunGuardColumn::PipelineId),
            update_run_status_sql(SqlPlaceholder::QuestionMark, RunStatusWrite::Terminal),
            transition_run_status_sql(SqlPlaceholder::DollarNumber, RunStatusWrite::Other, 2),
            record_run_terminal_sql(SqlPlaceholder::QuestionMark),
            latest_terminal_run_for_pipeline_sql(SqlPlaceholder::DollarNumber),
            mark_run_running_sql(SqlPlaceholder::DollarNumber),
            claim_run_owner_sql(SqlPlaceholder::QuestionMark),
            heartbeat_runs_sql(SqlPlaceholder::DollarNumber, 2),
            stale_run_leases_sql(SqlPlaceholder::QuestionMark),
            is_run_cancelled_sql(SqlPlaceholder::DollarNumber),
            live_run_for_workdir_sql(SqlPlaceholder::DollarNumber),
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
