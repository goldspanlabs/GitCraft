#![allow(clippy::empty_line_after_doc_comments)]

mod agents;
mod commit_message;
mod compare;
mod diff;
mod git_cli;
mod graph;
mod highlight;
mod markdown;
mod models;
mod ops;
mod review;
mod status;
mod validation;
mod watcher;
mod workspace;
mod worktree;

pub use agents::interface::{
    agent_binary_name, agent_display_name, agent_install_hint, agent_sign_in_command,
    build_commit_message_request, commit_message_presets, parse_commit_message_result, probe_agent,
    resolve_agent_model, stop_agent_probes,
};
pub use agents::tasks::commit_message::{
    CommitMessageDraft, CommitMessageInput, CommitMessageOptions, CommitMessagePreset,
};
pub use agents::tasks::review::ReviewRunOptions;
pub use agents::AgentSupervisor;
pub use agents::{
    AgentAdapter, AgentAuthState, AgentError, AgentFoundVia, AgentListedModel, AgentModelSetting,
    AgentModelTier, AgentProbe, AgentTaskKind, EnvVar, RunEvent, RunEventKind, RunRequest,
    RunSnapshot, RunState,
};
pub use models::*;
pub use ops::{clone_repository, init_repository};
pub use review::{
    context::{
        ReviewBaseCandidate, ReviewBlockSize, ReviewContextPreview, ReviewExcludedFile, ReviewPlan,
        ReviewPlanProblem, ReviewRefChoice, ReviewRefKind, ReviewSizeLevel,
    },
    interface::{NewReviewComment, ReviewTerminalPayload},
    lifecycle::{PreparedReviewRun, ReviewLeftoverWorktree, ReviewRunResult},
    view::{ReviewBranchState, ReviewChanges, ReviewPlacedComment, ReviewView, ReviewViewFile},
    worktree_run::{ReviewTamperCheck, ReviewTamperFailure},
    FinishedReview, Review, ReviewAgent, ReviewAnchor, ReviewBranchKind, ReviewComment,
    ReviewCommentCheck, ReviewCommentOrigin, ReviewCommentPatch, ReviewCommentStatus,
    ReviewConversation, ReviewCounts, ReviewDecision, ReviewDepth, ReviewDetail, ReviewDiffRow,
    ReviewFocusToggles, ReviewInstruction, ReviewIntent, ReviewIntentSource, ReviewMessage,
    ReviewMessageKind, ReviewMessageRole, ReviewMessageState, ReviewPhase, ReviewPointer,
    ReviewProblem, ReviewProposal, ReviewProposalKind, ReviewProposalState, ReviewReport,
    ReviewResolver, ReviewRun, ReviewRunKind, ReviewRunOutcome, ReviewSettings, ReviewSeverity,
    ReviewSnapshotKey, ReviewState, ReviewSummary, ReviewViewedFile,
};
pub use workspace::{
    AllocatedServicePort, WorkspaceConfig, WorkspaceInfo, WorkspaceRepoCommand,
    WorkspaceServiceConfig,
};

/// Checks whether the `git` CLI is installed, runnable and recent enough.
pub fn check_git_availability() -> GitAvailability {
    git_cli::check_availability()
}

/// The oldest supported git version, such as `2.39`.
pub fn minimum_git_version() -> String {
    git_cli::minimum_version()
}

/// Renders Markdown into an HTML fragment for previewing.
pub fn render_markdown_html(markdown: String) -> String {
    markdown::render_html(&markdown)
}

/// Renders a block-level rich diff between two Markdown versions as an HTML fragment.
pub fn render_markdown_diff_html(
    old_markdown: Option<String>,
    new_markdown: Option<String>,
) -> String {
    markdown::render_diff_html(old_markdown.as_deref(), new_markdown.as_deref())
}

/// Renders a Markdown comparison, resolving removed assets from a renamed file's original path.
pub fn render_compare_markdown_html(
    old_markdown: Option<String>,
    new_markdown: Option<String>,
    old_path: Option<String>,
) -> String {
    markdown::render_diff_with_old_path(
        old_markdown.as_deref(),
        new_markdown.as_deref(),
        old_path.as_deref(),
    )
}

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, Mutex, OnceLock,
    },
};

/// One mutation lock per repository (keyed by its canonical common dir), shared by every
/// session that opens it. A session per checkout or window would otherwise each hold its own
/// lock and race on refs and `.git/index.lock`.
fn mutation_lock_for(common_dir: PathBuf) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = validation::canonical_or_given(&common_dir);
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(locks.entry(key).or_default())
}

