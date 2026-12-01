//! Shared SQL builders and post-decode row mapping for durable quota state
//! (RB-09 / issue #1133; issue #1490 P2 / Wave C3).
//!
//! The admission/release statements were hand-mirrored between `sqlite.rs`
//! and `postgres.rs`; the PostgreSQL version additionally reuses bind values
//! (`$2`, `$3`, `$9`), which is exactly what [`SqlPlaceholder`] models. The
//! generated text keeps each backend's historical binds, so callers keep
//! their existing bind sequences.
//!
//! # Coverage
//!
//! The SQL text is unit-tested for both dialects in this module. SQLite
//! behavior runs unconditionally in the storage unit/integration tests
//! (`quota_durable.rs`, the `quota_tests` module in `sqlite.rs`). PostgreSQL
//! behavior is exercised by `tests/postgres_storage_contract.rs` (admission,
//! replay, release, usage, persisted limits, stale reservations), which is
//! gated on `OXO_PG_TEST_URL` and therefore runs in CI, not in a local
//! `make ci` without a PostgreSQL server.

use super::{SqlPlaceholder, placeholder_list, runs::RUN_LIVE_STATUSES_SQL};
use crate::infra::quota::{QuotaConfig, QuotaUsage};

/// Build the reservation insert that doubles as the idempotency gate.
///
/// A run id that is already reserved is a replay, not a second admission.
/// The conflict target is scoped to the one constraint, exactly like the
/// PostgreSQL statement — a bare `INSERT OR IGNORE` would map ANY constraint
/// violation to "replay allowed".
pub(crate) fn reservation_insert_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "INSERT INTO quota_reservations \
         (run_id, user_id, threads, memory_mb, created_at) VALUES ({}) \
         ON CONFLICT (run_id) DO NOTHING",
        placeholder_list(dialect, 1, 5)
    )
}

/// Build the admission increment: ONE statement checks every limit on BOTH
/// paths.
///
/// The `DO UPDATE WHERE` guards the increment against the user's existing
/// row, and the `INSERT … SELECT WHERE` guards the first-ever row (a plain
/// `VALUES` insert would admit an over-limit first run — the exact drift
/// `quota::evaluate` rejects). The condition and the increment cannot be
/// split by a concurrent admission (RB-09).
///
/// Canonical value indexes (shared by both dialects):
///
/// 1. user id, 2. threads, 3. memory MB, 4. now,
/// 5. max concurrent runs (fresh row), 6. max total threads,
/// 7. max total memory MB, 8. max runs per day,
/// 9. rolling-window cutoff, 10–13. the same four limits for the update
///    guard.
///
/// PostgreSQL renders those as `$1`–`$13` (reusing `$2`, `$3` and `$9`);
/// SQLite renders each occurrence as `?`, yielding its historical 17 binds.
pub(crate) fn usage_upsert_sql(dialect: SqlPlaceholder) -> String {
    let user = dialect.placeholder(1);
    let threads = dialect.placeholder(2);
    let memory = dialect.placeholder(3);
    let now = dialect.placeholder(4);
    let max_runs_fresh = dialect.placeholder(5);
    let max_threads_fresh = dialect.placeholder(6);
    let max_memory_fresh = dialect.placeholder(7);
    let max_per_day_fresh = dialect.placeholder(8);
    let cutoff = dialect.placeholder(9);
    let max_runs_update = dialect.placeholder(10);
    let max_threads_update = dialect.placeholder(11);
    let max_memory_update = dialect.placeholder(12);
    let max_per_day_update = dialect.placeholder(13);
    format!(
        "INSERT INTO quota_usage \
         (user_id, active_runs, used_threads, used_memory_mb, runs_today, window_started_at) \
         SELECT {user}, 1, {threads}, {memory}, 1, {now} \
         WHERE 1 <= {max_runs_fresh} \
           AND {threads} <= {max_threads_fresh} \
           AND {memory} <= {max_memory_fresh} \
           AND 1 <= {max_per_day_fresh} \
         ON CONFLICT (user_id) DO UPDATE SET \
             active_runs = quota_usage.active_runs + 1, \
             used_threads = quota_usage.used_threads + EXCLUDED.used_threads, \
             used_memory_mb = quota_usage.used_memory_mb + EXCLUDED.used_memory_mb, \
             runs_today = CASE WHEN quota_usage.window_started_at <= {cutoff} THEN 1 \
                               ELSE quota_usage.runs_today + 1 END, \
             window_started_at = CASE WHEN quota_usage.window_started_at <= {cutoff} \
                                      THEN EXCLUDED.window_started_at \
                                      ELSE quota_usage.window_started_at END \
         WHERE quota_usage.active_runs + 1 <= {max_runs_update} \
           AND quota_usage.used_threads + EXCLUDED.used_threads <= {max_threads_update} \
           AND quota_usage.used_memory_mb + EXCLUDED.used_memory_mb <= {max_memory_update} \
           AND (CASE WHEN quota_usage.window_started_at <= {cutoff} THEN 1 \
                     ELSE quota_usage.runs_today + 1 END) <= {max_per_day_update}"
    )
}

