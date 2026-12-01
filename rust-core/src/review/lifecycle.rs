//! A review from start to finish: creating it from a repository, preparing a run, and saving
//! what the run found. The app starts and watches the agent itself, with the supervisor.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
};

use super::{
    context::{ContextRequest, ReviewPlan, ReviewPlanProblem, ReviewRefChoice, ReviewRefKind},
    derive_phase, latest_review, owner,
    parse::{parse_follow_up_result, parse_review_result, raw_excerpt, ReviewedFiles},
    prompt::{build_follow_up_prompt, build_review_prompt},
    store::now_ms,
    worktree_run::{ReviewTamperFailure, ReviewWorktree},
    NewReview, Review, ReviewBranchKind, ReviewComment, ReviewDetail, ReviewMessage,
    ReviewMessageRole, ReviewMessageState, ReviewRun, ReviewRunKind, ReviewRunOutcome,
    ReviewSettings, ReviewStore,
};
use crate::{
    agents::{
        tasks::review::{build_follow_up_request, build_review_request, ReviewRunOptions},
        RunRequest, RunSnapshot, RunState,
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

/// How a finished run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum ReviewRunResult {
    /// Its findings and reports are saved.
    Saved { run: ReviewRun },
    /// It failed, was cancelled, or timed out, or its answer could not be read. The record
    /// says which.
    Failed { run: ReviewRun },
    /// It changed the worktree or the repository, so nothing from it was kept. The checks
    /// that failed are listed when the run is first finished.
    Tampered {
        run: ReviewRun,
        failures: Vec<ReviewTamperFailure>,
    },
}

fn result_of(run: ReviewRun) -> ReviewRunResult {
    match run.state {
        ReviewRunOutcome::Succeeded => ReviewRunResult::Saved { run },
        ReviewRunOutcome::Tampered => ReviewRunResult::Tampered {
            run,
            failures: Vec::new(),
        },
        _ => ReviewRunResult::Failed { run },
    }
}

/// A review worktree that no running GitCraft is using.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewLeftoverWorktree {
    pub run_id: String,
    /// The folder, which may already be gone while Git still lists it.
    pub path: String,
    /// The review and branch it was made for, when a run on record says.
    pub review_id: Option<String>,
    pub branch: Option<String>,
    /// When the folder itself last changed.
    pub modified_at_ms: Option<u64>,
}

