//! Shared SQL text and row mapping for the SQLite/PostgreSQL storage pair.
//!
//! [`StorageBackend`](crate::infra::db::StorageBackend) has two hand-written
//! SQL implementations. Statements that must stay semantically identical on
//! both live here once, instead of being re-typed per backend (the
//! AGENTS.md invariant "Don't mirror semantics — share them"): the generated
//! SQL keeps the same columns, predicates, ordering, conflict target,
//! parameter binding order, and NULL handling on both dialects.
//!
//! # Placeholder model
//!
//! Builders are placeholder-agnostic. Every bind value has a 1-based
//! canonical index; [`SqlDialect`] renders it as `?` (SQLite, anonymous —
//! every occurrence consumes the next bind) or `$n` (PostgreSQL, numbered —
//! repeated references reuse the same bind). Callers keep their established
//! bind sequence: SQLite binds in occurrence order, PostgreSQL binds the
//! canonical values in ascending index order. The unit tests below pin the
//! exact SQL text both dialects produce.
//!
//! # What deliberately stays per-backend
//!
//! Statements whose *text* legitimately differs by dialect are not built
//! here: epoch/date formatting in the schema status-vocabulary migration
//! (`strftime` vs `to_char`), `ILIKE` search, `FOR UPDATE`/`FOR SHARE`
//! locking, `BEGIN IMMEDIATE` transactions, and the dialect-specific schema
//! DDL. Sharing those would mean parameterizing SQL syntax rather than bind
//! markers, which is not a mechanical extraction.

pub(crate) mod quota;
pub(crate) mod runs;

/// Bind-placeholder dialect for the shared SQL builders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SqlDialect {
    /// SQLite: anonymous `?` markers, one bind per occurrence.
    Sqlite,
    /// PostgreSQL: numbered `$n` markers; one bind per canonical index.
    ///
    /// Constructed only when the `postgres` feature compiles the PostgreSQL
    /// backend. The SQL-text tests exercise both variants in every test
    /// build, so only the non-test, feature-off target can see it unused.
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    Postgres,
}

impl SqlDialect {
    /// The bind marker for the 1-based canonical value `index`.
    ///
    /// SQLite ignores the index — every occurrence is `?` and the driver
    /// consumes the next bind. PostgreSQL renders `$index`, so a builder may
    /// reference one canonical value more than once without adding a bind
    /// (for example the owner-instance predicate in
    /// [`runs::claim_run_owner_sql`], which keeps PostgreSQL's existing
    /// four-bind shape while SQLite keeps its five-bind shape).
    pub(crate) fn placeholder(self, index: usize) -> String {
        match self {
            Self::Sqlite => "?".to_string(),
            Self::Postgres => format!("${index}"),
        }
    }
}

/// Render `count` placeholders for canonical values `start..start + count`,
/// comma-separated for an `IN (…)` list.
pub(crate) fn placeholder_list(dialect: SqlDialect, start: usize, count: usize) -> String {
    (start..start + count)
        .map(|index| dialect.placeholder(index))
        .collect::<Vec<_>>()
        .join(", ")
}