/// Build the reservation lookup + release gate (`DELETE … RETURNING`).
///
/// A concurrent release that already removed the row returns nothing here
/// and must not decrement again. It is the transaction's FIRST statement, so
/// the write lock is taken up front (a read-then-write upgrade can fail with
/// `SQLITE_BUSY_SNAPSHOT` under a concurrent admission in WAL mode).
pub(crate) fn reservation_delete_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "DELETE FROM quota_reservations WHERE run_id = {} \
         RETURNING user_id, threads, memory_mb",
        dialect.placeholder(1)
    )
}

/// Build the counter decrement paired with a released reservation.
///
/// Canonical values: 1. threads, 2. memory MB, 3. user id. PostgreSQL reuses
/// `$1`/`$2` for the two `CASE` comparisons; SQLite binds each occurrence.
pub(crate) fn usage_release_sql(dialect: SqlPlaceholder) -> String {
    let threads = dialect.placeholder(1);
    let memory = dialect.placeholder(2);
    format!(
        "UPDATE quota_usage SET \
             active_runs = CASE WHEN active_runs > 0 THEN active_runs - 1 ELSE 0 END, \
             used_threads = CASE WHEN used_threads >= {threads} \
                                 THEN used_threads - {threads} ELSE 0 END, \
             used_memory_mb = CASE WHEN used_memory_mb >= {memory} \
                                   THEN used_memory_mb - {memory} ELSE 0 END \
         WHERE user_id = {}",
        dialect.placeholder(3)
    )
}

/// Build the durable counter read. The rolling window is normalized at read
/// time, so an expired window reports `runs_today = 0` without a write.
pub(crate) fn usage_select_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "SELECT active_runs, used_threads, used_memory_mb, \
         CASE WHEN window_started_at <= {} THEN 0 ELSE runs_today END \
         FROM quota_usage WHERE user_id = {}",
        dialect.placeholder(1),
        dialect.placeholder(2)
    )
}

/// Build the singleton limits upsert.
pub(crate) fn config_upsert_sql(dialect: SqlPlaceholder) -> String {
    format!(
        "INSERT INTO quota_config \
         (id, max_concurrent_runs, max_total_threads, max_total_memory_mb, max_runs_per_day) \
         VALUES (1, {}) \
         ON CONFLICT (id) DO UPDATE SET \
             max_concurrent_runs = EXCLUDED.max_concurrent_runs, \
             max_total_threads = EXCLUDED.max_total_threads, \
             max_total_memory_mb = EXCLUDED.max_total_memory_mb, \
             max_runs_per_day = EXCLUDED.max_runs_per_day",
        placeholder_list(dialect, 1, 4)
    )
}

/// The singleton limits read — no binds, so no dialect parameter.
pub(crate) const CONFIG_SELECT_SQL: &str = "SELECT max_concurrent_runs, max_total_threads, \
     max_total_memory_mb, max_runs_per_day FROM quota_config WHERE id = 1";

/// Reservations whose run row is terminal or missing — released at startup
/// so a crash between admission and the run-row insert cannot pin quota
/// forever. No binds; the live-status predicate is the shared admission set.
pub(crate) fn stale_reservations_sql() -> String {
    format!(
        "SELECT qr.run_id FROM quota_reservations qr \
         WHERE NOT EXISTS ( \
             SELECT 1 FROM runs r WHERE r.id = qr.run_id \
               AND r.status IN {RUN_LIVE_STATUSES_SQL})"
    )
}

