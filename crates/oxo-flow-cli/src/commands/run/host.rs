//! Execution-host attribution shared by every terminal run path (issue
//! #1562).

use super::*;

/// Record the current host as the machine that executed this pass's work.
///
/// Callers must only invoke this after observing execution (a completed,
/// failed, or interrupted rule). A no-op pass must leave the checkpoint's
/// origin host untouched, so re-reading a finished run elsewhere cannot
/// misattribute it.
pub(crate) fn record_executing_host(checkpoint: &mut CheckpointState) {
    checkpoint.record_execution_host(oxo_flow_core::executor::process::hostname());
    checkpoint.mark_dirty();
}
