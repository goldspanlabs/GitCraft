//! A review from start to finish: creating it from a repository, preparing a run, and saving
//! what the run found. The app starts and watches the agent itself, with the supervisor.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
};

use super::{
    context::{ContextRequest, PlanProblem, RefChoice, RefKind, ReviewPlan},
    owner,
    parse::ReviewedFiles,
    prompt::build_review_prompt,
    store::now_ms,
    worktree_run::ReviewWorktree,
    BranchKind, NewReview, Review, ReviewDetail, ReviewRun, ReviewSettings, ReviewStore, RunKind,
    RunOutcome,
};
use crate::{
    agents::{
        tasks::review::{build_review_request, ReviewRunOptions},
        RunRequest,
    },
    GitCraftError, RepoSession,
};

/// A run that is ready to start: give `request` to the supervisor, and give its last
/// snapshot to `finish_review_run`.
#[derive(Clone, Debug)]
pub struct PreparedReviewRun {
    pub run_id: String,
    pub request: RunRequest,
}

/// What is held between preparing a run and finishing it.
struct Pending {
    review_id: String,
    tree: ReviewWorktree,
    /// The comments the agent was asked about.
    sent: Vec<String>,
    /// The files its findings may name.
    files: ReviewedFiles,
    context_given: bool,
    /// The message a follow-up answers.
    message_id: Option<String>,
}

/// The runs prepared and not yet finished, by the repository's shared Git directory and run
/// id. It belongs to the process, not to a `RepoSession`: switching worktrees replaces the
/// session, and the new one must be able to finish the run.
type PendingRuns = HashMap<(String, String), Pending>;

fn pending_runs() -> MutexGuard<'static, PendingRuns> {
    static PENDING: OnceLock<Mutex<PendingRuns>> = OnceLock::new();
    PENDING
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// A running run's record, before the store gives it an id. `commits` are the head, base, and
/// merge base.
fn new_run(kind: RunKind, commits: (&str, &str, &str), owner: String) -> ReviewRun {
    ReviewRun {
        id: String::new(),
        review_id: String::new(),
        kind,
        supervisor_run_id: None,
        head_oid: commits.0.to_owned(),
        base_oid: commits.1.to_owned(),
        merge_base_oid: commits.2.to_owned(),
        state: RunOutcome::Running,
        started_at_ms: Some(now_ms()),
        finished_at_ms: None,
        model_used: None,
        input_tokens: None,
        output_tokens: None,
        error: None,
        dropped_items: 0,
        summary: None,
        suggested_verdict: None,
        counts: None,
        owner: Some(owner),
        raw_output: None,
    }
}

/// The branch and base of a review, as the context builder takes them.
fn context_request(detail: &ReviewDetail) -> Result<ContextRequest, GitCraftError> {
    let review = &detail.review;
    let base = RefChoice::from_full(&review.base_ref)
        .ok_or_else(|| GitCraftError::message("The review's base is not a branch or a tag."))?;
    Ok(ContextRequest {
        branch: RefChoice {
            name: review.branch.clone(),
            kind: match review.branch_kind {
                BranchKind::Local => RefKind::Local,
                BranchKind::Remote => RefKind::Remote,
            },
        },
        base,
        context_text: review.settings.context_text.clone(),
        focus: review.settings.focus.clone(),
        standing_instructions: detail.instructions.iter().map(|i| i.text.clone()).collect(),
    })
}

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

impl RepoSession {
    /// Records a review run of the branch as it is now, saves the diff it is made against,
    /// makes its worktree, and writes the request for the agent. A review has one run at a
    /// time.
    pub fn prepare_review_run(
        &self,
        review_id: &str,
        options: ReviewRunOptions,
    ) -> Result<PreparedReviewRun, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let context = context_request(&detail)?;
        // Resolved once. Everything about the run is worked out from these two commits.
        let head = self.resolve_choice(&context.branch)?;
        let base = self.resolve_choice(&context.base)?;
        let plan = self.plan_commits(&head, &base)?;
        refuse_empty(&plan)?;