pub struct RepoSession {
    pub(crate) path: PathBuf,
    pub(crate) git_dir: PathBuf,
    /// The shared Git directory, resolved while the checkout is certainly there.
    common_dir: String,
    pub(crate) sync_repo: gix::ThreadSafeRepository,
    mutation_lock: Arc<Mutex<()>>,
    dirty: Arc<AtomicBool>,
    graph_dirty: Arc<AtomicBool>,
    worktrees_dirty: Arc<AtomicBool>,
    watcher_ready: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    commit_sort: AtomicU8,
    graph_cache: graph::SharedGraphCache,
    compare_eligibility: Mutex<compare::BranchEligibility>,
}

impl Drop for RepoSession {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

impl RepoSession {
    pub fn new(path: String) -> Result<Self, GitCraftError> {
        Self::open(path)
    }

    /// The canonical path of the repository's shared Git directory. Every checkout of one
    /// repository reports the same value, so it identifies the repository itself and stays
    /// valid after a linked worktree is deleted or pruned.
    pub fn common_dir(&self) -> String {
        self.common_dir.clone()
    }

    pub fn open(path: impl Into<PathBuf>) -> Result<Self, GitCraftError> {
        let path = path.into();
        if !path.join(".git").exists() {
            return Err(GitCraftError::message("not a Git repository"));
        }
        let sync_repo =
            gix::ThreadSafeRepository::open(&path).map_err(GitCraftError::from_display)?;
        let (git_dir, common_dir) = {
            let repo = sync_repo.to_thread_local();
            (repo.git_dir().to_owned(), repo.common_dir().to_owned())
        };
        let dirty = Arc::new(AtomicBool::new(false));
        let graph_dirty = Arc::new(AtomicBool::new(false));
        let worktrees_dirty = Arc::new(AtomicBool::new(false));
        let watcher_ready = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        watcher::spawn_dirty_watcher(
            &path,
            &git_dir,
            &common_dir,
            watcher::WatchFlags {
                status_dirty: Arc::clone(&dirty),
                graph_dirty: Arc::clone(&graph_dirty),
                worktrees_dirty: Arc::clone(&worktrees_dirty),
                ready: Arc::clone(&watcher_ready),
                stopped: Arc::clone(&stopped),
            },
        );
        highlight::prewarm();
        // A linked worktree's own spelling of it goes through the worktree's git directory,
        // which is gone once the worktree is removed.
        let resolved_common_dir = validation::canonical_or_given(&common_dir)
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            path,
            git_dir,
            common_dir: resolved_common_dir,
            sync_repo,
            mutation_lock: mutation_lock_for(common_dir),
            dirty,
            graph_dirty,
            worktrees_dirty,
            watcher_ready,
            stopped,
            commit_sort: AtomicU8::new(0),
            graph_cache: Default::default(),
            compare_eligibility: Mutex::default(),
        })
    }

    /// Whether the background watcher has set up its watches. Not part of the app's API:
    /// tests wait for this before making the change they expect to be noticed.
    #[doc(hidden)]
    pub fn is_watcher_ready(&self) -> bool {
        self.watcher_ready.load(Ordering::Acquire)
    }

    /// Serializes mutating git operations on this repository so concurrent UI requests, even
    /// from different sessions, never race on `.git/index.lock` or ref updates.
    pub(crate) fn with_mutation_lock<T>(
        &self,
        f: impl FnOnce() -> Result<T, GitCraftError>,
    ) -> Result<T, GitCraftError> {
        let _guard = self
            .mutation_lock
            .lock()
            .map_err(|_| GitCraftError::message("mutation queue poisoned"))?;
        f()
    }

    /// Acquires the session mutation lock and executes a single mutating git CLI command.
    pub(crate) fn mutate(&self, args: &[&str]) -> Result<(), GitCraftError> {
        self.with_mutation_lock(|| {
            git_cli::mutate(&self.path, args)?;
            Ok(())
        })
    }

    /// True if anything relevant changed (working tree, index, refs) since the last call.
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// True if refs, HEAD or config changed, so the graph and ref lists need reloading.
    /// Plain working-tree edits only need a status refresh.
    pub fn take_graph_dirty(&self) -> bool {
        self.graph_dirty.swap(false, Ordering::AcqRel)
    }

    /// True if an inactive sibling worktree's working tree or index changed, so sidebar
    /// dirty counts need refreshing without touching the active checkout's status or graph.
    pub fn take_worktrees_dirty(&self) -> bool {
        self.worktrees_dirty.swap(false, Ordering::AcqRel)
    }

    /// Chooses the order used by the graph queries. Takes effect on the next query.
    pub fn set_commit_sort(&self, sort: CommitSort) {
        self.commit_sort.store(sort.to_u8(), Ordering::Release);
    }

    fn commit_sort(&self) -> CommitSort {
        CommitSort::from_u8(self.commit_sort.load(Ordering::Acquire))
    }

    pub fn get_commit_graph(
        &self,
        offset: u32,
        limit: u32,
        search_query: Option<String>,
    ) -> Result<Vec<CommitRow>, GitCraftError> {
        graph::get_commit_graph(
            &self.sync_repo,
            &self.graph_cache,
            offset,
            limit,
            search_query,
            self.commit_sort(),
        )
    }

    pub fn get_branch_graph(
        &self,
        offset: u32,
        limit: u32,
        search_query: Option<String>,
    ) -> Result<Vec<CommitRow>, GitCraftError> {
        graph::get_branch_graph(
            &self.sync_repo,
            &self.graph_cache,
            offset,
            limit,
            search_query,
            self.commit_sort(),
        )
    }

    pub fn graph_state_token(&self, scoped: bool) -> Result<u64, GitCraftError> {
        graph::graph_state_token(&self.sync_repo, scoped, self.commit_sort())
    }

    pub fn index_commit_graph(&self, scoped: bool) -> Result<GraphIndexSummary, GitCraftError> {
        graph::index_commit_graph(
            &self.sync_repo,
            &self.graph_cache,
            scoped,
            self.commit_sort(),
        )
    }

    pub fn find_commit_index(
        &self,
        oid_hex: String,
        scoped: bool,
    ) -> Result<Option<u32>, GitCraftError> {
        graph::find_commit_index(
            &self.sync_repo,
            &self.graph_cache,
            &oid_hex,
            scoped,
            self.commit_sort(),
        )
    }

    pub fn cached_graph_window(
        &self,
        offset: u32,
        limit: u32,
        scoped: bool,
    ) -> Option<Vec<CommitRow>> {
        graph::cached_graph_window(
            &self.sync_repo,
            &self.graph_cache,
            offset,
            limit,
            scoped,
            self.commit_sort(),
        )
    }

    pub fn get_commit_detail(&self, oid_hex: String) -> Result<CommitDetail, GitCraftError> {
        graph::get_commit_detail(&self.path, &self.sync_repo, &oid_hex)
    }

    pub fn get_commit_diff(
        &self,
        oid_hex: String,
        path: Option<String>,
    ) -> Result<Vec<DiffRow>, GitCraftError> {
        diff::commit_diff(&self.path, &oid_hex, path.as_deref())
    }

    pub fn get_working_diff(
        &self,
        path: Option<String>,
        staged: bool,
    ) -> Result<Vec<DiffRow>, GitCraftError> {
        diff::working_tree_file(&self.path, path.as_deref(), staged)
    }

    pub fn get_commit_file_content(
        &self,
        oid_hex: String,
        path: String,
    ) -> Result<Option<String>, GitCraftError> {
        diff::commit_file_content(&self.sync_repo, &oid_hex, &path)
    }

    pub fn get_working_file_content(
        &self,
        path: String,
        staged: bool,
    ) -> Result<Option<String>, GitCraftError> {
        diff::working_file_content(&self.path, &self.sync_repo, &path, staged)
    }

    pub fn get_commit_file_versions(
        &self,
        oid_hex: String,
        path: String,
    ) -> Result<FileContentPair, GitCraftError> {
        diff::commit_file_content_pair(&self.path, &self.sync_repo, &oid_hex, &path)
    }

    pub fn get_working_file_versions(
        &self,
        path: String,
        staged: bool,
    ) -> Result<FileContentPair, GitCraftError> {
        diff::working_file_content_pair(&self.path, &self.sync_repo, &path, staged)
    }

    pub fn get_repo_asset(
        &self,
        path: String,
        commit_oid: Option<String>,
        staged: bool,
        old_side: bool,
    ) -> Result<Option<Vec<u8>>, GitCraftError> {
        diff::read_repo_asset(
            &self.path,
            &self.sync_repo,
            &path,
            commit_oid.as_deref(),
            staged,
            old_side,
        )
    }

    pub fn list_branches(&self) -> Result<Vec<BranchInfo>, GitCraftError> {
        graph::list_branches(&self.path, &self.sync_repo)
    }

    pub fn list_tags(&self) -> Result<Vec<TagInfo>, GitCraftError> {
        graph::list_tags(&self.sync_repo)
    }

    pub fn highlight(&self, text: &str, extension: &str) -> Vec<StyleSpan> {
        highlight::highlight(text, extension)
    }
}

uniffi::include_scaffolding!("gitcraft_core");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_of_one_repository_share_a_mutation_lock() {
        let dir = tempfile::tempdir().unwrap();
        let git_dir = dir.path().join(".git");
        std::fs::create_dir(&git_dir).unwrap();
        let other = tempfile::tempdir().unwrap();
        let a = mutation_lock_for(git_dir.clone());
        let b = mutation_lock_for(git_dir.join("../.git"));
        let c = mutation_lock_for(other.path().to_path_buf());
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &c));
    }
}
