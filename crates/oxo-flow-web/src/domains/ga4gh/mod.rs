//! GA4GH interoperability domain (issue #1526).
//!
//! Stages 1-2: the GA4GH WES 1.1.0 server surface's eight operations (six
//! core run operations plus `ListTasks`/`GetTask` over the checkpoint's
//! `rule_runs`), mounted under `/ga4gh/wes/v1/...`. All eight operations are
//! implemented, but the surface is never documented as "WES-compliant" (no
//! official conformance suite exists; deviations are listed in
//! `docs/guide/src/reference/ga4gh-wes.md`).

pub mod handlers;
pub mod service;
pub mod types;