/// What is held between preparing a run and finishing it.
struct Pending {
    review_id: String,
    tree: ReviewWorktree,
    /// The comments the agent was asked about, as they were sent to it.
    sent: Vec<ReviewComment>,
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
pub(super) fn new_run(
    kind: ReviewRunKind,
    commits: (&str, &str, &str),
    owner: String,
) -> ReviewRun {
    ReviewRun {
        id: String::new(),
        review_id: String::new(),
        kind,
        supervisor_run_id: None,
        head_oid: commits.0.to_owned(),
        base_oid: commits.1.to_owned(),
        merge_base_oid: commits.2.to_owned(),
        state: ReviewRunOutcome::Running,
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
pub(super) fn context_request(detail: &ReviewDetail) -> Result<ContextRequest, GitCraftError> {
    let review = &detail.review;
    let base = ReviewRefChoice::from_full(&review.base_ref)
        .ok_or_else(|| GitCraftError::message("The review's base is not a branch or a tag."))?;
    Ok(ContextRequest {
        branch: ReviewRefChoice {
            name: review.branch.clone(),
            kind: match review.branch_kind {
                ReviewBranchKind::Local => ReviewRefKind::Local,
                ReviewBranchKind::Remote => ReviewRefKind::Remote,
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
        Some(ReviewPlanProblem::UnrelatedHistory) => "The branch and the base share no history.",
        Some(ReviewPlanProblem::NoCommits) => "The branch has no commits beyond the base.",
        Some(ReviewPlanProblem::NoChanges) => "The branch's commits make no change to the base.",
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
    pub(super) fn review_root(&self) -> PathBuf {
        PathBuf::from(self.common_dir()).join("gitcraft")
    }

    /// Reads a review, first failing any run that was left behind by a GitCraft that quit.
    /// Its phase takes into account where the branch is now.
    pub fn open_review(&self, id: &str) -> Result<ReviewDetail, GitCraftError> {
        let store = self.review_store();
        let root = self.review_root();
        store.fail_abandoned_runs(id, &|owner| owner::is_alive(&root, owner))?;
        let mut detail = store.read_review(id)?;
        // A branch that has moved since the review needs another. One that is gone, or whose
        // base cannot be told, leaves the phase as the records have it.
        let now = context_request(&detail).and_then(|request| self.resolve_choice(&request.branch));
        if let Ok(head) = now {
            detail.phase =
                derive_phase(&detail.review, &detail.runs, &detail.comments, Some(&head));
        }
        Ok(detail)
    }

    /// Makes a review of `branch` against `base` and keeps the diff as it is now. No agent
    /// runs.
    pub fn create_review(
        &self,
        branch: ReviewRefChoice,
        base: ReviewRefChoice,
        settings: ReviewSettings,
    ) -> Result<Review, GitCraftError> {
        let plan = self.plan_review(&branch, &base)?;
        self.save_review(plan, branch, base, settings)
    }

    /// `create_review` for the commits a person was shown and agreed to. Nothing is saved if
    /// the branch or the base points elsewhere by now.
    pub fn create_confirmed_review(
        &self,
        branch: ReviewRefChoice,
        base: ReviewRefChoice,
        settings: ReviewSettings,
        head_oid: &str,
        base_oid: &str,
    ) -> Result<Review, GitCraftError> {
        // Checked on the plan the snapshot is made from, so a ref moving later changes nothing.
        let plan = self.plan_review(&branch, &base)?;
        if plan.head_oid != head_oid || plan.base_oid != base_oid {
            return Err(GitCraftError::message(
                "The branch or the base changed. Check the new changes, then create the review again.",
            ));
        }
        self.save_review(plan, branch, base, settings)
    }

    fn save_review(
        &self,
        plan: ReviewPlan,
        branch: ReviewRefChoice,
        base: ReviewRefChoice,
        settings: ReviewSettings,
    ) -> Result<Review, GitCraftError> {
        refuse_empty(&plan)?;
        let snapshot = self.review_snapshot(&plan)?;
        let branch_kind = match branch.kind {
            super::context::ReviewRefKind::Remote => ReviewBranchKind::Remote,
            _ => ReviewBranchKind::Local,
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

/// The repositories, by common Git directory, whose runs are being given up as this
/// GitCraft quits.
fn quitting() -> MutexGuard<'static, HashSet<String>> {
    static QUITTING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    QUITTING
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

impl RepoSession {
    /// Records a run, unless quitting has begun. Held across the write, so that every run is
    /// either on record when quitting looks for runs to give up, or never recorded.
    fn record_unless_quitting(
        &self,
        review_id: &str,
        run: ReviewRun,
    ) -> Result<ReviewRun, GitCraftError> {
        let quitting = quitting();
        if quitting.contains(&self.common_dir()) {
            return Err(GitCraftError::message(
                "No run was started, because GitCraft is quitting.",
            ));
        }
        self.review_store().record_run(review_id, run)
    }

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
        let run = self.record_unless_quitting(
            review_id,
            new_run(
                ReviewRunKind::Review,
                (&plan.head_oid, &plan.base_oid, &plan.merge_base_oid),
                owner::current(&self.review_root())?,
            ),
        )?;
        self.finish_preparing(review_id, run, |run| {
            let snapshot = self.review_snapshot(&plan)?;
            // Findings may name any file whose diff was saved. The prompt has less room
            // than the snapshot, and the agent can read the others in its worktree.
            let paths: Vec<String> = snapshot
                .header
                .files
                .iter()
                .filter(|f| f.stored)
                .map(|f| f.path.clone())
                .collect();
            store.add_snapshot(review_id, snapshot)?;
            let tree = self.create_review_worktree(&run.id, &plan.head_oid)?;
            let bundle = self.build_review_context_for(&context, &plan)?;
            let prompt = build_review_prompt(
                &bundle,
                options.depth,
                &detail.comments,
                &detail.conversation.messages,
            );
            let sent = sent_comments(&detail.comments, &prompt.sent_comment_ids);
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

    /// Prepares the answer to a message on a comment. It runs at the commit of the latest
    /// successful review, whatever the branch has done since.
    pub fn prepare_follow_up_run(
        &self,
        review_id: &str,
        message_id: &str,
        options: ReviewRunOptions,
    ) -> Result<PreparedReviewRun, GitCraftError> {
        let detail = self.open_review(review_id)?;
        let gone = || GitCraftError::message("That message is not on a comment of this review.");
        let message = detail
            .conversation
            .messages
            .iter()
            .find(|m| m.id == message_id && m.role == ReviewMessageRole::User)
            .cloned()
            .ok_or_else(gone)?;
        if message.state == ReviewMessageState::Delivered {
            return Err(GitCraftError::message("That message was already answered."));
        }
        let comment = message
            .pointer
            .as_ref()
            .and_then(|p| p.comment_id.as_deref())
            .and_then(|id| detail.comments.iter().find(|c| c.id == id))
            .cloned()
            .ok_or_else(gone)?;
        let reviewed = latest_review(&detail.runs).ok_or_else(|| {
            GitCraftError::message("There is no finished review to ask about yet.")
        })?;
        let context = context_request(&detail)?;
        let plan = self.plan_commits(&reviewed.head_oid, &reviewed.base_oid)?;
        refuse_empty(&plan)?;
        // The thread up to now. Messages still waiting have turns of their own.
        let thread: Vec<ReviewMessage> = detail
            .conversation
            .messages
            .iter()
            .filter(|m| m.id != message_id && m.state != ReviewMessageState::Queued)
            .cloned()
            .collect();

        let run = self.record_unless_quitting(
            review_id,
            new_run(
                ReviewRunKind::FollowUp,
                (&plan.head_oid, &plan.base_oid, &plan.merge_base_oid),
                owner::current(&self.review_root())?,
            ),
        )?;
        self.finish_preparing(review_id, run, |run| {
            let tree = self.create_review_worktree(&run.id, &plan.head_oid)?;
            let bundle = self.build_review_context_for(&context, &plan)?;
            let prompt =
                build_follow_up_prompt(&bundle, options.depth, &comment, &thread, &message);
            let sent = sent_comments(std::slice::from_ref(&comment), &prompt.sent_comment_ids);
            let request = build_follow_up_request(options, prompt, work_dir_text(&tree)?)
                .map_err(GitCraftError::message)?;
            Ok((
                request,
                Pending {
                    review_id: review_id.to_owned(),
                    tree,
                    sent,
                    files: ReviewedFiles::default(),
                    context_given: false,
                    message_id: Some(message.id.clone()),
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
                        state: ReviewRunOutcome::Failed,
                        finished_at_ms: Some(now_ms()),
                        error: Some(err.to_string()),
                        ..run
                    },
                );
                Err(err)
            }
        }
    }

    /// Takes the supervisor's last snapshot of a prepared run: checks that the run changed
    /// nothing, saves what it found, and removes its worktree. Calling it again returns the
    /// same result. If saving fails, the run is kept so the call can be repeated.
    pub fn finish_review_run(
        &self,
        review_id: &str,
        run_id: &str,
        snapshot: RunSnapshot,
    ) -> Result<ReviewRunResult, GitCraftError> {
        if !snapshot.state.is_finished() {
            return Err(GitCraftError::message("The run has not ended yet."));
        }
        let key = (self.common_dir(), run_id.to_owned());
        // Taken out while it is worked on, so that two calls cannot save it at once.
        let pending = {
            let mut table = pending_runs();
            match table.get(&key) {
                Some(p) if p.review_id == review_id => table.remove(&key),
                _ => None,
            }
        };
        let store = self.review_store();
        let detail = match store.read_review(review_id) {
            Ok(detail) => detail,
            Err(err) => {
                let deleted = was_deleted(&store, review_id);
                if let Some(pending) = pending {
                    if deleted {
                        let _ = self.remove_review_worktree(pending.tree);
                    } else {
                        pending_runs().insert(key, pending);
                    }
                }
                return Err(err);
            }
        };
        let run = detail
            .runs
            .iter()
            .find(|r| r.id == run_id)
            .cloned()
            .ok_or_else(|| GitCraftError::message("That run is not part of this review."))?;
        let Some(pending) = pending else {
            return if run.state.is_active() {
                Err(GitCraftError::message(
                    "This run was not prepared here, or is being finished.",
                ))
            } else {
                Ok(result_of(run))
            };
        };
        if !run.state.is_active() {
            let _ = self.remove_review_worktree(pending.tree);
            return Ok(result_of(run));
        }
        // An earlier attempt may have saved what the run found and failed before its record.
        // That stands, whatever this attempt would have made of the run.
        let outcome = match store.complete_saved_run(review_id, run_id) {
            Ok(Some(saved)) => Ok(result_of(saved)),
            Ok(None) => self.save_run(&store, &detail, run, &pending, snapshot),
            Err(err) => Err(err),
        };
        match outcome {
            Ok(result) => {
                // The result is saved. A worktree that cannot be removed now is listed as
                // left over.
                let _ = self.remove_review_worktree(pending.tree);
                Ok(result)
            }
            Err(err) => {
                pending_runs().insert(key, pending);
                Err(err)
            }
        }
    }

    fn save_run(
        &self,
        store: &ReviewStore,
        detail: &ReviewDetail,
        run: ReviewRun,
        pending: &Pending,
        snapshot: RunSnapshot,
    ) -> Result<ReviewRunResult, GitCraftError> {
        let review_id = pending.review_id.as_str();
        // The worktree is checked first, however the run ended.
        let verdict = self.verify_review_worktree(&pending.tree);
        let run = ReviewRun {
            supervisor_run_id: Some(snapshot.run_id),
            model_used: snapshot.model_used,
            input_tokens: snapshot.input_tokens,
            output_tokens: snapshot.output_tokens,
            finished_at_ms: Some(now_ms()),
            ..run
        };
        let end = |state: ReviewRunOutcome, error: Option<String>, raw_output: Option<String>| {
            let ended = ReviewRun {
                state,
                error,
                raw_output,
                ..run.clone()
            };
            store.update_run(review_id, ended.clone())?;
            Ok::<_, GitCraftError>(ended)
        };
        if !verdict.is_clean() {
            let details: Vec<&str> = verdict.failures.iter().map(|f| f.detail.as_str()).collect();
            let ended = end(ReviewRunOutcome::Tampered, Some(details.join(" ")), None)?;
            return Ok(ReviewRunResult::Tampered {
                run: ended,
                failures: verdict.failures,
            });
        }
        let failed = |state, error| {
            Ok(ReviewRunResult::Failed {
                run: end(state, error, None)?,
            })
        };
        match snapshot.state {
            RunState::Cancelled => return failed(ReviewRunOutcome::Cancelled, snapshot.error),
            RunState::TimedOut => return failed(ReviewRunOutcome::TimedOut, snapshot.error),
            RunState::Failed => return failed(ReviewRunOutcome::Failed, snapshot.error),
            RunState::Succeeded | RunState::Queued | RunState::Running => {}
        }
        let unreadable = |text: Option<String>| {
            let error = "The agent's answer could not be read.".to_owned();
            let raw = text.as_deref().map(raw_excerpt);
            Ok(ReviewRunResult::Failed {
                run: end(ReviewRunOutcome::Failed, Some(error), raw)?,
            })
        };
        let Some(text) = snapshot.result_text else {
            return unreadable(None);
        };
        if let Some(message_id) = &pending.message_id {
            let still_there = |c: &&ReviewComment| detail.comments.iter().any(|now| now.id == c.id);
            let Some(comment) = pending.sent.first().filter(still_there) else {
                return failed(
                    ReviewRunOutcome::Failed,
                    Some("The comment this reply was about no longer exists.".into()),
                );
            };
            let parsed = parse_follow_up_result(&text, comment);
            if parsed.answer.is_empty() {
                return unreadable(Some(text));
            }
            let succeeded = ReviewRun {
                state: ReviewRunOutcome::Succeeded,
                ..run.clone()
            };
            let ended = store.apply_follow_up(review_id, succeeded, parsed, message_id)?;
            return Ok(result_of(ended));
        }
        // Read against the comments as the agent saw them. Applying the result then keeps
        // whatever the user has done to them since.
        let parsed =
            parse_review_result(&text, &pending.files, pending.context_given, &pending.sent);
        if parsed.unparsed_text.is_some() {
            return unreadable(parsed.unparsed_text);
        }
        let succeeded = ReviewRun {
            state: ReviewRunOutcome::Succeeded,
            ..run.clone()
        };
        let sent: Vec<String> = pending.sent.iter().map(|c| c.id.clone()).collect();
        let saved = store.apply_review_result(review_id, succeeded, parsed, &sent)?;
        Ok(ReviewRunResult::Saved { run: saved })
    }

    /// Gives up on a run that will not be finished: its worktree is removed and it is
    /// recorded as cancelled. A run that has already ended is left as it is. A run another
    /// running GitCraft owns, or one being finished, is refused.
    pub fn discard_review_run(&self, review_id: &str, run_id: &str) -> Result<(), GitCraftError> {
        let key = (self.common_dir(), run_id.to_owned());
        // Taken out first, so that it cannot be finished while it is being removed.
        let pending = {
            let mut table = pending_runs();
            match table.get(&key) {
                Some(p) if p.review_id == review_id => table.remove(&key),
                _ => None,
            }
        };
        let result = self.cancel_run(review_id, run_id, pending.is_some());
        match (result, pending) {
            // Nothing is left to record, and giving the run up is all that was asked.
            (Err(_), Some(pending)) if was_deleted(&self.review_store(), review_id) => {
                self.remove_review_worktree(pending.tree)
            }
            (Err(err), Some(pending)) => {
                pending_runs().insert(key, pending);
                Err(err)
            }
            (result, _) => result,
        }
    }

    /// `held` says this process had the run prepared, and now has it to itself.
    fn cancel_run(&self, review_id: &str, run_id: &str, held: bool) -> Result<(), GitCraftError> {
        let store = self.review_store();
        let run = store
            .read_review(review_id)?
            .runs
            .into_iter()
            .find(|r| r.id == run_id)
            .ok_or_else(|| GitCraftError::message("That run is not part of this review."))?;
        if !run.state.is_active() {
            if held {
                let _ = self.remove_leftover_review_worktree(run_id);
            }
            return Ok(());
        }
        let root = self.review_root();
        let in_use = run
            .owner
            .as_deref()
            .is_some_and(|id| owner::is_alive(&root, id));
        if !held && in_use {
            return Err(GitCraftError::message(
                "This run is being finished, or belongs to another GitCraft.",
            ));
        }
        // Recorded first: if that fails, the run keeps its worktree and can still be finished.
        store.cancel_run(review_id, run_id)?;
        // A worktree that cannot be removed is listed as left over. The run has ended either
        // way, so that another can start.
        let _ = self.remove_leftover_review_worktree(run_id);
        Ok(())
    }

    /// Gives up this GitCraft's runs of a review as it quits, including one still being
    /// prepared. Each is recorded as cancelled, and its worktree is marked for
    /// `remove_discarded_review_worktrees` and not removed here: that can take long.
    pub fn abandon_review_runs_for_quit(&self, review_id: &str) -> Result<(), GitCraftError> {
        // From here no further run is recorded.
        quitting().insert(self.common_dir());
        let store = self.review_store();
        let me = owner::current(&self.review_root())?;
        let mine = store
            .runs_file(review_id)?
            .into_iter()
            .filter(|run| run.state.is_active() && run.owner.as_deref() == Some(me.as_str()));
        for run in mine {
            // Marked first, so that a copy whose record cannot be written is still removed
            // once this GitCraft is gone.
            let marks = self.discarded_marks();
            std::fs::create_dir_all(&marks)?;
            // The mark names the owner, which says when this process has ended.
            std::fs::write(marks.join(&run.id), me.as_bytes())?;
            pending_runs().remove(&(self.common_dir(), run.id.clone()));
            store.cancel_run(review_id, &run.id)?;
        }
        Ok(())
    }

    /// Removes the worktrees of runs given up as GitCraft quit, once that process has ended,
    /// and returns how many. It does not ask: nobody was working in them. One that cannot be removed loses its mark, so
    /// that it is listed as left over.
    pub fn remove_discarded_review_worktrees(&self) -> Result<u32, GitCraftError> {
        let marked = self.discarded_run_ids()?;
        if marked.is_empty() {
            return Ok(0);
        }
        let unused: Vec<String> = self
            .unused_review_worktrees()?
            .into_iter()
            .map(|left| left.run_id)
            .collect();
        let mut removed = 0;
        let root = self.review_root();
        for run_id in marked {
            // Until it ends, its preparation or save may still be using the copy.
            let owner = std::fs::read_to_string(self.discarded_marks().join(&run_id))?;
            if !owner.is_empty() && owner::is_alive(&root, &owner) {
                continue;
            }
            let present = self.review_root().join("worktrees").join(&run_id).exists();
            if unused.contains(&run_id) {
                if self.remove_leftover_review_worktree(&run_id).is_ok() {
                    removed += 1;
                }
            } else if present {
                // Still in use. The mark waits.
                continue;
            }
            let _ = std::fs::remove_file(self.discarded_marks().join(&run_id));
        }
        Ok(removed)
    }

    /// Where the runs whose worktrees may be removed without asking are named.
    fn discarded_marks(&self) -> PathBuf {
        self.review_root().join("discarded")
    }

    fn discarded_run_ids(&self) -> Result<Vec<String>, GitCraftError> {
        let entries = match std::fs::read_dir(self.discarded_marks()) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut found = Vec::new();
        for entry in entries {
            found.extend(entry?.file_name().into_string().ok());
        }
        Ok(found)
    }

    /// The review worktrees to ask the user about: those no running GitCraft is using, such as
    /// ones a crash left behind. They are removed only when the user asks.
    pub fn abandoned_review_worktrees(&self) -> Result<Vec<ReviewLeftoverWorktree>, GitCraftError> {
        let marked = self.discarded_run_ids()?;
        let mut unused = self.unused_review_worktrees()?;
        unused.retain(|left| !marked.contains(&left.run_id));
        Ok(unused)
    }

    /// Every review worktree no running GitCraft is using.
    fn unused_review_worktrees(&self) -> Result<Vec<ReviewLeftoverWorktree>, GitCraftError> {
        let common_dir = self.common_dir();
        let mut live: Vec<String> = pending_runs()
            .keys()
            .filter(|(dir, _)| *dir == common_dir)
            .map(|(_, run)| run.clone())
            .collect();
        let store = self.review_store();
        let root = self.review_root();
        // The review each run belongs to.
        let mut made_for: HashMap<String, (String, Option<String>)> = HashMap::new();
        // Every review, including one that cannot be opened: its agent may be running in
        // another GitCraft all the same.
        for summary in store.list_reviews()? {
            let branch = (!summary.branch.is_empty()).then_some(summary.branch);
            for run in store.runs_file(&summary.id)? {
                let alive = run
                    .owner
                    .as_deref()
                    .is_some_and(|id| owner::is_alive(&root, id));
                if run.state.is_active() && alive {
                    live.push(run.id.clone());
                }
                made_for.insert(run.id, (summary.id.clone(), branch.clone()));
            }
        }
        Ok(self
            .leftover_review_worktrees(&live)?
            .into_iter()
            .map(|run_id| {
                let path = root.join("worktrees").join(&run_id);
                let modified_at_ms = std::fs::symlink_metadata(&path)
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|since| since.as_millis() as u64);
                let (review_id, branch) = match made_for.remove(&run_id) {
                    Some((review, branch)) => (Some(review), branch),
                    None => (None, None),
                };
                ReviewLeftoverWorktree {
                    path: path.to_string_lossy().into_owned(),
                    run_id,
                    review_id,
                    branch,
                    modified_at_ms,
                }
            })
            .collect())
    }
}

/// The comments of `ids`, in that order.
fn sent_comments(comments: &[ReviewComment], ids: &[String]) -> Vec<ReviewComment> {
    ids.iter()
        .filter_map(|id| comments.iter().find(|c| &c.id == id).cloned())
        .collect()
}

/// Whether the review is gone, as opposed to unreadable.
fn was_deleted(store: &ReviewStore, review_id: &str) -> bool {
    store
        .list_reviews()
        .is_ok_and(|all| all.iter().all(|r| r.id != review_id))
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