/// Map one decoded `quota_usage` row to the shared usage type.
///
/// Both drivers decode the same `(active_runs, used_threads, used_memory_mb,
/// runs_today)` tuple; this is the ONE conversion (negative stored values
/// clamp to zero; a missing row is the default usage), so the backends
/// cannot map it differently.
pub(crate) fn usage_from_row(row: Option<(i64, i64, i64, i64)>) -> QuotaUsage {
    row.map_or_else(Default::default, |(active, threads, memory, today)| {
        QuotaUsage {
            active_runs: active.max(0) as u32,
            used_threads: threads.max(0) as u32,
            used_memory_mb: memory.max(0) as u64,
            runs_today: today.max(0) as u32,
        }
    })
}

/// Map one decoded `quota_config` row to the shared limits type. `None`
/// means the database has never stored a configuration.
pub(crate) fn config_from_row(row: Option<(i64, i64, i64, i64)>) -> Option<QuotaConfig> {
    row.map(|(runs, threads, memory, per_day)| QuotaConfig {
        max_concurrent_runs: runs.max(0) as u32,
        max_total_threads: threads.max(0) as u32,
        max_total_memory_mb: memory.max(0) as u64,
        max_runs_per_day: per_day.max(0) as u32,
    })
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
    fn reservation_insert_scopes_the_conflict_target() {
        assert_sql(
            reservation_insert_sql(SqlPlaceholder::QuestionMark),
            "INSERT INTO quota_reservations \
             (run_id, user_id, threads, memory_mb, created_at) VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT (run_id) DO NOTHING",
        );
        assert_sql(
            reservation_insert_sql(SqlPlaceholder::DollarNumber),
            "INSERT INTO quota_reservations \
             (run_id, user_id, threads, memory_mb, created_at) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (run_id) DO NOTHING",
        );
    }

    #[test]
    fn usage_upsert_guards_both_the_fresh_row_and_the_increment() {
        // SQLite: anonymous markers in occurrence order (17 binds, unchanged).
        assert_sql(
            usage_upsert_sql(SqlPlaceholder::QuestionMark),
            "INSERT INTO quota_usage \
             (user_id, active_runs, used_threads, used_memory_mb, runs_today, window_started_at) \
             SELECT ?, 1, ?, ?, 1, ? \
             WHERE 1 <= ? AND ? <= ? AND ? <= ? AND 1 <= ? \
             ON CONFLICT (user_id) DO UPDATE SET \
                 active_runs = quota_usage.active_runs + 1, \
                 used_threads = quota_usage.used_threads + EXCLUDED.used_threads, \
                 used_memory_mb = quota_usage.used_memory_mb + EXCLUDED.used_memory_mb, \
                 runs_today = CASE WHEN quota_usage.window_started_at <= ? THEN 1 \
                                   ELSE quota_usage.runs_today + 1 END, \
                 window_started_at = CASE WHEN quota_usage.window_started_at <= ? \
                                          THEN EXCLUDED.window_started_at \
                                          ELSE quota_usage.window_started_at END \
             WHERE quota_usage.active_runs + 1 <= ? \
               AND quota_usage.used_threads + EXCLUDED.used_threads <= ? \
               AND quota_usage.used_memory_mb + EXCLUDED.used_memory_mb <= ? \
               AND (CASE WHEN quota_usage.window_started_at <= ? THEN 1 \
                         ELSE quota_usage.runs_today + 1 END) <= ?",
        );
        // PostgreSQL: numbered values, reusing $2/$3/$9 exactly as before.
        assert_sql(
            usage_upsert_sql(SqlPlaceholder::DollarNumber),
            "INSERT INTO quota_usage \
             (user_id, active_runs, used_threads, used_memory_mb, runs_today, window_started_at) \
             SELECT $1, 1, $2, $3, 1, $4 \
             WHERE 1 <= $5 AND $2 <= $6 AND $3 <= $7 AND 1 <= $8 \
             ON CONFLICT (user_id) DO UPDATE SET \
                 active_runs = quota_usage.active_runs + 1, \
                 used_threads = quota_usage.used_threads + EXCLUDED.used_threads, \
                 used_memory_mb = quota_usage.used_memory_mb + EXCLUDED.used_memory_mb, \
                 runs_today = CASE WHEN quota_usage.window_started_at <= $9 THEN 1 \
                                   ELSE quota_usage.runs_today + 1 END, \
                 window_started_at = CASE WHEN quota_usage.window_started_at <= $9 \
                                          THEN EXCLUDED.window_started_at \
                                          ELSE quota_usage.window_started_at END \
             WHERE quota_usage.active_runs + 1 <= $10 \
               AND quota_usage.used_threads + EXCLUDED.used_threads <= $11 \
               AND quota_usage.used_memory_mb + EXCLUDED.used_memory_mb <= $12 \
               AND (CASE WHEN quota_usage.window_started_at <= $9 THEN 1 \
                         ELSE quota_usage.runs_today + 1 END) <= $13",
        );
    }

    #[test]
    fn usage_upsert_bind_counts_stay_historical() {
        // SQLite consumes one bind per `?`; PostgreSQL binds canonical
        // values 1..=13 (repeated references reuse a bind).
        assert_eq!(
            usage_upsert_sql(SqlPlaceholder::QuestionMark)
                .matches('?')
                .count(),
            17
        );
        let pg = usage_upsert_sql(SqlPlaceholder::DollarNumber);
        assert!(pg.contains("$13"));
        assert!(!pg.contains("$14"));
        // 17 occurrences over 13 canonical values: $2, $3 and $9 are reused.
        assert_eq!(pg.split('$').count() - 1, 17);
    }

    #[test]
    fn release_statements_reuse_binds_only_on_postgres() {
        assert_sql(
            reservation_delete_sql(SqlPlaceholder::QuestionMark),
            "DELETE FROM quota_reservations WHERE run_id = ? \
             RETURNING user_id, threads, memory_mb",
        );
        assert_sql(
            reservation_delete_sql(SqlPlaceholder::DollarNumber),
            "DELETE FROM quota_reservations WHERE run_id = $1 \
             RETURNING user_id, threads, memory_mb",
        );
        assert_sql(
            usage_release_sql(SqlPlaceholder::QuestionMark),
            "UPDATE quota_usage SET \
                 active_runs = CASE WHEN active_runs > 0 THEN active_runs - 1 ELSE 0 END, \
                 used_threads = CASE WHEN used_threads >= ? THEN used_threads - ? ELSE 0 END, \
                 used_memory_mb = CASE WHEN used_memory_mb >= ? \
                                       THEN used_memory_mb - ? ELSE 0 END \
             WHERE user_id = ?",
        );
        assert_sql(
            usage_release_sql(SqlPlaceholder::DollarNumber),
            "UPDATE quota_usage SET \
                 active_runs = CASE WHEN active_runs > 0 THEN active_runs - 1 ELSE 0 END, \
                 used_threads = CASE WHEN used_threads >= $1 THEN used_threads - $1 ELSE 0 END, \
                 used_memory_mb = CASE WHEN used_memory_mb >= $2 \
                                       THEN used_memory_mb - $2 ELSE 0 END \
             WHERE user_id = $3",
        );
    }

    #[test]
    fn usage_read_normalizes_the_window_in_the_select() {
        assert_sql(
            usage_select_sql(SqlPlaceholder::QuestionMark),
            "SELECT active_runs, used_threads, used_memory_mb, \
             CASE WHEN window_started_at <= ? THEN 0 ELSE runs_today END \
             FROM quota_usage WHERE user_id = ?",
        );
        assert_sql(
            usage_select_sql(SqlPlaceholder::DollarNumber),
            "SELECT active_runs, used_threads, used_memory_mb, \
             CASE WHEN window_started_at <= $1 THEN 0 ELSE runs_today END \
             FROM quota_usage WHERE user_id = $2",
        );
    }

    #[test]
    fn config_upsert_and_read_keep_the_singleton_row() {
        assert_sql(
            config_upsert_sql(SqlPlaceholder::QuestionMark),
            "INSERT INTO quota_config \
             (id, max_concurrent_runs, max_total_threads, max_total_memory_mb, max_runs_per_day) \
             VALUES (1, ?, ?, ?, ?) \
             ON CONFLICT (id) DO UPDATE SET \
                 max_concurrent_runs = EXCLUDED.max_concurrent_runs, \
                 max_total_threads = EXCLUDED.max_total_threads, \
                 max_total_memory_mb = EXCLUDED.max_total_memory_mb, \
                 max_runs_per_day = EXCLUDED.max_runs_per_day",
        );
        assert_sql(
            config_upsert_sql(SqlPlaceholder::DollarNumber),
            "INSERT INTO quota_config \
             (id, max_concurrent_runs, max_total_threads, max_total_memory_mb, max_runs_per_day) \
             VALUES (1, $1, $2, $3, $4) \
             ON CONFLICT (id) DO UPDATE SET \
                 max_concurrent_runs = EXCLUDED.max_concurrent_runs, \
                 max_total_threads = EXCLUDED.max_total_threads, \
                 max_total_memory_mb = EXCLUDED.max_total_memory_mb, \
                 max_runs_per_day = EXCLUDED.max_runs_per_day",
        );
        assert_sql(
            CONFIG_SELECT_SQL.to_string(),
            "SELECT max_concurrent_runs, max_total_threads, max_total_memory_mb, \
             max_runs_per_day FROM quota_config WHERE id = 1",
        );
    }

    #[test]
    fn stale_reservations_uses_the_shared_live_status_list() {
        assert_sql(
            stale_reservations_sql(),
            "SELECT qr.run_id FROM quota_reservations qr \
             WHERE NOT EXISTS ( \
                 SELECT 1 FROM runs r WHERE r.id = qr.run_id \
                   AND r.status IN ('queued', 'running', 'paused'))",
        );
        assert!(stale_reservations_sql().contains(RUN_LIVE_STATUSES_SQL));
    }

    #[test]
    fn no_quota_builder_embeds_a_value_literal() {
        // Every dynamic value (run id, user id, counters) rides in a bind.
        // The only quoted tokens a quota builder may emit are the fixed
        // live-status literals of the stale-reservation scan.
        for sql in [
            reservation_insert_sql(SqlPlaceholder::QuestionMark),
            usage_upsert_sql(SqlPlaceholder::DollarNumber),
            reservation_delete_sql(SqlPlaceholder::QuestionMark),
            usage_release_sql(SqlPlaceholder::DollarNumber),
            usage_select_sql(SqlPlaceholder::QuestionMark),
            config_upsert_sql(SqlPlaceholder::DollarNumber),
            stale_reservations_sql(),
        ] {
            for token in sql.split('\'').skip(1).step_by(2) {
                assert!(
                    RUN_LIVE_STATUSES_SQL.contains(&format!("'{token}'")),
                    "unexpected quoted token {token:?} in {sql}"
                );
            }
        }
        // The singleton limits read has neither placeholders nor literals.
        assert!(!CONFIG_SELECT_SQL.contains('\''));
        assert!(!CONFIG_SELECT_SQL.contains('?'));
        assert!(!CONFIG_SELECT_SQL.contains('$'));
    }

    #[test]
    fn row_mapping_clamps_negative_counters_and_defaults_missing_rows() {
        assert_eq!(usage_from_row(None), QuotaUsage::default());
        assert_eq!(
            usage_from_row(Some((2, 8, 1024, 3))),
            QuotaUsage {
                active_runs: 2,
                used_threads: 8,
                used_memory_mb: 1024,
                runs_today: 3,
            }
        );
        assert_eq!(
            usage_from_row(Some((-1, -2, -3, -4))),
            QuotaUsage::default()
        );
        assert_eq!(config_from_row(None), None);
        assert_eq!(
            config_from_row(Some((1, 2, 3, 4))),
            Some(QuotaConfig {
                max_concurrent_runs: 1,
                max_total_threads: 2,
                max_total_memory_mb: 3,
                max_runs_per_day: 4,
            })
        );
        assert_eq!(
            config_from_row(Some((-1, -2, -3, -4))),
            Some(QuotaConfig {
                max_concurrent_runs: 0,
                max_total_threads: 0,
                max_total_memory_mb: 0,
                max_runs_per_day: 0,
            })
        );
    }
}
