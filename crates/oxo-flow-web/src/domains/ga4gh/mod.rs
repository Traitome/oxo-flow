//! GA4GH interoperability domain (issue #1526).
//!
//! Stage 1: the GA4GH WES 1.1.0 server surface's six core run operations,
//! mounted under `/ga4gh/wes/v1/...`. This is a PARTIAL WES implementation —
//! `ListTasks`/`GetTask` (the task operations over `rule_runs`) are stage 2,
//! and the surface is never documented as "WES-compliant". See
//! `docs/guide/src/reference/ga4gh-wes.md` for the mapping contracts.

pub mod handlers;
pub mod service;
pub mod types;
