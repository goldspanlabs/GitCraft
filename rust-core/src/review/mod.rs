//! AI review of a branch (phase 2 of `docs/agent-review-design.md`, built to
//! `docs/agent-phase2-spec.md`).
//!
//! So far this is the data model and the store (milestone P1). Nothing calls it yet, so the
//! `allow` below stays until the interface is exposed (P4).
#![allow(dead_code, unused_imports)]

pub mod model;
pub mod snapshot;
pub mod store;

pub use model::*;
pub use snapshot::{SnapshotFile, SnapshotHeader};
pub use store::{NewSnapshot, ReviewStore};
