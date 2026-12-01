//! AI review of a branch (phase 2 of `docs/agent-review-design.md`, built to
//! `docs/agent-phase2-spec.md`).
//!
//! The records, the store, the context and prompts, reading an agent's answer, the review
//! worktree, and a run from start to finish. The app's calls are declared in
//! `gitcraft_core.udl`.

pub mod anchor;
pub mod context;
mod diff_snapshot;
pub mod focus;
pub mod interface;
pub mod lifecycle;
pub mod markdown;
pub mod model;
pub mod owner;
pub mod parse;
pub mod prompt;
pub mod rows;
#[cfg(test)]
mod run_e2e_tests;
pub mod snapshot;
pub mod store;
#[cfg(test)]
mod test_support;
pub mod view;
pub mod viewed;
pub mod worktree_run;

pub use model::*;
pub use rows::ReviewDiffRow;
pub use store::ReviewStore;
