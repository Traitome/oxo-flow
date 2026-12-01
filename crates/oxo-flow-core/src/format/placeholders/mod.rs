//! Placeholder diagnostics shared by `validate`, `lint`, and the runtime gates.
//!
//! E005/E018/W029/W030 cover config-variable and `when`-vocabulary references;
//! E024 covers engine-reserved and values-namespace placeholders that can
//! never be bound on the surface they appear on.

mod config_refs;
mod reserved;

pub use config_refs::*;
pub use reserved::*;
