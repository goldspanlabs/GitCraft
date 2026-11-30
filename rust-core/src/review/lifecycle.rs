//! A review from start to finish: creating it from a repository, preparing a run, and saving
//! what the run found. The app starts and watches the agent itself, with the supervisor.

use std::path::{Path, PathBuf};

use super::{
    context::{PlanProblem, RefChoice, ReviewPlan},
    owner, BranchKind, NewReview, Review, ReviewDetail, ReviewSettings, ReviewStore,
};
use crate::{GitCraftError, RepoSession};

/// Why a review cannot be made of this plan, if it cannot.
fn refuse_empty(plan: &ReviewPlan) -> Result<(), GitCraftError> {
    let why = match plan.problem {
        Some(PlanProblem::UnrelatedHistory) => "The branch and the base share no history.",
        Some(PlanProblem::NoCommits) => "The branch has no commits beyond the base.",
        Some(PlanProblem::NoChanges) => "The branch's commits make no change to the base.",
        None => return Ok(()),
    };
    Err(GitCraftError::message(why))
}

impl RepoSession {
    /// The store of this repository's reviews, shared by its linked worktrees.
    pub fn review_store(&self) -> ReviewStore {
        ReviewStore::open(Path::new(&self.common_dir()))
    }

    /// GitCraft's own folder in the repository.
    fn review_root(&self) -> PathBuf {
        PathBuf::from(self.common_dir()).join("gitcraft")
    }

    /// Reads a review, first failing any run that was left behind by a GitCraft that quit.
    pub fn open_review(&self, id: &str) -> Result<ReviewDetail, GitCraftError> {
        let store = self.review_store();
        let root = self.review_root();
        store.fail_abandoned_runs(id, &|owner| owner::is_alive(&root, owner))?;
        store.read_review(id)
    }

    /// Makes a review of `branch` against `base` and keeps the diff as it is now. No agent
    /// runs.
    pub fn create_review(
        &self,
        branch: RefChoice,
        base: RefChoice,
        settings: ReviewSettings,
    ) -> Result<Review, GitCraftError> {
        let plan = self.plan_review(&branch, &base)?;
        refuse_empty(&plan)?;
        let snapshot = self.review_snapshot(&plan)?;
        let branch_kind = match branch.kind {
            super::context::RefKind::Remote => BranchKind::Remote,
            _ => BranchKind::Local,
        };
        self.review_store().create_review(
            NewReview {
                base_ref: base.full(),
                branch: branch.name,
                branch_kind,
                base_oid: plan.base_oid,
                merge_base_oid: plan.merge_base_oid,
                head_oid: plan.head_oid,
                repo_path_hint: self.path.to_string_lossy().into_owned(),
                settings,
            },
            snapshot,
        )
    }
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