        let store = self.review_store();
        let run = store.record_run(
            review_id,
            new_run(
                RunKind::Review,
                (&plan.head_oid, &plan.base_oid, &plan.merge_base_oid),
                owner::current(&self.review_root())?,
            ),
        )?;
        self.finish_preparing(review_id, run, |run| {
            store.add_snapshot(review_id, self.review_snapshot(&plan)?)?;
            let tree = self.create_review_worktree(&run.id, &plan.head_oid)?;
            let bundle = self.build_review_context_for(&context, &plan)?;
            let prompt = build_review_prompt(
                &bundle,
                options.depth,
                &detail.comments,
                &detail.conversation.messages,
            );
            let sent = prompt.sent_comment_ids.clone();
            let paths: Vec<String> = bundle
                .files
                .iter()
                .filter(|f| f.included)
                .map(|f| f.path.clone())
                .collect();
            let lengths = self.line_counts_at(&plan.head_oid, &paths);
            let request = build_review_request(options, prompt, work_dir_text(&tree)?)
                .map_err(GitCraftError::message)?;
            Ok((
                request,
                Pending {
                    review_id: review_id.to_owned(),
                    tree,
                    sent,
                    files: ReviewedFiles::new(paths).with_line_counts(lengths),
                    context_given: !context.context_text.trim().is_empty(),
                    message_id: None,
                },
            ))
        })
    }

    /// Does the rest of preparing a recorded run. If any of it fails, the run is recorded as
    /// failed and its worktree removed, so another can start.
    fn finish_preparing(
        &self,
        review_id: &str,
        run: ReviewRun,
        prepare: impl FnOnce(&ReviewRun) -> Result<(RunRequest, Pending), GitCraftError>,
    ) -> Result<PreparedReviewRun, GitCraftError> {
        match prepare(&run) {
            Ok((request, pending)) => {
                pending_runs().insert((self.common_dir(), run.id.clone()), pending);
                Ok(PreparedReviewRun {
                    run_id: run.id,
                    request,
                })
            }
            Err(err) => {
                // The error that stopped the preparation is the one worth reporting.
                let _ = self.remove_leftover_review_worktree(&run.id);
                let _ = self.review_store().update_run(
                    review_id,
                    ReviewRun {
                        state: RunOutcome::Failed,
                        finished_at_ms: Some(now_ms()),
                        error: Some(err.to_string()),
                        ..run
                    },
                );
                Err(err)
            }
        }
    }

    /// Gives up on a run that will not be finished: its worktree is removed and it is
    /// recorded as cancelled. A run that has already ended is left as it is.
    pub fn discard_review_run(&self, review_id: &str, run_id: &str) -> Result<(), GitCraftError> {
        let store = self.review_store();
        let run = store
            .read_review(review_id)?
            .runs
            .into_iter()
            .find(|r| r.id == run_id)
            .ok_or_else(|| GitCraftError::message("That run is not part of this review."))?;
        if !run.state.is_active() {
            return Ok(());
        }
        pending_runs().remove(&(self.common_dir(), run_id.to_owned()));
        self.remove_leftover_review_worktree(run_id)?;
        store.update_run(
            review_id,
            ReviewRun {
                state: RunOutcome::Cancelled,
                finished_at_ms: Some(now_ms()),
                ..run
            },
        )
    }

    /// The review worktrees no running GitCraft is using, such as ones a crash left behind.
    /// They are removed only when the user asks.
    pub fn abandoned_review_worktrees(&self) -> Result<Vec<String>, GitCraftError> {
        let common_dir = self.common_dir();
        let mut live: Vec<String> = pending_runs()
            .keys()
            .filter(|(dir, _)| *dir == common_dir)
            .map(|(_, run)| run.clone())
            .collect();
        let store = self.review_store();
        let root = self.review_root();
        for summary in store.list_reviews()? {
            if summary.problem.is_some() {
                continue;
            }
            let runs = store.read_review(&summary.id)?.runs;
            live.extend(
                runs.into_iter()
                    .filter(|r| r.state.is_active())
                    .filter(|r| {
                        r.owner
                            .as_deref()
                            .is_some_and(|id| owner::is_alive(&root, id))
                    })
                    .map(|r| r.id),
            );
        }
        self.leftover_review_worktrees(&live)
    }
}

fn work_dir_text(tree: &ReviewWorktree) -> Result<String, GitCraftError> {
    tree.path()
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| GitCraftError::message("The repository's path cannot be used for a review."))
}

#[cfg(test)]
#[path = "lifecycle_tests.rs"]
mod tests;
