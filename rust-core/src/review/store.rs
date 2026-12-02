//! Where reviews live on disk: `<git-dir>/gitcraft/reviews/<id>/` (section 5 of
//! `docs/agent-phase2-spec.md`).
//!
//! Every file is written atomically, carries a schema version, and a file from a newer
//! GitCraft is left alone. Writers in the same repository take an advisory lock, one write at
//! a time. Nothing here holds a credential, and nothing is deleted unless the caller asks.

use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::io::AsRawFd,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::{
    model::*,
    parse::{ParsedFollowUp, ParsedReview},
    snapshot::{self, is_oid, SnapshotHeader},
};
use crate::GitCraftError;

/// The most any single piece of text may hold. A defence against a runaway caller, far above
/// what the prompts ever send.
const MAX_TEXT_BYTES: usize = 256 * 1024;
const MAX_TITLE_BYTES: usize = 1024;
/// The key of the header line that starts a conversation file.
const CONVERSATION_VERSION_KEY: &str = "conversation_schema_version";

pub struct ReviewStore {
    /// `<git-dir>/gitcraft`
    root: PathBuf,
}

/// A list file: a version, and the items.
#[derive(Serialize, Deserialize)]
struct ListFile<T> {
    #[serde(default = "current_version")]
    schema_version: u32,
    items: Vec<T>,
    /// Proposals whose change is already in `items`. It is written in the same file write as
    /// the change, so a crash cannot leave one without the other (see `resolve_proposal`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    applied: Vec<String>,
    /// What each applied review run came to, written with the comments it changed (see
    /// `apply_review_result`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    results: Vec<AppliedResult>,
}

/// A finished review run, whole: its record, and what it set on the review.
#[derive(Clone, Serialize, Deserialize)]
struct AppliedResult {
    run: ReviewRun,
    intent: Option<ReviewIntent>,
}

/// What a list file records beside its items.
#[derive(Default)]
struct Notes {
    applied: Vec<String>,
    results: Vec<AppliedResult>,
}

/// Finishes the job if the app stopped part way through saving a review's result. The comments
/// and the whole result are written first, so the run's record and the review can be brought up
/// to date from them. A review that is already up to date is left as it is, so nothing set
/// since is replaced. Returns whether `runs` changed.
fn recover(results: &[AppliedResult], review: &mut Review, runs: &mut [ReviewRun]) -> bool {
    let mut changed = false;
    for result in results {
        let Some(run) = runs.iter_mut().find(|r| r.id == result.run.id) else {
            continue;
        };
        if run.state.is_active() {
            *run = result.run.clone();
            changed = true;
        }
    }
    if let Some(latest) = results.last() {
        let finished = latest.run.finished_at_ms;
        if review.last_reviewed_at_ms < finished {
            review.last_reviewed_at_ms = finished;
            review.intent = latest.intent.clone();
        }
    }
    changed
}

fn current_version() -> u32 {
    SCHEMA_VERSION
}

/// Why a file could not be used.
enum FileProblem {
    Missing,
    Newer(u32),
    Damaged(String),
    /// It could not be opened or read, which says nothing about what it holds, such as when
    /// permission is missing or the system is out of file handles. It is never moved.
    Unreadable(String),
}

impl FileProblem {
    fn into_error(self, what: &str) -> GitCraftError {
        match self {
            FileProblem::Missing => GitCraftError::message(format!("The review's {what} is missing.")),
            FileProblem::Newer(_) => GitCraftError::message(
                "This review was made by a newer version of GitCraft, so it was left unchanged.",
            ),
            FileProblem::Unreadable(reason) => GitCraftError::message(format!(
                "The review's {what} could not be read ({reason}). It was left as it is."
            )),
            FileProblem::Damaged(reason) => GitCraftError::message(format!(
                "The review's {what} could not be read ({reason}). The file was kept, renamed to end in .corrupt."
            )),
        }
    }
}

// ---------------------------------------------------------------------------------------
// Small helpers

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 128 random bits as 32 lowercase hex characters, from the operating system.
fn new_id() -> Result<String, GitCraftError> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| GitCraftError::message(format!("Could not make an id: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// A stored id is exactly what `new_id` makes. Anything else never becomes part of a path.
pub(crate) fn is_valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A repository-relative path as an agent or a user reports it: no root, no `..`, no NUL.
pub(crate) fn is_plain_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn check_text(name: &str, text: &str, max: usize) -> Result<(), GitCraftError> {
    if text.len() > max {
        return Err(GitCraftError::message(format!(
            "The {name} is too large (the limit is {max} bytes)."
        )));
    }
    Ok(())
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `path` so that a reader sees the old file or the new one, never half.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), GitCraftError> {
    let dir = path
        .parent()
        .ok_or_else(|| GitCraftError::message("The file has no folder."))?;
    let tmp = dir.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        // Make the rename itself durable. Not every filesystem allows this, so it is best effort.
        if let Ok(dir_file) = File::open(dir) {
            let _ = dir_file.sync_all();
        }
        Ok(())
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(GitCraftError::message(format!(
            "Could not save the review: {err}"
        )));
    }
    Ok(())
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), GitCraftError> {
    let bytes = serde_json::to_vec_pretty(value).map_err(GitCraftError::from_display)?;
    write_atomic(path, &bytes)
}

/// Reads and checks a versioned JSON file. Does not move anything.
fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, FileProblem> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(FileProblem::Missing),
        Err(err) => return Err(FileProblem::Unreadable(err.to_string())),
    };
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| FileProblem::Damaged(e.to_string()))?;
    let found = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(u64::from(SCHEMA_VERSION)) as u32;
    if found > SCHEMA_VERSION {
        return Err(FileProblem::Newer(found));
    }
    serde_json::from_value(value).map_err(|e| FileProblem::Damaged(e.to_string()))
}

/// Moves a file that cannot be read out of the way, without deleting it. The caller holds the
/// store lock, so a writer cannot be replacing the file at the same moment.
pub(crate) fn set_aside(path: &Path) {
    let stamp = now_ms();
    // Two damaged copies of one file can be set aside within a millisecond. A rename replaces
    // its target, so the name must not already be taken, or the first copy would be lost.
    for attempt in 0u32.. {
        let mut name = path.as_os_str().to_owned();
        if attempt == 0 {
            name.push(format!(".corrupt-{stamp}"));
        } else {
            name.push(format!(".corrupt-{stamp}-{attempt}"));
        }
        let target = PathBuf::from(name);
        if fs::symlink_metadata(&target).is_err() {
            let _ = fs::rename(path, &target);
            return;
        }
    }
}

fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            // `symlink_metadata`, so a link is counted as a link and never followed.
            if let Ok(meta) = fs::symlink_metadata(entry.path()) {
                if meta.is_dir() {
                    total += dir_size(&entry.path());
                } else {
                    total += meta.len();
                }
            }
        }
    }
    total
}

/// An advisory lock on the store, released when dropped.
struct LockGuard {
    file: File,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        // SAFETY: the descriptor is open for as long as `file` is.
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

// ---------------------------------------------------------------------------------------
// The store

/// What `ReviewStore::create_review` needs beyond the review itself: the diff to keep.
pub struct NewSnapshot {
    pub header: SnapshotHeader,
    pub patch: String,
}

impl ReviewStore {
    /// `git_dir` is the repository's common git directory, so linked worktrees share reviews.
    pub fn open(git_dir: &Path) -> Self {
        Self {
            root: git_dir.join("gitcraft"),
        }
    }

    fn reviews_dir(&self) -> PathBuf {
        self.root.join("reviews")
    }

