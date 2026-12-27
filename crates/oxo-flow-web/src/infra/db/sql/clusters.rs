//! Shared SQL builder for the cluster connection upsert (issue #1769).
//!
//! The SQLite and PostgreSQL statements were hand-mirrored with only the
//! bind markers differing. The upsert preserves the stored (sealed) SSH key
//! when the incoming row carries `ssh_key = NULL` — an admin editing the
//! display name, host, port, or scheduler without retyping the key (which is
//! never returned to clients) must not wipe it — and clears it only on an
//! explicit request, mirroring the webhook secret's `COALESCE` preserve
//! pattern. On insert (no conflict) the bound value stands unchanged.
//!
//! Canonical bind values, in order: 1–10 the row columns
//! (`id, name, ssh_host, ssh_port, ssh_user, ssh_key, scheduler, remote_dir,
//! enabled, created_at`), 11 the `clear_ssh_key` flag (`1` = clear). Both
//! dialects bind the same sequence; the flag appears once.

use super::{SqlPlaceholder, placeholder_list};

/// Build the cluster upsert (`ON CONFLICT(id) DO UPDATE`).
///
/// `ssh_key` on update: `CASE WHEN <clear> = 1 THEN NULL ELSE
/// COALESCE(excluded.ssh_key, clusters.ssh_key) END` — an explicit clear
/// wins regardless of the incoming value, an omitted key keeps the stored
/// one, and a new key replaces it.
pub(crate) fn cluster_upsert_sql(dialect: SqlPlaceholder) -> String {
    let values = placeholder_list(dialect, 1, 10);
    let clear = dialect.placeholder(11);
    format!(
        "INSERT INTO clusters \
         (id, name, ssh_host, ssh_port, ssh_user, ssh_key, scheduler, remote_dir, enabled, created_at) \
         VALUES ({values}) \
         ON CONFLICT(id) DO UPDATE SET \
             name = excluded.name, \
             ssh_host = excluded.ssh_host, \
             ssh_port = excluded.ssh_port, \
             ssh_user = excluded.ssh_user, \
             ssh_key = CASE WHEN {clear} = 1 THEN NULL \
                            ELSE COALESCE(excluded.ssh_key, clusters.ssh_key) END, \
             scheduler = excluded.scheduler, \
             remote_dir = excluded.remote_dir, \
             enabled = excluded.enabled"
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
    fn cluster_upsert_preserves_the_stored_key_and_honors_clear_on_both_dialects() {
        assert_sql(
            cluster_upsert_sql(SqlPlaceholder::QuestionMark),
            "INSERT INTO clusters \
             (id, name, ssh_host, ssh_port, ssh_user, ssh_key, scheduler, remote_dir, enabled, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, \
                 ssh_host = excluded.ssh_host, \
                 ssh_port = excluded.ssh_port, \
                 ssh_user = excluded.ssh_user, \
                 ssh_key = CASE WHEN ? = 1 THEN NULL \
                                ELSE COALESCE(excluded.ssh_key, clusters.ssh_key) END, \
                 scheduler = excluded.scheduler, \
                 remote_dir = excluded.remote_dir, \
                 enabled = excluded.enabled",
        );
        assert_sql(
            cluster_upsert_sql(SqlPlaceholder::DollarNumber),
            "INSERT INTO clusters \
             (id, name, ssh_host, ssh_port, ssh_user, ssh_key, scheduler, remote_dir, enabled, created_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
             ON CONFLICT(id) DO UPDATE SET \
                 name = excluded.name, \
                 ssh_host = excluded.ssh_host, \
                 ssh_port = excluded.ssh_port, \
                 ssh_user = excluded.ssh_user, \
                 ssh_key = CASE WHEN $11 = 1 THEN NULL \
                                ELSE COALESCE(excluded.ssh_key, clusters.ssh_key) END, \
                 scheduler = excluded.scheduler, \
                 remote_dir = excluded.remote_dir, \
                 enabled = excluded.enabled",
        );
    }

    #[test]
    fn cluster_upsert_bind_counts_match_the_documented_sequence() {
        let sqlite = cluster_upsert_sql(SqlPlaceholder::QuestionMark);
        // 10 row columns + 1 clear flag, each a `?`.
        assert_eq!(sqlite.matches('?').count(), 11);
        let pg = cluster_upsert_sql(SqlPlaceholder::DollarNumber);
        assert!(pg.contains("$11"));
        assert!(!pg.contains("$12"));
        assert_eq!(pg.split('$').count() - 1, 11);
    }

    #[test]
    fn cluster_upsert_embeds_no_value_literal() {
        // Every dynamic value rides in a bind: the only tokens outside
        // placeholders are the fixed column list, the conflict target and
        // the SQL NULL/1 constants — no quoted literals at all.
        for dialect in [SqlPlaceholder::QuestionMark, SqlPlaceholder::DollarNumber] {
            let sql = cluster_upsert_sql(dialect);
            assert!(
                !sql.contains('\''),
                "unexpected quoted literal in cluster upsert: {sql}"
            );
        }
    }
}
