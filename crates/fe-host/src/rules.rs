//! Per-application rules. The types and matching logic live in `fe-core` so
//! the config and the host share one definition; this module re-exports them.

pub use fe_core::rules::*;