    fn review_dir(&self, id: &str) -> Result<PathBuf, GitCraftError> {
        if !is_valid_id(id) {
            return Err(GitCraftError::message("The review id is not valid."));
        }
        Ok(self.reviews_dir().join(id))
    }

    fn lock(&self) -> Result<LockGuard, GitCraftError> {
        fs::create_dir_all(self.reviews_dir()).map_err(GitCraftError::from_display)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join("LOCK"))
            .map_err(GitCraftError::from_display)?;
        // SAFETY: the descriptor is open for as long as `file` is.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(GitCraftError::message("Could not lock the review store."));
        }
        Ok(LockGuard { file })
    }

    /// Moves a damaged file aside, but only if it is still damaged once the lock is held. A
    /// writer may have replaced it with a good file between the failed read and now, and that
    /// file must not be moved. `locked` says the caller already holds the lock, which cannot
    /// be taken twice. `T` is the type the caller failed to read the file as: a file that is
    /// valid JSON but the wrong shape is damaged too, and must be judged the same way.
    fn quarantine<T: DeserializeOwned>(&self, path: &Path, locked: bool) {
        let _guard = if locked {
            None
        } else {
            match self.lock() {
                Ok(guard) => Some(guard),
                Err(_) => return,
            }
        };
        if let Err(FileProblem::Damaged(_)) = read_json::<T>(path) {
            set_aside(path);
        }
    }

    /// Loads a review's own file for reading or changing. A damaged file is set aside.
    /// Callers inside `mutate` hold the lock and pass `locked: true`.
    fn load_review_with(&self, id: &str, locked: bool) -> Result<Review, GitCraftError> {
        let dir = self.review_dir(id)?;
        let path = dir.join("review.json");
        match read_json::<Review>(&path) {
            Ok(review) if review.id == id => Ok(review),
            // A good file that names another review is left where it is.
            Ok(_) => {
                Err(FileProblem::Damaged("the id does not match".into()).into_error("main file"))
            }
            Err(FileProblem::Damaged(reason)) => {
                self.quarantine::<Review>(&path, locked);
                Err(FileProblem::Damaged(reason).into_error("main file"))
            }
            Err(other) => Err(other.into_error("main file")),
        }
    }

    fn load_review(&self, id: &str) -> Result<Review, GitCraftError> {
        self.load_review_with(id, true)
    }

    fn read_list_with<T: DeserializeOwned>(
        &self,
        dir: &Path,
        file: &str,
        locked: bool,
    ) -> Result<Vec<T>, GitCraftError> {
        let path = dir.join(file);
        match read_json::<ListFile<T>>(&path) {
            Ok(list) => Ok(list.items),
            Err(FileProblem::Missing) => Ok(Vec::new()),
            Err(FileProblem::Damaged(reason)) => {
                self.quarantine::<ListFile<T>>(&path, locked);
                Err(FileProblem::Damaged(reason).into_error(file))
            }
            Err(other) => Err(other.into_error(file)),
        }
    }

    /// For callers that hold the lock (everything inside `mutate`).
    fn read_list<T: DeserializeOwned>(
        &self,
        dir: &Path,
        file: &str,
    ) -> Result<Vec<T>, GitCraftError> {
        self.read_list_with(dir, file, true)
    }

    /// What `file` records beside the items it holds.
    fn read_notes(&self, dir: &Path, file: &str) -> Notes {
        read_json::<ListFile<serde_json::Value>>(&dir.join(file))
            .map(|list| Notes {
                applied: list.applied,
                results: list.results,
            })
            .unwrap_or_default()
    }

    /// Writes the items and keeps the file's notes as they were.
    fn write_list<T: Serialize>(
        &self,
        dir: &Path,
        file: &str,
        items: Vec<T>,
    ) -> Result<(), GitCraftError> {
        let notes = self.read_notes(dir, file);
        self.write_list_noted(dir, file, items, notes)
    }

    fn write_list_noted<T: Serialize>(
        &self,
        dir: &Path,
        file: &str,
        items: Vec<T>,
        notes: Notes,
    ) -> Result<(), GitCraftError> {
        write_json(
            &dir.join(file),
            &ListFile {
                schema_version: SCHEMA_VERSION,
                items,
                applied: notes.applied,
                results: notes.results,
            },
        )
    }

    /// Runs a change under the lock, then refreshes `updated_at_ms` and `size_bytes`.
    fn mutate<R>(
        &self,
        id: &str,
        change: impl FnOnce(&Self, &Path, &mut Review) -> Result<R, GitCraftError>,
    ) -> Result<R, GitCraftError> {
        let dir = self.review_dir(id)?;
        let _guard = self.lock()?;
        let mut review = self.load_review(id)?;
        let results = self.read_notes(&dir, "comments.json").results;
        // A runs file that cannot be read is left for whatever needs it to report.
        if let Ok(mut runs) = read_json::<ListFile<ReviewRun>>(&dir.join("runs.json")) {
            if recover(&results, &mut review, &mut runs.items) {
                self.write_list(&dir, "runs.json", runs.items)?;
            }
        }
        let result = change(self, &dir, &mut review)?;
        // A comments file that cannot be read leaves the last counts as they were.
        if let Ok(list) = read_json::<ListFile<ReviewComment>>(&dir.join("comments.json")) {
            let count = |status| list.items.iter().filter(|c| c.status == status).count() as u32;
            review.open_comments = count(ReviewCommentStatus::Open);
            review.resolved_comments = count(ReviewCommentStatus::Resolved);
        }
        review.updated_at_ms = now_ms();
        review.size_bytes = dir_size(&dir);
        write_json(&dir.join("review.json"), &review)?;
        Ok(result)
    }

    // ----- reviews -----

    /// Makes a review and saves the diff it is made against. The review appears all at once:
    /// it is built in a hidden folder and renamed into place, so a crash leaves no half review.
    pub fn create_review(
        &self,
        new: NewReview,
        snapshot: NewSnapshot,
    ) -> Result<Review, GitCraftError> {
        for (name, oid) in [
            ("head", &new.head_oid),
            ("base", &new.base_oid),
            ("merge base", &new.merge_base_oid),
        ] {
            if !is_oid(oid) {
                return Err(GitCraftError::message(format!(
                    "The {name} commit id is not valid."
                )));
            }
        }
        if new.branch.trim().is_empty() || new.base_ref.trim().is_empty() {
            return Err(GitCraftError::message(
                "A review needs a branch and a base.",
            ));
        }
        check_text("context", &new.settings.context_text, MAX_TEXT_BYTES)?;
        if snapshot.header.head_oid != new.head_oid
            || snapshot.header.merge_base_oid != new.merge_base_oid
        {
            return Err(GitCraftError::message(
                "The saved diff is for a different commit.",
            ));
        }

        let id = new_id()?;
        let now = now_ms();
        let review = Review {
            schema_version: SCHEMA_VERSION,
            id: id.clone(),
            repo_path_hint: new.repo_path_hint,
            branch: new.branch,
            branch_kind: new.branch_kind,
            base_ref: new.base_ref,
            base_oid: new.base_oid,
            merge_base_oid: new.merge_base_oid.clone(),
            head_oid: new.head_oid.clone(),
            created_at_ms: now,
            updated_at_ms: now,
            last_reviewed_at_ms: None,
            state: ReviewState::Active,
            finished: Vec::new(),
            settings: new.settings,
            intent: None,
            snapshots: vec![ReviewSnapshotKey {
                merge_base_oid: new.merge_base_oid.clone(),
                head_oid: new.head_oid.clone(),
            }],
            size_bytes: 0,
            open_comments: 0,
            resolved_comments: 0,
        };

        let _guard = self.lock()?;
        let hidden = self.reviews_dir().join(format!(".new-{id}"));
        let build = || -> Result<(), GitCraftError> {
            fs::create_dir_all(hidden.join("snapshots")).map_err(GitCraftError::from_display)?;
            snapshot::write_snapshot(&hidden.join("snapshots"), &snapshot.header, &snapshot.patch)?;
            let mut review = review.clone();
            review.size_bytes = dir_size(&hidden);
            write_json(&hidden.join("review.json"), &review)?;
            fs::rename(&hidden, self.reviews_dir().join(&id)).map_err(GitCraftError::from_display)
        };
        if let Err(err) = build() {
            let _ = fs::remove_dir_all(&hidden);
            return Err(err);
        }
        self.load_review(&id)
    }

    /// The reviews list: one small file per review. A review that cannot be opened is still
    /// listed, with the reason.
    pub fn list_reviews(&self) -> Result<Vec<ReviewSummary>, GitCraftError> {
        let entries = match fs::read_dir(self.reviews_dir()) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(GitCraftError::from_display(err)),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_valid_id(&name) || !entry.path().is_dir() {
                continue; // hidden work folders, and anything that is not ours
            }
            let path = entry.path().join("review.json");
            let summary = match read_json::<Review>(&path) {
                Ok(r) if r.id == name => ReviewSummary {
                    id: r.id,
                    branch: r.branch,
                    branch_kind: r.branch_kind,
                    base_ref: r.base_ref,
                    state: r.state,
                    last_reviewed_at_ms: r.last_reviewed_at_ms,
                    updated_at_ms: r.updated_at_ms,
                    agent_adapter: r.settings.agent.adapter,
                    size_bytes: r.size_bytes,
                    open_comments: r.open_comments,
                    resolved_comments: r.resolved_comments,
                    problem: None,
                },
                other => {
                    let problem = match other {
                        Ok(_) => ReviewProblem::Damaged {
                            reason: "the id does not match".into(),
                        },
                        Err(FileProblem::Newer(found)) => ReviewProblem::NewerVersion { found },
                        Err(FileProblem::Missing) => ReviewProblem::Damaged {
                            reason: "the main file is missing".into(),
                        },
                        Err(FileProblem::Unreadable(reason)) => ReviewProblem::Damaged { reason },
                        Err(FileProblem::Damaged(reason)) => {
                            self.quarantine::<Review>(&path, false);
                            ReviewProblem::Damaged { reason }
                        }
                    };
                    ReviewSummary {
                        id: name,
                        branch: String::new(),
                        branch_kind: ReviewBranchKind::Local,
                        base_ref: String::new(),
                        state: ReviewState::Active,
                        last_reviewed_at_ms: None,
                        updated_at_ms: 0,
                        agent_adapter: String::new(),
                        size_bytes: dir_size(&entry.path()),
                        open_comments: 0,
                        resolved_comments: 0,
                        problem: Some(problem),
                    }
                }
            };
            out.push(summary);
        }
        out.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    /// The ids of the reviews whose branch, comments, or conversation mention `query`,
    /// ignoring case, in list order. A review that cannot be read is left out.
    pub fn search_reviews(&self, query: &str) -> Result<Vec<String>, GitCraftError> {
        let query = query.trim().to_lowercase();
        let mentions = |text: &str| text.to_lowercase().contains(&query);
        Ok(self
            .list_reviews()?
            .into_iter()
            .filter(|summary| summary.problem.is_none())
            .filter(|summary| {
                query.is_empty()
                    || mentions(&summary.branch)
                    || self.read_review(&summary.id).is_ok_and(|detail| {
                        detail
                            .comments
                            .iter()
                            .any(|c| mentions(&c.title) || mentions(&c.rationale))
                            || detail
                                .conversation
                                .messages
                                .iter()
                                .any(|m| mentions(&m.text))
                    })
            })
            .map(|summary| summary.id)
            .collect())
    }

    pub fn read_review(&self, id: &str) -> Result<ReviewDetail, GitCraftError> {
        let dir = self.review_dir(id)?;
        let review = self.load_review_with(id, false)?;
        let mut runs: Vec<ReviewRun> = self.read_list_with(&dir, "runs.json", false)?;
        let comments: Vec<ReviewComment> = self.read_list_with(&dir, "comments.json", false)?;
        let instructions: Vec<ReviewInstruction> =
            self.read_list_with(&dir, "instructions.json", false)?;
        let conversation = self.read_conversation(&dir)?;
        let viewed: Vec<ReviewViewedFile> = self.read_list_with(&dir, "viewed.json", false)?;
        // A run and the review's own file are two writes. If the app stopped between them, the
        // run is on disk and the review still names the previous head. The newest review run
        // is the truth, so the review follows it, and a success at an older head cannot make
        // the current one look reviewed.
        let mut review = review;
        // Shown whole, and saved by the next change.
        let results = self.read_notes(&dir, "comments.json").results;
        recover(&results, &mut review, &mut runs);
        if let Some(latest) = runs.iter().rev().find(|r| r.kind == ReviewRunKind::Review) {
            review.head_oid = latest.head_oid.clone();
            review.base_oid = latest.base_oid.clone();
            review.merge_base_oid = latest.merge_base_oid.clone();
        }
        let phase = derive_phase(&review, &runs, &comments, None);
        Ok(ReviewDetail {
            review,
            runs,
            comments,
            conversation,
            instructions,
            viewed,
            phase,
        })
    }

    /// Changes the agent, focus, or Context. Never the branch or base (decision D16).
    pub fn update_review_settings(
        &self,
        id: &str,
        settings: ReviewSettings,
    ) -> Result<(), GitCraftError> {
        check_text("context", &settings.context_text, MAX_TEXT_BYTES)?;
        self.mutate(id, |_, _, review| {
            review.settings = settings;
            Ok(())
        })
    }

    pub fn set_review_state(&self, id: &str, state: ReviewState) -> Result<(), GitCraftError> {
        self.mutate(id, |_, _, review| {
            review.state = state;
            Ok(())
        })
    }

    /// Updates saved local reviews whose `branch` matches `old_branch` to `new_branch` so
    /// sidebar badges, touched-comment detection, and Send to Terminal stay in sync after
    /// `git branch -m`.
    pub fn rename_local_branch(
        &self,
        old_branch: &str,
        new_branch: &str,
    ) -> Result<(), GitCraftError> {
        for summary in self.list_reviews()? {
            if summary.branch == old_branch {
                self.mutate(&summary.id, |_, _, review| {
                    if review.branch_kind == ReviewBranchKind::Local && review.branch == old_branch
                    {
                        review.branch = new_branch.to_owned();
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    /// Finishes the current review with the user's decision. Open comments do not prevent
    /// approving.
    pub fn finish_review(
        &self,
        id: &str,
        decision: ReviewDecision,
        summary: &str,
    ) -> Result<FinishedReview, GitCraftError> {
        check_text("summary", summary, MAX_TEXT_BYTES)?;
        self.mutate(id, |store, dir, review| {
            let runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            let latest = latest_review(&runs)
                .ok_or_else(|| GitCraftError::message("There is no review to finish yet."))?;
            let finished = FinishedReview {
                run_id: latest.id.clone(),
                decision,
                summary: summary.trim().to_owned(),
                finished_at_ms: now_ms(),
            };
            review.finished.push(finished.clone());
            Ok(finished)
        })
    }

    /// Records the intent a run reported.
    pub fn set_intent(&self, id: &str, intent: Option<ReviewIntent>) -> Result<(), GitCraftError> {
        if let Some(intent) = &intent {
            check_text("intent", &intent.text, MAX_TEXT_BYTES)?;
        }
        self.mutate(id, |_, _, review| {
            review.intent = intent;
            Ok(())
        })
    }

    /// Asks for the review to be removed. The app confirms with the user first.
    pub fn delete_review(&self, id: &str) -> Result<(), GitCraftError> {
        let dir = self.review_dir(id)?;
        let _guard = self.lock()?;
        self.remove_review(id, &dir)
    }

    /// `delete_review`, refused while a run whose owner is alive is in progress. Its record is
    /// what says its worktree is in use. The check and the removal share the lock, so a run
    /// cannot start between them.
    pub fn delete_idle_review(
        &self,
        id: &str,
        alive: &dyn Fn(&str) -> bool,
    ) -> Result<(), GitCraftError> {
        let dir = self.review_dir(id)?;
        let _guard = self.lock()?;
        match fs::read(dir.join("runs.json")) {
            // Read loosely, so that a newer GitCraft's running run is seen. Records too
            // damaged to read say nothing, and must not keep a review from being removed.
            Ok(bytes) => {
                let runs: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
                let busy = runs["items"].as_array().into_iter().flatten().any(|run| {
                    matches!(run["state"].as_str(), Some("queued" | "running"))
                        && run["owner"].as_str().is_some_and(alive)
                });
                if busy {
                    return Err(GitCraftError::message(
                        "This review has a run in progress. Cancel it first.",
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(GitCraftError::from_display(err)),
        }
        self.remove_review(id, &dir)
    }

    /// For callers that hold the lock.
    fn remove_review(&self, id: &str, dir: &Path) -> Result<(), GitCraftError> {
        if !dir.exists() {
            return Err(GitCraftError::message("This review no longer exists."));
        }
        // Renamed first, so a crash while deleting never leaves a review that half opens.
        let doomed = self.reviews_dir().join(format!(".deleting-{id}"));
        fs::rename(dir, &doomed).map_err(GitCraftError::from_display)?;
        let _ = fs::remove_dir_all(&doomed);
        Ok(())
    }

    // ----- snapshots -----

    /// Saves the diff of another run: a new head, or the same head against a base that moved.
    /// Each is kept in its own file, so an earlier run's diff is never replaced.
    pub fn add_snapshot(&self, id: &str, snapshot: NewSnapshot) -> Result<(), GitCraftError> {
        self.mutate(id, |_, dir, review| {
            snapshot::write_snapshot(&dir.join("snapshots"), &snapshot.header, &snapshot.patch)?;
            let key = ReviewSnapshotKey {
                merge_base_oid: snapshot.header.merge_base_oid,
                head_oid: snapshot.header.head_oid,
            };
            if !review.snapshots.contains(&key) {
                review.snapshots.push(key);
            }
            Ok(())
        })
    }

    pub fn read_snapshot(
        &self,
        id: &str,
        merge_base_oid: &str,
        head_oid: &str,
    ) -> Result<(SnapshotHeader, String), GitCraftError> {
        let dir = self.review_dir(id)?;
        snapshot::read_snapshot(&dir.join("snapshots"), merge_base_oid, head_oid)
    }

    // ----- runs -----

    /// Adds a run. At most one run per review is queued or running (decision D10).
    pub fn record_run(&self, id: &str, mut run: ReviewRun) -> Result<ReviewRun, GitCraftError> {
        for oid in [&run.head_oid, &run.base_oid, &run.merge_base_oid] {
            if !is_oid(oid) {
                return Err(GitCraftError::message("The run's commit id is not valid."));
            }
        }
        self.mutate(id, |store, dir, review| {
            let mut runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            if run.state.is_active() && runs.iter().any(|r| r.state.is_active()) {
                return Err(GitCraftError::message(
                    "This review already has a run in progress.",
                ));
            }
            run.id = new_id()?;
            run.review_id = id.to_owned();
            if run.kind == ReviewRunKind::Review {
                review.head_oid = run.head_oid.clone();
                review.base_oid = run.base_oid.clone();
                review.merge_base_oid = run.merge_base_oid.clone();
            }
            runs.push(run.clone());
            store.write_list(dir, "runs.json", runs)?;
            Ok(run)
        })
    }

    /// Replaces a run's record. A run that has finished cannot be changed again. A review run
    /// cannot be marked succeeded here: only `apply_review_result` does that, with what the
    /// run found.
    pub fn update_run(&self, id: &str, run: ReviewRun) -> Result<(), GitCraftError> {
        self.mutate(id, |store, dir, review| {
            let runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            let saves_success = run.state == ReviewRunOutcome::Succeeded
                && runs.iter().any(|r| {
                    r.id == run.id && r.kind == ReviewRunKind::Review && r.state.is_active()
                });
            if saves_success {
                return Err(GitCraftError::message(
                    "A review run succeeds only when its result is saved.",
                ));
            }
            store.replace_run(dir, review, run)
        })
    }

    /// For callers inside `mutate`: replaces an active run's record.
    fn replace_run(
        &self,
        dir: &Path,
        review: &mut Review,
        run: ReviewRun,
    ) -> Result<(), GitCraftError> {
        let mut runs: Vec<ReviewRun> = self.read_list(dir, "runs.json")?;
        let slot = runs
            .iter_mut()
            .find(|r| r.id == run.id)
            .ok_or_else(|| GitCraftError::message("That run is not part of this review."))?;
        let incoming = ReviewRun {
            review_id: review.id.clone(),
            ..run
        };
        if !slot.state.is_active() {
            // A run that has ended is a record of what happened. Sending exactly the same
            // record again is harmless, such as a retry after a lost reply. Anything else
            // is refused, whatever its outcome says.
            return if *slot == incoming {
                Ok(())
            } else {
                Err(GitCraftError::message("That run has already finished."))
            };
        }
        if incoming.kind == ReviewRunKind::Review && incoming.state == ReviewRunOutcome::Succeeded {
            review.last_reviewed_at_ms = Some(incoming.finished_at_ms.unwrap_or_else(now_ms));
        }
        *slot = incoming;
        self.write_list(dir, "runs.json", runs)
    }

    /// Stores a review run that succeeded: what it said about the comments in `sent`, its new
    /// findings, and the run's record. Applying the same run again changes nothing.
    pub fn apply_review_result(
        &self,
        id: &str,
        run: ReviewRun,
        parsed: ParsedReview,
        sent: &[String],
    ) -> Result<ReviewRun, GitCraftError> {
        if run.kind != ReviewRunKind::Review || run.state != ReviewRunOutcome::Succeeded {
            return Err(GitCraftError::message(
                "Only a review run that succeeded has a result to save.",
            ));
        }
        self.mutate(id, |store, dir, review| {
            let runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            let stored = runs
                .into_iter()
                .find(|r| r.id == run.id)
                .ok_or_else(|| GitCraftError::message("That run is not part of this review."))?;
            if !stored.state.is_active() {
                let applied = store.read_notes(dir, "comments.json").applied;
                return if applied.contains(&stored.id) {
                    Ok(stored)
                } else {
                    Err(GitCraftError::message("That run has already finished."))
                };
            }
            if stored.kind != ReviewRunKind::Review {
                return Err(GitCraftError::message("That run was not a review."));
            }
            // The commits and the start are the ones recorded when the run began.
            let run = ReviewRun {
                review_id: id.to_owned(),
                kind: stored.kind,
                head_oid: stored.head_oid,
                base_oid: stored.base_oid,
                merge_base_oid: stored.merge_base_oid,
                started_at_ms: stored.started_at_ms,
                ..run
            };
            let done = store.apply_to_comments(dir, &run, &parsed, sent)?;
            review.intent = parsed.intent.clone();
            store.replace_run(dir, review, done.clone())?;
            Ok(done)
        })
    }

    /// The first write of `apply_review_result`: the comments, the run's finished record, and
    /// a note that the run is applied, all in one file. If the app stops before the other files
    /// are saved, `recover` completes them from this, and nothing is added twice. For callers
    /// inside `mutate`.
    fn apply_to_comments(
        &self,
        dir: &Path,
        run: &ReviewRun,
        parsed: &ParsedReview,
        sent: &[String],
    ) -> Result<ReviewRun, GitCraftError> {
        let mut comments: Vec<ReviewComment> = self.read_list(dir, "comments.json")?;
        let mut notes = self.read_notes(dir, "comments.json");
        if let Some(saved) = notes.results.iter().find(|r| r.run.id == run.id) {
            return Ok(saved.run.clone());
        }
        let now = now_ms();
        let mut counts = ReviewCounts::default();
        for check in parsed
            .checks
            .iter()
            .filter(|c| sent.contains(&c.comment_id))
        {
            // The user may have removed their comment while the agent was working.
            let Some(comment) = comments.iter_mut().find(|c| c.id == check.comment_id) else {
                continue;
            };
            comment.checks.push(ReviewCommentCheck {
                run_id: run.id.clone(),
                head_oid: run.head_oid.clone(),
                report: check.report,
                anchor: check.anchor.clone(),
                reason: check.reason.clone(),
            });
            // A choice the user made after the run began stands.
            let reopened_since = comment
                .reopened_at_ms
                .is_some_and(|at| at > run.started_at_ms.unwrap_or(0));
            if check.report == ReviewReport::Fixed
                && comment.status == ReviewCommentStatus::Open
                && !reopened_since
            {
                comment.status = ReviewCommentStatus::Resolved;
                comment.resolved_by = Some(ReviewResolver::Agent);
                counts.fixed += 1;
            } else if comment.status == ReviewCommentStatus::Open {
                counts.still_open += 1;
            }
            comment.updated_at_ms = now;
        }
        for finding in parsed.findings.iter().cloned() {
            let mut comment = finding.into_comment(&run.id, &run.head_oid);
            validate_comment(&comment)?;
            comment.id = new_id()?;
            comment.review_id = run.review_id.clone();
            comment.created_at_ms = now;
            comment.updated_at_ms = now;
            comments.push(comment);
            counts.new += 1;
        }
        let done = ReviewRun {
            finished_at_ms: run.finished_at_ms.or(Some(now)),
            counts: Some(counts),
            summary: Some(parsed.summary.clone()),
            suggested_verdict: parsed.suggested_verdict.clone(),
            dropped_items: parsed.dropped_items.saturating_add(parsed.dropped_for_cap),
            ..run.clone()
        };
        notes.applied.push(run.id.clone());
        notes.results.push(AppliedResult {
            run: done.clone(),
            intent: parsed.intent.clone(),
        });
        self.write_list_noted(dir, "comments.json", comments, notes)?;
        Ok(done)
    }

    /// Fails the active runs whose owner is not alive. A run whose result or reply was saved
    /// is not one of them: it is completed from what was saved. Returns how many were failed.
    pub fn fail_abandoned_runs(
        &self,
        id: &str,
        alive: &dyn Fn(&str) -> bool,
    ) -> Result<u32, GitCraftError> {
        let dir = self.review_dir(id)?;
        let runs: Vec<ReviewRun> = self.read_list_with(&dir, "runs.json", false)?;
        // Looked at first, so that opening a review does not count as changing it.
        if !runs.iter().any(|r| r.state.is_active()) {
            return Ok(0);
        }
        self.mutate(id, |store, dir, _| {
            let mut runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            let mut failed = 0;
            let mut changed = false;
            for run in runs.iter_mut().filter(|r| r.state.is_active()) {
                if run.owner.as_deref().is_some_and(alive) {
                    continue;
                }
                changed = true;
                if let Some(saved) = store.saved_outcome(dir, run)? {
                    *run = saved;
                    continue;
                }
                run.state = ReviewRunOutcome::Failed;
                run.error = Some("GitCraft quit while this review was running.".into());
                run.finished_at_ms = Some(now_ms());
                failed += 1;
            }
            if changed {
                store.write_list(dir, "runs.json", runs)?;
            }
            Ok(failed)
        })
    }

    /// Records an active run as cancelled, unless its result or reply was already saved, which
    /// then stands. Returns the record as it ended up.
    pub fn cancel_run(&self, id: &str, run_id: &str) -> Result<ReviewRun, GitCraftError> {
        self.mutate(id, |store, dir, _| {
            let mut runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            let run = runs
                .iter_mut()
                .find(|r| r.id == run_id)
                .ok_or_else(|| GitCraftError::message("That run is not part of this review."))?;
            if !run.state.is_active() {
                return Ok(run.clone());
            }
            *run = match store.saved_outcome(dir, run)? {
                Some(saved) => saved,
                None => ReviewRun {
                    state: ReviewRunOutcome::Cancelled,
                    finished_at_ms: Some(now_ms()),
                    ..run.clone()
                },
            };
            let ended = run.clone();
            store.write_list(dir, "runs.json", runs)?;
            Ok(ended)
        })
    }

    /// Records an active run from the result or reply already saved for it, if there is one,
    /// and returns it. Nothing changes when there is none.
    pub fn complete_saved_run(
        &self,
        id: &str,
        run_id: &str,
    ) -> Result<Option<ReviewRun>, GitCraftError> {
        self.mutate(id, |store, dir, _| {
            let mut runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            let Some(run) = runs
                .iter_mut()
                .find(|r| r.id == run_id && r.state.is_active())
            else {
                return Ok(None);
            };
            let Some(saved) = store.saved_outcome(dir, run)? else {
                return Ok(None);
            };
            *run = saved.clone();
            store.write_list(dir, "runs.json", runs)?;
            Ok(Some(saved))
        })
    }

    /// What an active run came to, if that was saved before its record could be. A file that
    /// cannot be read is an error: it must not be taken to hold nothing, or a run that
    /// succeeded would be ended for good as one that did not. For callers inside `mutate`.
    fn saved_outcome(
        &self,
        dir: &Path,
        run: &ReviewRun,
    ) -> Result<Option<ReviewRun>, GitCraftError> {
        match run.kind {
            // Not through `read_list`, which would move a file it cannot read out of the way.
            ReviewRunKind::Review => {
                match read_json::<ListFile<serde_json::Value>>(&dir.join("comments.json")) {
                    Ok(list) => Ok(list
                        .results
                        .into_iter()
                        .map(|result| result.run)
                        .find(|saved| saved.id == run.id)),
                    Err(FileProblem::Missing) => Ok(None),
                    Err(problem) => Err(problem.into_error("comments.json")),
                }
            }
            ReviewRunKind::FollowUp => Ok(has_answer(&self.read_conversation(dir)?, &run.id).then(
                || ReviewRun {
                    state: ReviewRunOutcome::Succeeded,
                    finished_at_ms: Some(now_ms()),
                    ..run.clone()
                },
            )),
        }
    }

    /// The runs of a review, from its runs file alone, so that they can be told even when the
    /// rest of the review cannot be opened. A runs file that cannot be read is an error, and
    /// is left where it is.
    pub fn runs_file(&self, id: &str) -> Result<Vec<ReviewRun>, GitCraftError> {
        let path = self.review_dir(id)?.join("runs.json");
        match read_json::<ListFile<ReviewRun>>(&path) {
            Ok(list) => Ok(list.items),
            Err(FileProblem::Missing) => Ok(Vec::new()),
            Err(problem) => Err(problem.into_error("runs.json")),
        }
    }

    /// Stores a follow-up that succeeded: its proposals, that the message it answers was
    /// delivered, and the reply in that message's thread. It changes no comment. Applying the
    /// same run again adds only what is missing. If the comment was removed, nothing is added
    /// and the run is recorded, and returned, as failed.
    pub fn apply_follow_up(
        &self,
        id: &str,
        run: ReviewRun,
        parsed: ParsedFollowUp,
        message_id: &str,
    ) -> Result<ReviewRun, GitCraftError> {
        if run.kind != ReviewRunKind::FollowUp || run.state != ReviewRunOutcome::Succeeded {
            return Err(GitCraftError::message(
                "Only a follow-up that succeeded has a reply to save.",
            ));
        }
        check_text("answer", &parsed.answer, MAX_TEXT_BYTES)?;
        self.mutate(id, |store, dir, review| {
            let runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            let stored = runs
                .into_iter()
                .find(|r| r.id == run.id && r.kind == ReviewRunKind::FollowUp)
                .ok_or_else(|| {
                    GitCraftError::message("That follow-up is not part of this review.")
                })?;
            let conversation = store.read_conversation(dir)?;
            let answered = has_answer(&conversation, &run.id);
            if !stored.state.is_active() {
                return if answered {
                    Ok(stored)
                } else {
                    Err(GitCraftError::message("That run has already finished."))
                };
            }
            let question = conversation
                .messages
                .iter()
                .find(|m| m.id == message_id)
                .ok_or_else(|| GitCraftError::message("That message no longer exists."))?;
            if !answered {
                // Checked under the lock: the user may have removed the comment meanwhile.
                // A reply saved before that stays as it is.
                let about = question
                    .pointer
                    .as_ref()
                    .and_then(|p| p.comment_id.as_ref());
                let comments: Vec<ReviewComment> = store.read_list(dir, "comments.json")?;
                if !comments.iter().any(|c| Some(&c.id) == about) {
                    let ended = ReviewRun {
                        state: ReviewRunOutcome::Failed,
                        error: Some("The comment this reply was about no longer exists.".into()),
                        review_id: id.to_owned(),
                        ..run
                    };
                    store.replace_run(dir, review, ended.clone())?;
                    return Ok(ended);
                }
                let mut entries = Vec::new();
                for proposal in &parsed.proposals {
                    let mut proposal = proposal.clone().into_proposal(&run.id);
                    // Left from an attempt that stopped before the reply was written.
                    let saved = conversation.proposals.iter().any(|p| {
                        p.run_id == proposal.run_id
                            && p.kind == proposal.kind
                            && p.target_comment_id == proposal.target_comment_id
                            && p.new_title == proposal.new_title
                            && p.new_rationale == proposal.new_rationale
                            && p.new_severity == proposal.new_severity
                    });
                    if !saved {
                        proposal.id = new_id()?;
                        proposal.review_id = id.to_owned();
                        entries.push(ConversationEntry::Proposal(Box::new(proposal)));
                    }
                }
                if question.state != ReviewMessageState::Delivered {
                    entries.push(ConversationEntry::MessageDelivered {
                        message_id: message_id.to_owned(),
                    });
                }
                // Last, so that its presence says the rest was written.
                entries.push(ConversationEntry::Message(ReviewMessage {
                    id: new_id()?,
                    review_id: id.to_owned(),
                    role: ReviewMessageRole::Agent,
                    kind: ReviewMessageKind::Answer,
                    text: parsed.answer.clone(),
                    pointer: question.pointer.clone(),
                    state: ReviewMessageState::Sent,
                    run_id: Some(run.id.clone()),
                    created_at_ms: now_ms(),
                }));
                store.append_entries(dir, &entries)?;
            }
            let done = ReviewRun {
                review_id: id.to_owned(),
                head_oid: stored.head_oid,
                base_oid: stored.base_oid,
                merge_base_oid: stored.merge_base_oid,
                started_at_ms: stored.started_at_ms,
                dropped_items: parsed.dropped_items,
                ..run
            };
            store.replace_run(dir, review, done.clone())?;
            Ok(done)
        })
    }

    // ----- comments -----

    /// Adds a comment. The store sets the id, the review, and the times.
    pub fn add_comment(
        &self,
        id: &str,
        mut comment: ReviewComment,
    ) -> Result<ReviewComment, GitCraftError> {
        validate_comment(&comment)?;
        self.mutate(id, |store, dir, _| {
            if let Some(run_id) = &comment.run_id {
                let runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
                if !runs.iter().any(|r| &r.id == run_id) {
                    return Err(GitCraftError::message(
                        "That run is not part of this review.",
                    ));
                }
            }
            let mut comments: Vec<ReviewComment> = store.read_list(dir, "comments.json")?;
            let now = now_ms();
            comment.id = new_id()?;
            comment.review_id = id.to_owned();
            comment.created_at_ms = now;
            comment.updated_at_ms = now;
            comments.push(comment.clone());
            store.write_list(dir, "comments.json", comments)?;
            Ok(comment)
        })
    }

    pub fn update_comment(
        &self,
        id: &str,
        comment_id: &str,
        patch: ReviewCommentPatch,
    ) -> Result<ReviewComment, GitCraftError> {
        if let Some(title) = &patch.title {
            check_text("title", title, MAX_TITLE_BYTES)?;
        }
        if let Some(text) = &patch.rationale {
            check_text("explanation", text, MAX_TEXT_BYTES)?;
        }
        self.mutate(id, |store, dir, _| {
            let mut comments: Vec<ReviewComment> = store.read_list(dir, "comments.json")?;
            let comment = find_comment(&mut comments, comment_id)?;
            if comment.origin != ReviewCommentOrigin::Human {
                return Err(GitCraftError::message(
                    "Only your own comments can be edited. Reply to the reviewer's instead.",
                ));
            }
            apply_patch(comment, patch);
            comment.updated_at_ms = now_ms();
            let updated = comment.clone();
            store.write_list(dir, "comments.json", comments)?;
            Ok(updated)
        })
    }

    /// Resolves or reopens a comment. This is always the user's own action.
    pub fn set_comment_status(
        &self,
        id: &str,
        comment_id: &str,
        status: ReviewCommentStatus,
    ) -> Result<ReviewComment, GitCraftError> {
        self.mutate(id, |store, dir, _| {
            let mut comments: Vec<ReviewComment> = store.read_list(dir, "comments.json")?;
            let comment = find_comment(&mut comments, comment_id)?;
            if comment.status != status {
                let now = now_ms();
                comment.status = status;
                comment.resolved_by =
                    (status == ReviewCommentStatus::Resolved).then_some(ReviewResolver::User);
                if status == ReviewCommentStatus::Open {
                    comment.reopened_at_ms = Some(now);
                }
                comment.updated_at_ms = now;
            }
            let updated = comment.clone();
            store.write_list(dir, "comments.json", comments)?;
            Ok(updated)
        })
    }

    /// Removes a comment the user wrote. A finding from an agent is resolved, not removed.
    pub fn delete_human_comment(&self, id: &str, comment_id: &str) -> Result<(), GitCraftError> {
        self.mutate(id, |store, dir, _| {
            let mut comments: Vec<ReviewComment> = store.read_list(dir, "comments.json")?;
            let index = comments
                .iter()
                .position(|c| c.id == comment_id)
                .ok_or_else(|| GitCraftError::message("That comment no longer exists."))?;
            if comments[index].origin != ReviewCommentOrigin::Human {
                return Err(GitCraftError::message(
                    "Only your own comments can be removed. Resolve the reviewer's instead.",
                ));
            }
            comments.remove(index);
            store.write_list(dir, "comments.json", comments)
        })
    }

    // ----- viewed files -----

    /// Marks a file as viewed, or takes the mark away. There is one mark for each path. The
    /// caller counts it only while its hash is still the file's.
    pub fn set_viewed(
        &self,
        id: &str,
        file: ReviewViewedFile,
        viewed: bool,
    ) -> Result<(), GitCraftError> {
        if !is_plain_relative_path(&file.path) {
            return Err(GitCraftError::message("The file path is not valid."));
        }
        check_text("hash", &file.diff_hash, MAX_TITLE_BYTES)?;
        self.mutate(id, |store, dir, _| {
            let mut list: Vec<ReviewViewedFile> = store.read_list(dir, "viewed.json")?;
            list.retain(|v| v.path != file.path);
            if viewed {
                list.push(file);
            }
            store.write_list(dir, "viewed.json", list)
        })
    }

    // ----- standing instructions -----

    pub fn add_standing_instruction(
        &self,
        id: &str,
        text: &str,
    ) -> Result<ReviewInstruction, GitCraftError> {
        if text.trim().is_empty() {
            return Err(GitCraftError::message("The instruction is empty."));
        }
        check_text("instruction", text, MAX_TEXT_BYTES)?;
        self.mutate(id, |store, dir, _| {
            let mut list: Vec<ReviewInstruction> = store.read_list(dir, "instructions.json")?;
            let item = ReviewInstruction {
                id: new_id()?,
                review_id: id.to_owned(),
                text: text.to_owned(),
                created_at_ms: now_ms(),
            };
            list.push(item.clone());
            store.write_list(dir, "instructions.json", list)?;
            Ok(item)
        })
    }

    pub fn remove_standing_instruction(
        &self,
        id: &str,
        instruction_id: &str,
    ) -> Result<(), GitCraftError> {
        self.mutate(id, |store, dir, _| {
            let mut list: Vec<ReviewInstruction> = store.read_list(dir, "instructions.json")?;
            let before = list.len();
            list.retain(|i| i.id != instruction_id);
            if list.len() == before {
                return Err(GitCraftError::message("That instruction no longer exists."));
            }
            store.write_list(dir, "instructions.json", list)
        })
    }

    // ----- conversation -----

    /// The version a conversation file's header line declares, or `None` if `line` is not a
    /// header. It is a header only if it is a JSON object whose own top-level key is the
    /// version, so a message that merely mentions the key in its text is an ordinary entry. A
    /// file with no header line is from before there was one, and is version 1.
    fn conversation_header_version(line: &str) -> Option<u32> {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        let version = value.as_object()?.get(CONVERSATION_VERSION_KEY)?.as_u64()?;
        Some(u32::try_from(version).unwrap_or(u32::MAX))
    }

    fn conversation_newer_error() -> GitCraftError {
        GitCraftError::message(
            "This conversation was made by a newer version of GitCraft, so it was left unchanged.",
        )
    }

    fn read_conversation(&self, dir: &Path) -> Result<ReviewConversation, GitCraftError> {
        let path = dir.join("conversation.jsonl");
        let text = match fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ReviewConversation::default())
            }
            Err(err) => return Err(GitCraftError::from_display(err)),
        };
        let mut conversation = ReviewConversation::default();
        let mut lines = text.lines().filter(|l| !l.trim().is_empty()).peekable();
        // The header line is not an entry. A newer one means the entries below may mean more
        // than this version can read, so none of them is read as if it were complete.
        if let Some(version) = lines
            .peek()
            .and_then(|first| Self::conversation_header_version(first))
        {
            if version > SCHEMA_VERSION {
                return Err(Self::conversation_newer_error());
            }
            lines.next();
        }
        for line in lines {
            match serde_json::from_str::<ConversationEntry>(line) {
                Ok(ConversationEntry::Message(m)) => conversation.messages.push(m),
                Ok(ConversationEntry::Proposal(p)) => conversation.proposals.push(*p),
                Ok(ConversationEntry::MessageDelivered { message_id }) => {
                    if let Some(m) = conversation
                        .messages
                        .iter_mut()
                        .find(|m| m.id == message_id)
                    {
                        m.state = ReviewMessageState::Delivered;
                    }
                }
                Ok(ConversationEntry::ProposalResolved {
                    proposal_id,
                    accepted,
                }) => {
                    if let Some(p) = conversation
                        .proposals
                        .iter_mut()
                        .find(|p| p.id == proposal_id)
                    {
                        p.state = if accepted {
                            ReviewProposalState::Accepted
                        } else {
                            ReviewProposalState::Rejected
                        };
                    }
                }
                // A line cut short by a crash, or one this version does not understand.
                Err(_) => conversation.dropped_lines += 1,
            }
        }
        Ok(conversation)
    }

    /// Adds one line. A line is one `write`, followed by a sync. If a crash left the last line
    /// without its newline, a newline goes first so the new entry is not glued onto it.
    fn append_entry(&self, dir: &Path, entry: &ConversationEntry) -> Result<(), GitCraftError> {
        self.append_entries(dir, std::slice::from_ref(entry))
    }

    /// Adds several lines as one `write`, in order.
    fn append_entries(
        &self,
        dir: &Path,
        entries: &[ConversationEntry],
    ) -> Result<(), GitCraftError> {
        let path = dir.join("conversation.jsonl");
        let mut line = String::new();
        for entry in entries {
            line.push_str(&serde_json::to_string(entry).map_err(GitCraftError::from_display)?);
            line.push('\n');
        }
        // Reads and writes both work on this handle, and every write goes to the end. Only the
        // last byte is looked at, so a long conversation does not cost a read of all of it
        // for each new entry.
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&path)
            .map_err(GitCraftError::from_display)?;
        let length = file.metadata().map_err(GitCraftError::from_display)?.len();
        if length == 0 {
            // A new file starts with its version, so a later GitCraft knows what it holds.
            line.insert_str(
                0,
                &format!("{{\"{CONVERSATION_VERSION_KEY}\":{SCHEMA_VERSION}}}\n"),
            );
        } else {
            // Refuse to add to a conversation a newer version wrote. Only its first line is
            // read.
            let mut start = vec![0u8; 4096];
            let count = file
                .seek(SeekFrom::Start(0))
                .and_then(|_| file.read(&mut start))
                .map_err(GitCraftError::from_display)?;
            let first = String::from_utf8_lossy(&start[..count]);
            let first = first.lines().next().unwrap_or("");
            if Self::conversation_header_version(first).is_some_and(|v| v > SCHEMA_VERSION) {
                return Err(Self::conversation_newer_error());
            }
            let mut last = [0u8; 1];
            let read = file
                .seek(SeekFrom::End(-1))
                .and_then(|_| file.read_exact(&mut last));
            if read.is_ok() && last[0] != b'\n' {
                line.insert(0, '\n');
            }
        }
        file.write_all(line.as_bytes())
            .and_then(|()| file.sync_data())
            .map_err(|e| GitCraftError::message(format!("Could not save the review: {e}")))
    }

    /// Adds a message to a comment's thread. The store sets the id, the review, and the time.
    /// Only a note from GitCraft itself belongs to no thread.
    pub fn append_message(
        &self,
        id: &str,
        mut message: ReviewMessage,
    ) -> Result<ReviewMessage, GitCraftError> {
        check_text("message", &message.text, MAX_TEXT_BYTES)?;
        if message.text.trim().is_empty() {
            return Err(GitCraftError::message("The message is empty."));
        }
        self.mutate(id, |store, dir, _| {
            if message.role != ReviewMessageRole::System {
                let comments: Vec<ReviewComment> = store.read_list(dir, "comments.json")?;
                let thread = message.pointer.as_ref().and_then(|p| p.comment_id.as_ref());
                if !thread.is_some_and(|id| comments.iter().any(|c| &c.id == id)) {
                    return Err(GitCraftError::message(
                        "A message belongs to a comment, and that comment was not found.",
                    ));
                }
            }
            message.id = new_id()?;
            message.review_id = id.to_owned();
            message.created_at_ms = now_ms();
            store.append_entry(dir, &ConversationEntry::Message(message.clone()))?;
            Ok(message)
        })
    }

    pub fn mark_message_delivered(&self, id: &str, message_id: &str) -> Result<(), GitCraftError> {
        self.mutate(id, |store, dir, _| {
            let conversation = store.read_conversation(dir)?;
            if !conversation.messages.iter().any(|m| m.id == message_id) {
                return Err(GitCraftError::message("That message no longer exists."));
            }
            store.append_entry(
                dir,
                &ConversationEntry::MessageDelivered {
                    message_id: message_id.to_owned(),
                },
            )
        })
    }

    /// Adds an agent's proposal. A proposal about a comment the user wrote is refused: the
    /// agent never changes those.
    pub fn append_proposal(
        &self,
        id: &str,
        mut proposal: ReviewProposal,
    ) -> Result<ReviewProposal, GitCraftError> {
        if let Some(text) = &proposal.new_rationale {
            check_text("explanation", text, MAX_TEXT_BYTES)?;
        }
        if let Some(text) = &proposal.new_title {
            check_text("title", text, MAX_TITLE_BYTES)?;
        }
        if proposal.target_comment_id.is_none() {
            return Err(GitCraftError::message("The proposal names no comment."));
        }
        self.mutate(id, |store, dir, _| {
            if let Some(target) = &proposal.target_comment_id {
                let comments: Vec<ReviewComment> = store.read_list(dir, "comments.json")?;
                let comment = comments
                    .iter()
                    .find(|c| &c.id == target)
                    .ok_or_else(|| GitCraftError::message("That comment no longer exists."))?;
                if comment.origin == ReviewCommentOrigin::Human {
                    return Err(GitCraftError::message(
                        "The reviewer cannot change a comment you wrote.",
                    ));
                }
            }
            let runs: Vec<ReviewRun> = store.read_list(dir, "runs.json")?;
            if !runs.iter().any(|r| r.id == proposal.run_id) {
                return Err(GitCraftError::message(
                    "That run is not part of this review.",
                ));
            }
            proposal.id = new_id()?;
            proposal.review_id = id.to_owned();
            proposal.state = ReviewProposalState::Pending;
            store.append_entry(
                dir,
                &ConversationEntry::Proposal(Box::new(proposal.clone())),
            )?;
            Ok(proposal)
        })
    }

    /// Accepts or rejects a pending proposal. Accepting applies it to the comments.
    pub fn resolve_proposal(
        &self,
        id: &str,
        proposal_id: &str,
        accept: bool,
    ) -> Result<(), GitCraftError> {
        self.mutate(id, |store, dir, _| {
            let conversation = store.read_conversation(dir)?;
            let proposal = conversation
                .proposals
                .iter()
                .find(|p| p.id == proposal_id)
                .ok_or_else(|| GitCraftError::message("That proposal no longer exists."))?
                .clone();
            if proposal.state != ReviewProposalState::Pending {
                return Err(GitCraftError::message(
                    "That proposal was already answered.",
                ));
            }
            // The change and the note that it was made go into one file write. If the app
            // stops before the answer below is saved, the proposal is still pending, and
            // answering it again finishes the job without making the change twice.
            let mut notes = store.read_notes(dir, "comments.json");
            let already_applied = notes.applied.contains(&proposal.id);
            if !accept && already_applied {
                return Err(GitCraftError::message(
                    "That proposal was already applied. Accept it to finish.",
                ));
            }
            if accept && !already_applied {
                let mut comments: Vec<ReviewComment> = store.read_list(dir, "comments.json")?;
                let now = now_ms();
                let target = proposal.target_comment_id.as_deref().unwrap_or_default();
                let comment = find_comment(&mut comments, target)?;
                if comment.origin == ReviewCommentOrigin::Human {
                    return Err(GitCraftError::message(
                        "The reviewer cannot change a comment you wrote.",
                    ));
                }
                if proposal.kind == ReviewProposalKind::Revise {
                    if let Some(t) = proposal.new_title.clone() {
                        comment.title = t;
                    }
                    if let Some(r) = proposal.new_rationale.clone() {
                        comment.rationale = r;
                    }
                    if let Some(s) = proposal.new_severity {
                        comment.severity = s;
                    }
                } else {
                    comment.status = ReviewCommentStatus::Resolved;
                    comment.resolved_by = Some(ReviewResolver::Agent);
                }
                comment.updated_at_ms = now;
                notes.applied.push(proposal.id.clone());
                store.write_list_noted(dir, "comments.json", comments, notes)?;
            }
            store.append_entry(
                dir,
                &ConversationEntry::ProposalResolved {
                    proposal_id: proposal_id.to_owned(),
                    accepted: accept,
                },
            )
        })
    }
}

/// Whether the reply of follow-up `run_id` is saved.
fn has_answer(conversation: &ReviewConversation, run_id: &str) -> bool {
    conversation
        .messages
        .iter()
        .any(|m| m.role == ReviewMessageRole::Agent && m.run_id.as_deref() == Some(run_id))
}

fn validate_comment(comment: &ReviewComment) -> Result<(), GitCraftError> {
    if !is_oid(&comment.commit_oid) {
        return Err(GitCraftError::message(
            "The comment's commit id is not valid.",
        ));
    }
    if !is_plain_relative_path(&comment.path) {
        return Err(GitCraftError::message(
            "The comment's file path is not valid.",
        ));
    }
    if comment.line_start > comment.line_end {
        return Err(GitCraftError::message(
            "The comment's line range is not valid.",
        ));
    }
    if (comment.line_start == 0) != (comment.line_end == 0) {
        return Err(GitCraftError::message(
            "A comment on a whole file has both lines set to 0.",
        ));
    }
    match (comment.origin, &comment.run_id) {
        (ReviewCommentOrigin::Human, Some(_)) => {
            return Err(GitCraftError::message(
                "A comment you wrote belongs to no run.",
            ))
        }
        (ReviewCommentOrigin::Agent, None) => {
            return Err(GitCraftError::message(
                "The reviewer's comment needs its run.",
            ))
        }
        _ => {}
    }
    check_text("title", &comment.title, MAX_TITLE_BYTES)?;
    check_text("category", &comment.category, MAX_TITLE_BYTES)?;
    check_text("explanation", &comment.rationale, MAX_TEXT_BYTES)?;
    if let Some(patch) = &comment.suggested_patch {
        check_text("comment", patch, MAX_TEXT_BYTES)?;
    }
    if comment
        .confidence
        .is_some_and(|c| !(0.0..=1.0).contains(&c))
    {
        return Err(GitCraftError::message(
            "The confidence must be between 0 and 1.",
        ));
    }
    Ok(())
}

fn find_comment<'a>(
    comments: &'a mut [ReviewComment],
    comment_id: &str,
) -> Result<&'a mut ReviewComment, GitCraftError> {
    comments
        .iter_mut()
        .find(|c| c.id == comment_id)
        .ok_or_else(|| GitCraftError::message("That comment no longer exists."))
}

fn apply_patch(comment: &mut ReviewComment, patch: ReviewCommentPatch) {
    if let Some(title) = patch.title {
        comment.title = title;
    }
    if let Some(rationale) = patch.rationale {
        comment.rationale = rationale;
    }
    if let Some(severity) = patch.severity {
        comment.severity = severity;
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
