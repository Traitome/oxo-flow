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
//! canonical index; [`SqlPlaceholder`] renders it as `?` (SQLite, anonymous
//! — every occurrence consumes the next bind) or `$n` (PostgreSQL, numbered
//! — repeated references reuse the same bind). Callers keep their
//! established bind sequence: SQLite binds in occurrence order, PostgreSQL
//! binds the canonical values in ascending index order. The unit tests below
//! pin the exact SQL text both dialects produce.
//!
//! There is ONE placeholder abstraction: [`SqlPlaceholder`] is also what the
//! run-list assembler in [`models`](crate::infra::db::models) renders with, so
//! adding a dialect touches one enum and one renderer.
//!
//! # What deliberately stays per-backend
//!
//! Statements whose *text* legitimately differs by dialect are not built
//! here: epoch/date formatting in the schema status-vocabulary migration
//! (`strftime` vs `to_char`), `ILIKE` search, `FOR UPDATE`/`FOR SHARE`
//! locking, `BEGIN IMMEDIATE` transactions, and the dialect-specific schema
//! DDL. Sharing those would mean parameterizing SQL syntax rather than bind
//! markers, which is not a mechanical extraction.

pub(crate) mod clusters;
pub(crate) mod quota;
pub(crate) mod runs;

pub(crate) use crate::infra::db::models::SqlPlaceholder;

/// Render `count` placeholders for canonical values `start..start + count`,
/// comma-separated for an `IN (…)` list.
pub(crate) fn placeholder_list(dialect: SqlPlaceholder, start: usize, count: usize) -> String {
    (start..start + count)
        .map(|index| dialect.placeholder(index))
        .collect::<Vec<_>>()
        .join(", ")
}
