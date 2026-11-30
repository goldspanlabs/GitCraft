//! What a review needs to know before it starts (section 6 of `docs/agent-phase2-spec.md`):
//! which base to review against, how big the change is, and the bundle of text the agent is
//! given.
//!
//! Everything here reads the repository and changes nothing. The bundle leans towards leaving
//! things out, because what is in it goes to the user's agent and from there to its provider.
//! It reads files and guidance from the commit being reviewed, never from the checkout.

use std::collections::HashSet;

use super::{
    focus::{focus_map, FocusEntry, FocusInput},
    model::FocusToggles,
};
use crate::{
    commit_message::{
        exclusion_reason, first_chars, generated_by_attribute, parse_numstat, DiffSource,
        StagedFile,
    },
    compare, git_cli,
    review::snapshot::is_oid,
    GitCraftError, RepoSession,
};

// The limits in section 6 of the spec.
pub const MAX_PATCH_BYTES: usize = 400 * 1024;
pub const MAX_FILE_PATCH_BYTES: usize = 100 * 1024;
pub const MAX_COMMITS_SHOWN: usize = 100;
pub const MAX_COMMIT_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_GUIDANCE_BYTES: usize = 32 * 1024;
pub const MAX_CONTEXT_TEXT_BYTES: usize = 24 * 1024;
pub const MAX_STANDING_BYTES: usize = 8 * 1024;
const MAX_COMMIT_BODY_CHARS: usize = 1000;
const MAX_REFERENCES: usize = 20;
const MAX_FOCUS_LINES: usize = 40;

/// A diff over either of these sizes shows a warning in the start sheet.
pub const WARN_FILES: u32 = 40;
pub const WARN_PATCH_BYTES: usize = 200 * 1024;
/// A diff over either of these asks for confirmation before it starts.
pub const CONFIRM_FILES: u32 = 150;
pub const CONFIRM_PATCH_BYTES: usize = 1024 * 1024;

const GUIDANCE_FILES: [&str; 4] = ["AGENTS.md", "CLAUDE.md", "CONTRIBUTING.md", "CONTRIBUTING"];

// ---------------------------------------------------------------------------------------
// Refs

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefKind {
    Local,
    Remote,
    Tag,
}

/// A branch or tag by its short name and kind. The kind keeps `v1` the tag apart from `v1` the
/// branch.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RefChoice {
    pub name: String,
    pub kind: RefKind,
}

impl RefChoice {
    pub fn full(&self) -> String {
        let prefix = match self.kind {
            RefKind::Local => "refs/heads/",
            RefKind::Remote => "refs/remotes/",
            RefKind::Tag => "refs/tags/",
        };
        format!("{prefix}{}", self.name)
    }

    /// From a full ref name. Returns `None` for anything that is not a branch or tag.
    pub fn from_full(full: &str) -> Option<Self> {
        for (prefix, kind) in [
            ("refs/heads/", RefKind::Local),
            ("refs/remotes/", RefKind::Remote),
            ("refs/tags/", RefKind::Tag),
        ] {
            if let Some(name) = full.strip_prefix(prefix) {
                return (!name.is_empty()).then(|| Self {
                    name: name.to_owned(),
                    kind,
                });
            }
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseCandidate {
    pub choice: RefChoice,
    /// Why this base cannot be chosen, if it cannot.
    pub disabled_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanProblem {
    /// The branch and base share no history.
    UnrelatedHistory,
    /// The branch has no commits beyond the base.
    NoCommits,
    /// There are commits, but they add up to no change.
    NoChanges,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeLevel {
    Normal,
    /// Show a warning.
    Large,
    /// Ask before starting.
    VeryLarge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewPlan {
    pub head_oid: String,
    pub base_oid: String,
    /// Empty when the histories are unrelated.
    pub merge_base_oid: String,
    pub commit_count: u32,
    pub files_changed: u32,
    pub additions: u32,
    pub deletions: u32,
    /// The size of the whole patch, counted up to a little over the confirmation limit.
    pub patch_bytes: u64,
    pub size_level: SizeLevel,
    pub problem: Option<PlanProblem>,
}

pub fn size_level(files: u32, patch_bytes: usize) -> SizeLevel {
    if files > CONFIRM_FILES || patch_bytes > CONFIRM_PATCH_BYTES {
        SizeLevel::VeryLarge
    } else if files > WARN_FILES || patch_bytes > WARN_PATCH_BYTES {
        SizeLevel::Large
    } else {
        SizeLevel::Normal
    }
}

// ---------------------------------------------------------------------------------------
// The bundle

pub struct ContextRequest {
    pub branch: RefChoice,
    pub base: RefChoice,
    pub context_text: String,
    pub focus: FocusToggles,
    pub standing_instructions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextFile {
    pub path: String,
    /// `A` added, `M` modified, `D` deleted, `T` type changed.
    pub status: char,
    pub added: u32,
    pub deleted: u32,
    pub included: bool,
    pub excluded_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextCommit {
    pub short_oid: String,
    pub subject: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuidanceFile {
    pub name: String,
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewContext {
    pub branch: RefChoice,
    pub base: RefChoice,
    pub head_oid: String,
    pub base_oid: String,
    pub merge_base_oid: String,
    pub commit_count: u32,
    pub files: Vec<ContextFile>,
    pub additions: u32,
    pub deletions: u32,
    /// The patch of the files that were included, cut to the size limit.
    pub patch: String,
    /// Some files were left out because of the size limit.
    pub patch_truncated: bool,
    pub commits: Vec<ContextCommit>,
    /// Commits left out of the list, from the middle of a long branch or by the size limit.
    pub commits_omitted: u32,
    pub guidance: Vec<GuidanceFile>,
    pub context_text: String,
    pub context_truncated: bool,
    pub standing_instructions: Vec<String>,
    pub standing_truncated: bool,
    pub focus: FocusToggles,
    pub focus_map: Vec<FocusEntry>,
    /// Ticket keys, issue numbers, and links found in the branch name, the commit messages, and
    /// the Context. Suggestions only. Nothing is fetched.
    pub detected_references: Vec<String>,
}

/// One piece of text the agent is given, and what it is called in the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataBlock {
    pub kind: &'static str,
    pub label: String,
    pub text: String,
}

/// What the "What will be sent" view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextPreview {
    pub included_files: Vec<String>,
    pub excluded_files: Vec<(String, String)>,
    pub patch_truncated: bool,
    pub context_truncated: bool,
    pub commits_omitted: u32,
    pub detected_references: Vec<String>,
    /// Each block with its size in bytes, exactly as the prompt will carry it.
    pub blocks: Vec<(String, usize)>,
    pub total_bytes: usize,
}

impl ReviewContext {
    /// The blocks the prompt carries, in order. The prompt and the preview both use this, so
    /// what is shown is what is sent.
    pub fn data_blocks(&self) -> Vec<DataBlock> {
        let mut blocks = Vec::new();
        let mut meta = format!(
            "Branch under review: {}\nBase: {}\nHead commit: {}\nMerge base: {}\nCommits: {}\nFiles changed: {} (+{} -{})\n",
            self.branch.name,
            self.base.name,
            self.head_oid,
            self.merge_base_oid,
            self.commit_count,
            self.files.len(),
            self.additions,
            self.deletions,
        );
        let left_out: Vec<&ContextFile> = self.files.iter().filter(|f| !f.included).collect();
        if !left_out.is_empty() {
            meta.push_str("\nFiles not included in the diff below:\n");
            for file in left_out {
                meta.push_str(&format!(
                    "- {} ({})\n",
                    file.path,
                    file.excluded_reason.as_deref().unwrap_or("not included")
                ));
            }
        }
        blocks.push(DataBlock {
            kind: "meta",
            label: "Change summary".into(),
            text: meta,
        });
        if !self.focus_map.is_empty() {
            let mut text = String::new();
            for entry in self.focus_map.iter().take(MAX_FOCUS_LINES) {
                if entry.reasons.is_empty() {
                    text.push_str(&format!("- {}\n", entry.path));
                } else {
                    text.push_str(&format!(
                        "- {} ({})\n",
                        entry.path,
                        entry.reasons.join("; ")
                    ));
                }
            }
            blocks.push(DataBlock {
                kind: "focus",
                label: "Suggested reading order, riskiest first".into(),
                text,
            });
        }
        if !self.commits.is_empty() {
            let mut text = String::new();
            for commit in &self.commits {
                text.push_str(&format!("{} {}\n", commit.short_oid, commit.subject));
                if !commit.body.is_empty() {
                    for line in commit.body.lines() {
                        text.push_str(&format!("    {line}\n"));
                    }
                }
            }
            if self.commits_omitted > 0 {
                text.push_str(&format!(
                    "({} more commits not shown)\n",
                    self.commits_omitted
                ));
            }
            blocks.push(DataBlock {
                kind: "commits",
                label: "Commit messages, oldest first".into(),
                text,
            });
        }
        blocks.push(DataBlock {
            kind: "diff",
            label: "Diff from the merge base to the head".into(),
            text: self.patch.clone(),
        });
        for file in &self.guidance {
            blocks.push(DataBlock {
                kind: "guidance",
                label: format!("Repository guidance: {}", file.name),
                text: file.text.clone(),
            });
        }
        if !self.context_text.trim().is_empty() {
            blocks.push(DataBlock {
                kind: "context",
                label: "Notes from the reviewer".into(),
                text: self.context_text.clone(),
            });
        }
        if !self.standing_instructions.is_empty() {
            blocks.push(DataBlock {
                kind: "instructions",
                label: "Standing instructions from the reviewer".into(),
                text: self
                    .standing_instructions
                    .iter()
                    .map(|i| format!("- {i}\n"))
                    .collect(),
            });
        }
        blocks
    }

    pub fn preview(&self) -> ContextPreview {
        let blocks: Vec<(String, usize)> = self
            .data_blocks()
            .into_iter()
            .map(|b| (b.label, b.text.len()))
            .collect();
        ContextPreview {
            included_files: self
                .files
                .iter()
                .filter(|f| f.included)
                .map(|f| f.path.clone())
                .collect(),
            excluded_files: self
                .files
                .iter()
                .filter(|f| !f.included)
                .map(|f| {
                    (
                        f.path.clone(),
                        f.excluded_reason.clone().unwrap_or_default(),
                    )
                })
                .collect(),
            patch_truncated: self.patch_truncated,
            context_truncated: self.context_truncated,
            commits_omitted: self.commits_omitted,
            detected_references: self.detected_references.clone(),
            total_bytes: blocks.iter().map(|(_, n)| n).sum(),
            blocks,
        }
    }
}

// ---------------------------------------------------------------------------------------
// Pure helpers

/// The first `max_bytes` bytes of `text`, cut at a character boundary. Says whether it cut.
pub fn truncate_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

/// Ticket keys (`ABC-123`), issue numbers (`#456`), and links in the given texts, each once, in
/// the order found. Short all-capital prefixes that are really standards or algorithms
/// (`UTF-8`, `SHA-256`) are not ticket keys.
pub fn detect_references(texts: &[&str]) -> Vec<String> {
    const NOT_TICKETS: [&str; 14] = [
        "UTF", "SHA", "ISO", "AES", "RSA", "TLS", "SSL", "HTTP", "TCP", "UDP", "MD", "CRC", "PEM",
        "RFC",
    ];
    let mut found: Vec<String> = Vec::new();
    let mut add = |item: String| {
        if found.len() < MAX_REFERENCES && !found.contains(&item) {
            found.push(item);
        }
    };
    for text in texts {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let at_boundary =
                i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            // A link.
            if bytes[i..].starts_with(b"https://") || bytes[i..].starts_with(b"http://") {
                let end = text[i..]
                    .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`'))
                    .map_or(text.len(), |n| i + n);
                let url = text[i..end].trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?']);
                add(url.to_owned());
                i = end.max(i + 1);
                continue;
            }
            // An issue number.
            if bytes[i] == b'#' && at_boundary_or_space(bytes, i) {
                let digits = bytes[i + 1..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                if (1..=7).contains(&digits) {
                    add(text[i..i + 1 + digits].to_owned());
                    i += 1 + digits;
                    continue;
                }
            }
            // A ticket key: capitals, a dash, digits.
            if at_boundary && bytes[i].is_ascii_uppercase() {
                let letters = bytes[i..]
                    .iter()
                    .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                    .count();
                let after = i + letters;
                let digits = bytes.get(after + 1..).map_or(0, |rest| {
                    rest.iter().take_while(|b| b.is_ascii_digit()).count()
                });
                let prefix = &text[i..after];
                let starts_with_letter = prefix.as_bytes()[0].is_ascii_uppercase();
                let ends_cleanly = bytes
                    .get(after + 1 + digits)
                    .is_none_or(|b| !b.is_ascii_alphanumeric());
                if letters >= 2
                    && starts_with_letter
                    && bytes.get(after) == Some(&b'-')
                    && (1..=7).contains(&digits)
                    && ends_cleanly
                    && !NOT_TICKETS.contains(&prefix)
                {
                    add(text[i..after + 1 + digits].to_owned());
                    i = after + 1 + digits;
                    continue;
                }
                i += letters.max(1);
                continue;
            }
            i += 1;
        }
    }
    found
}

fn at_boundary_or_space(bytes: &[u8], i: usize) -> bool {
    i == 0 || !bytes[i - 1].is_ascii_alphanumeric()
}

/// Parses `git diff --name-status -z --no-renames`.
fn parse_name_status(raw: &str) -> Vec<(char, String)> {
    let mut fields = raw.split_terminator('\0');
    let mut out = Vec::new();
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        if let Some(letter) = status.chars().next() {
            out.push((letter, path.to_owned()));
        }
    }
    out
}

/// Reads `git log` output of the form `oid US subject US body RS`.
fn parse_log(raw: &str) -> Vec<ContextCommit> {
    raw.split('\u{1e}')
        .filter_map(|record| {
            let record = record.trim_start_matches('\n');
            let mut parts = record.splitn(3, '\u{1f}');
            let oid = parts.next()?.trim();
            let subject = parts.next()?.trim();
            let body = parts.next().unwrap_or("").trim();
            // A commit body can hold the record and field separators, so a piece of one can
            // look like a record. Only a full object id starts a real one.
            if !is_oid(oid) {
                return None;
            }
            Some(ContextCommit {
                short_oid: oid[..7].to_owned(),
                subject: subject.to_owned(),
                body: first_chars(body, MAX_COMMIT_BODY_CHARS).to_owned(),
            })
        })
        .collect()
}

/// Shortens a long branch's commit list to the size limits, keeping the oldest and the newest.
fn fit_commits(commits: Vec<ContextCommit>, total: u32) -> (Vec<ContextCommit>, u32) {
    let size = |c: &ContextCommit| c.subject.len() + c.body.len() + 16;
    // Take one from the oldest end, then one from the newest, so the middle goes first.
    let (mut low, mut high) = (0, commits.len());
    let (mut bytes, mut take_low) = (0, true);
    let (mut head, mut tail): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
    let mut stuck = 0;
    while low < high && stuck < 2 {
        let index = if take_low { low } else { high - 1 };
        if bytes + size(&commits[index]) <= MAX_COMMIT_TEXT_BYTES {
            bytes += size(&commits[index]);
            if take_low {
                head.push(index);
                low += 1;
            } else {
                tail.push(index);
                high -= 1;
            }
            stuck = 0;
        } else {
            stuck += 1;
        }
        take_low = !take_low;
    }
    tail.reverse();
    let keep: Vec<usize> = head.into_iter().chain(tail).collect();
    let kept: Vec<ContextCommit> = keep.iter().map(|&i| commits[i].clone()).collect();
    let omitted = total.saturating_sub(kept.len() as u32);
    (kept, omitted)
}

// ---------------------------------------------------------------------------------------
// Reading the repository

impl RepoSession {
    fn resolve_choice(&self, choice: &RefChoice) -> Result<String, GitCraftError> {
        compare::resolve(&self.path, &choice.full())
    }

    /// Every branch and tag that could be a base, minus the branch itself, grouped as local
    /// branches, remote branches, then tags. One with nothing for the branch to add is
    /// listed too, with the reason it cannot be chosen.
    pub fn review_base_candidates(
        &self,
        branch: &RefChoice,
    ) -> Result<Vec<BaseCandidate>, GitCraftError> {
        if branch.kind == RefKind::Tag {
            return Err(GitCraftError::message("A tag cannot be reviewed."));
        }
        let head_oid = self.resolve_choice(branch)?;
        let own = branch.full();
        let listing = git_cli::run(
            &self.path,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ],
        )?;
        let containing = git_cli::run(
            &self.path,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "--contains",
                &head_oid,
                "refs/heads",
                "refs/remotes",
                "refs/tags",
            ],
        )?;
        let containing: HashSet<&str> = containing.lines().collect();
        let mut out: Vec<BaseCandidate> = listing
            .lines()
            .filter(|full| *full != own && !full.ends_with("/HEAD"))
            .filter_map(RefChoice::from_full)
            .map(|choice| {
                let disabled_reason = containing
                    .contains(choice.full().as_str())
                    .then(|| "No commits to review".to_owned());
                BaseCandidate {
                    choice,
                    disabled_reason,
                }
            })
            .collect();
        let rank = |kind: RefKind| match kind {
            RefKind::Local => 0,
            RefKind::Remote => 1,
            RefKind::Tag => 2,
        };
        out.sort_by(|a, b| {
            (rank(a.choice.kind), &a.choice.name).cmp(&(rank(b.choice.kind), &b.choice.name))
        });
        Ok(out)
    }

    /// The base to suggest: the branch's upstream, else the repository's default branch, and
    /// the first of those that leaves something to review. A branch's upstream is usually its
    /// own copy on the remote, which adds nothing, so that one is skipped.
    pub fn default_review_base(
        &self,
        branch: &RefChoice,
    ) -> Result<Option<RefChoice>, GitCraftError> {
        let mut candidates: Vec<RefChoice> = Vec::new();
        if branch.kind == RefKind::Local {
            let upstream = git_cli::run(
                &self.path,
                &["for-each-ref", "--format=%(upstream)", &branch.full()],
            )?;
            if let Some(choice) = RefChoice::from_full(upstream.trim()) {
                // Only a remote-tracking upstream can be the branch's own copy. A local
                // branch that tracks another local branch, such as `team/topic`, is a base.
                let own_copy = choice.kind == RefKind::Remote
                    && choice
                        .name
                        .split_once('/')
                        .is_some_and(|(_, rest)| rest == branch.name);
                if !own_copy {
                    candidates.push(choice);
                }
            }
        }
        if let Some(choice) = self
            .compare_default_branch()
            .as_deref()
            .and_then(RefChoice::from_full)
        {
            candidates.push(choice);
        }
        for candidate in candidates {
            if candidate.full() == branch.full() {
                continue;
            }
            if let Ok(plan) = self.plan_review(branch, &candidate) {
                if plan.problem.is_none() {
                    return Ok(Some(candidate));
                }
            }
        }
        Ok(None)
    }

    /// How big a review of `branch` against `base` would be, and whether it can be done.
    pub fn plan_review(
        &self,
        branch: &RefChoice,
        base: &RefChoice,
    ) -> Result<ReviewPlan, GitCraftError> {
        if branch.kind == RefKind::Tag {
            return Err(GitCraftError::message("A tag cannot be reviewed."));
        }
        let head_oid = self.resolve_choice(branch)?;
        let base_oid = self.resolve_choice(base)?;
        let mut plan = ReviewPlan {
            head_oid: head_oid.clone(),
            base_oid: base_oid.clone(),
            merge_base_oid: String::new(),
            commit_count: 0,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            patch_bytes: 0,
            size_level: SizeLevel::Normal,
            problem: None,
        };
        let Some(merge_base) = compare::merge_base(&self.path, &base_oid, &head_oid)? else {
            plan.problem = Some(PlanProblem::UnrelatedHistory);
            return Ok(plan);
        };
        plan.merge_base_oid = merge_base.clone();
        let count = git_cli::run(
            &self.path,
            &["rev-list", "--count", &format!("{merge_base}..{head_oid}")],
        )?;
        plan.commit_count = count.trim().parse().unwrap_or(0);
        let numstat = git_cli::run_bytes(
            &self.path,
            &[
                "diff",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-textconv",
                "--no-ext-diff",
                &merge_base,
                &head_oid,
                "--",
            ],
        )?;
        let (files, unreadable) = parse_numstat(&numstat);
        plan.files_changed = (files.len() + unreadable.len()) as u32;
        plan.additions = files
            .iter()
            .filter(|f| !f.binary)
            .map(|f| f.added)
            .sum::<u32>()
            + unreadable.iter().map(|(_, a, _)| a).sum::<u32>();
        plan.deletions = files
            .iter()
            .filter(|f| !f.binary)
            .map(|f| f.deleted)
            .sum::<u32>()
            + unreadable.iter().map(|(_, _, d)| d).sum::<u32>();
        if plan.commit_count == 0 {
            plan.problem = Some(PlanProblem::NoCommits);
            return Ok(plan);
        }
        if plan.files_changed == 0 {
            plan.problem = Some(PlanProblem::NoChanges);
            return Ok(plan);
        }
        // Count the patch only a little past the confirmation limit. Nothing larger matters.
        let (patch, _) = git_cli::run_capped(
            &self.path,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                &merge_base,
                &head_oid,
                "--",
            ],
            &[],
            CONFIRM_PATCH_BYTES + 1,
        )?;
        plan.patch_bytes = patch.len() as u64;
        plan.size_level = size_level(plan.files_changed, patch.len());
        Ok(plan)
    }

    /// Reads a file's text from the commit being reviewed, not from the checkout. Only the
    /// start is kept. `None` if the commit has no such file.
    fn read_blob_text(&self, commit: &str, path: &str, cap: usize) -> Option<(String, bool)> {
        let spec = format!("{commit}:{path}");
        let (bytes, truncated) = git_cli::run_capped(
            &self.path,
            &["cat-file", "blob", &spec],
            &[("GIT_LITERAL_PATHSPECS", "1".into())],
            cap,
        )
        .ok()?;
        Some((String::from_utf8_lossy(&bytes).into_owned(), truncated))
    }

    /// The number of lines in each of `paths` at `commit`, for checking that a comment's lines
    /// are real. A file too large to read, or not text, is left out of the answer, and a
    /// comment on it is then not checked against a length.
    pub fn line_counts_at(&self, commit: &str, paths: &[String]) -> Vec<(String, u32)> {
        const CAP: usize = 2 * 1024 * 1024;
        paths
            .iter()
            .take(300)
            .filter_map(|path| {
                let (text, truncated) = self.read_blob_text(commit, path, CAP)?;
                if truncated || text.contains('\0') {
                    return None;
                }
                let lines = text.lines().count() as u32;
                Some((path.clone(), lines))
            })
            .collect()
    }

    /// Builds the bundle the agent is given.
    pub fn build_review_context(
        &self,
        request: &ContextRequest,
    ) -> Result<ReviewContext, GitCraftError> {
        let plan = self.plan_review(&request.branch, &request.base)?;
        match plan.problem {
            Some(PlanProblem::UnrelatedHistory) => {
                return Err(GitCraftError::message(
                    "The branch and the base share no history.",
                ))
            }
            Some(PlanProblem::NoCommits) => {
                return Err(GitCraftError::message(
                    "The branch has no commits beyond the base.",
                ))
            }
            Some(PlanProblem::NoChanges) => {
                return Err(GitCraftError::message(
                    "The branch's commits make no change to the base.",
                ))
            }
            None => {}
        }
        let (mb, head) = (plan.merge_base_oid.as_str(), plan.head_oid.as_str());

        // Which files changed, and how.
        let numstat = git_cli::run_bytes(
            &self.path,
            &[
                "diff",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-textconv",
                "--no-ext-diff",
                mb,
                head,
                "--",
            ],
        )?;
        let (staged, unreadable) = parse_numstat(&numstat);
        let statuses = parse_name_status(&git_cli::run(
            &self.path,
            &[
                "diff",
                "--name-status",
                "-z",
                "--no-renames",
                "--no-textconv",
                "--no-ext-diff",
                mb,
                head,
                "--",
            ],
        )?);
        let status_of = |path: &str| {
            statuses
                .iter()
                .find(|(_, p)| p == path)
                .map_or('M', |(s, _)| *s)
        };

        let mut excluded: Vec<String> = unreadable
            .iter()
            .map(|(name, _, _)| format!("{name} (name is not readable text)"))
            .collect();
        let mut candidates: Vec<&StagedFile> = Vec::new();
        for file in &staged {
            match exclusion_reason(file) {
                Some(reason) => excluded.push(format!("{} ({reason})", file.path)),
                None => candidates.push(file),
            }
        }
        let source = DiffSource::Range { from: mb, to: head };
        let names: Vec<&str> = candidates.iter().map(|f| f.path.as_str()).collect();
        let generated = generated_by_attribute(&self.path, &source, &names);
        candidates.retain(|file| {
            if generated.contains(&file.path) {
                excluded.push(format!("{} (marked as generated)", file.path));
                false
            } else {
                true
            }
        });
        let (patch, patch_truncated) = self.fill_patch_budget(
            &source,
            &candidates,
            MAX_PATCH_BYTES,
            Some(MAX_FILE_PATCH_BYTES),
            &mut excluded,
        )?;

        let reason_for = |path: &str| -> Option<String> {
            let prefix = format!("{path} (");
            excluded.iter().find_map(|e| {
                e.strip_prefix(&prefix)?
                    .strip_suffix(')')
                    .map(str::to_owned)
            })
        };
        let mut files: Vec<ContextFile> = staged
            .iter()
            .map(|f| {
                let reason = reason_for(&f.path);
                ContextFile {
                    path: f.path.clone(),
                    status: status_of(&f.path),
                    added: f.added,
                    deleted: f.deleted,
                    included: reason.is_none(),
                    excluded_reason: reason,
                }
            })
            .collect();
        files.extend(unreadable.iter().map(|(name, added, deleted)| ContextFile {
            path: name.clone(),
            status: 'M',
            added: *added,
            deleted: *deleted,
            included: false,
            excluded_reason: Some("name is not readable text".into()),
        }));

        // The focus map reads each included file's own patch.
        let sections = crate::commit_message::split_sections(&patch);
        let focus_inputs: Vec<FocusInput<'_>> = files
            .iter()
            .map(|f| FocusInput {
                path: &f.path,
                status: f.status,
                added: f.added,
                deleted: f.deleted,
                patch: sections
                    .iter()
                    .find(|s| {
                        s.lines()
                            .next()
                            .is_some_and(|l| l.ends_with(&format!(" b/{}", f.path)))
                    })
                    .map(String::as_str),
            })
            .collect();
        let focus_map = focus_map(&focus_inputs);

        // Commit messages, oldest first. A long branch keeps its oldest and newest commits.
        let format = "--format=%H%x1f%s%x1f%b%x1e";
        let range = format!("{mb}..{head}");
        let total = plan.commit_count;
        let commits_all = {
            let (oldest, _) = git_cli::run_capped(
                &self.path,
                &["log", "--reverse", "-n", "100000", format, &range],
                &[],
                512 * 1024,
            )?;
            parse_log(&String::from_utf8_lossy(&oldest))
        };
        let commits_raw =
            if commits_all.len() > MAX_COMMITS_SHOWN || total as usize > MAX_COMMITS_SHOWN {
                let half = MAX_COMMITS_SHOWN / 2;
                let newest = git_cli::run(
                    &self.path,
                    &["log", "-n", &half.to_string(), format, &range],
                )?;
                let mut newest = parse_log(&newest);
                newest.reverse();
                let mut combined: Vec<ContextCommit> = commits_all.into_iter().take(half).collect();
                combined.extend(newest);
                combined
            } else {
                commits_all
            };
        let (commits, commits_omitted) = fit_commits(commits_raw, total);

        // Guidance, from the commit under review.
        let guidance: Vec<GuidanceFile> = GUIDANCE_FILES
            .iter()
            .filter_map(|name| {
                let (text, truncated) = self.read_blob_text(head, name, MAX_GUIDANCE_BYTES)?;
                let (text, cut) = truncate_bytes(text.trim(), MAX_GUIDANCE_BYTES);
                (!text.is_empty()).then(|| GuidanceFile {
                    name: (*name).to_owned(),
                    text,
                    truncated: truncated || cut,
                })
            })
            .collect();

        let (context_text, context_truncated) =
            truncate_bytes(&request.context_text, MAX_CONTEXT_TEXT_BYTES);
        let mut standing_bytes = 0;
        let mut standing_truncated = false;
        let standing_instructions: Vec<String> = request
            .standing_instructions
            .iter()
            .take_while(|item| {
                standing_bytes += item.len() + 3;
                let fits = standing_bytes <= MAX_STANDING_BYTES;
                standing_truncated |= !fits;
                fits
            })
            .cloned()
            .collect();

        let mut reference_sources: Vec<&str> = vec![&request.branch.name];
        for commit in &commits {
            reference_sources.push(&commit.subject);
            reference_sources.push(&commit.body);
        }
        reference_sources.push(&context_text);
        let detected_references = detect_references(&reference_sources);

        Ok(ReviewContext {
            branch: request.branch.clone(),
            base: request.base.clone(),
            head_oid: plan.head_oid,
            base_oid: plan.base_oid,
            merge_base_oid: plan.merge_base_oid,
            commit_count: plan.commit_count,
            additions: plan.additions,
            deletions: plan.deletions,
            files,
            patch,
            patch_truncated,
            commits,
            commits_omitted,
            guidance,
            context_text,
            context_truncated,
            standing_instructions,
            standing_truncated,
            focus: request.focus.clone(),
            focus_map,
            detected_references,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_round_trip_between_short_and_full_names() {
        for (full, name, kind) in [
            ("refs/heads/feature/x", "feature/x", RefKind::Local),
            ("refs/remotes/origin/main", "origin/main", RefKind::Remote),
            ("refs/tags/v1.2", "v1.2", RefKind::Tag),
        ] {
            let choice = RefChoice::from_full(full).unwrap();
            assert_eq!((choice.name.as_str(), choice.kind), (name, kind));
            assert_eq!(choice.full(), full);
        }
        assert_eq!(RefChoice::from_full("refs/stash"), None);
        assert_eq!(RefChoice::from_full("refs/heads/"), None);
    }

    #[test]
    fn the_size_level_follows_the_limits() {
        assert_eq!(size_level(40, 200 * 1024), SizeLevel::Normal);
        assert_eq!(size_level(41, 10), SizeLevel::Large);
        assert_eq!(size_level(1, 200 * 1024 + 1), SizeLevel::Large);
        assert_eq!(size_level(150, 10), SizeLevel::Large);
        assert_eq!(size_level(151, 10), SizeLevel::VeryLarge);
        assert_eq!(size_level(1, 1024 * 1024 + 1), SizeLevel::VeryLarge);
    }

    #[test]
    fn text_is_cut_at_a_character_boundary_and_the_cut_is_reported() {
        assert_eq!(truncate_bytes("abc", 3), ("abc".to_owned(), false));
        assert_eq!(truncate_bytes("abcd", 3), ("abc".to_owned(), true));
        // "é" is two bytes, so a cut at byte 1 must back up to 0.
        assert_eq!(truncate_bytes("éa", 1), (String::new(), true));
        assert_eq!(truncate_bytes("aéb", 2), ("a".to_owned(), true));
    }

    #[test]
    fn references_are_found_once_and_in_order() {
        let found = detect_references(&[
            "feature/ABC-123-faster-login",
            "Fixes #456 and see https://example.com/t/7?a=1, plus ABC-123 again.",
            "Also (https://example.com/doc).",
        ]);
        assert_eq!(
            found,
            vec![
                "ABC-123",
                "#456",
                "https://example.com/t/7?a=1",
                "https://example.com/doc",
            ]
        );
    }

    #[test]
    fn standards_and_words_are_not_taken_for_tickets() {
        for text in [
            "UTF-8 and SHA-256 and ISO-8601",
            "a-1 and A-1 and abc-123",
            "NOTE-12345678",
            "xABC-12",
            "ABC-12x",
            "issue#12",
        ] {
            assert_eq!(detect_references(&[text]), Vec::<String>::new(), "{text}");
        }
        assert_eq!(detect_references(&["JIRA2-77 done"]), vec!["JIRA2-77"]);
    }

    #[test]
    fn text_with_non_ascii_characters_never_panics_and_still_finds_references() {
        let found = detect_references(&[
            "Café über 日本語 ABC-5 émoji 🎉 #8 https://example.com/é?x=ü and more ✓",
            "é",
            "ÉÉ-12 and #é and 🎉#3",
        ]);
        assert_eq!(
            found,
            vec!["ABC-5", "#8", "https://example.com/é?x=ü", "#3"]
        );
    }

    #[test]
    fn references_stop_at_the_limit() {
        let text: String = (1..40).map(|n| format!("ABC-{n} ")).collect();
        assert_eq!(detect_references(&[&text]).len(), MAX_REFERENCES);
    }

    #[test]
    fn the_log_is_parsed_and_long_commit_text_is_cut_to_the_limit() {
        let raw = format!(
            "{a}\u{1f}Add login\u{1f}Body line\n\nmore\u{1e}\n{b}\u{1f}Fix it\u{1f}\u{1e}\n",
            a = "a".repeat(40),
            b = "b".repeat(40)
        );
        let commits = parse_log(&raw);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short_oid, "aaaaaaa");
        assert_eq!(commits[0].body, "Body line\n\nmore");
        assert_eq!(commits[1].body, "");

        let many: Vec<ContextCommit> = (0..400)
            .map(|n| ContextCommit {
                short_oid: "abcdef0".into(),
                subject: format!("Commit number {n}"),
                body: "x".repeat(200),
            })
            .collect();
        let (kept, omitted) = fit_commits(many, 400);
        assert!(kept.len() < 400 && !kept.is_empty());
        assert_eq!(kept.len() as u32 + omitted, 400);
    }

    #[test]
    fn a_commit_body_that_imitates_the_log_format_cannot_make_a_fake_commit_or_panic() {
        let real = "a".repeat(40);
        let raw = format!(
            "{real}\u{1f}Real commit\u{1f}Body\n\u{1e}éééé\u{1f}fake subject\u{1f}fake body\u{1e}\n\
             \u{1e}{}\u{1f}uppercase hex is not an id\u{1f}\u{1e}",
            "A".repeat(40)
        );
        let commits = parse_log(&raw);
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].subject, "Real commit");
        assert_eq!(commits[0].short_oid, "aaaaaaa");
    }

    fn commit(n: usize, body_len: usize) -> ContextCommit {
        ContextCommit {
            short_oid: "abcdef0".into(),
            subject: format!("Commit {n:03}"),
            body: "x".repeat(body_len),
        }
    }

    #[test]
    fn when_commit_text_is_too_long_the_middle_goes_first_and_both_ends_stay() {
        // 100 commits with 1,000-character bodies: far more than the limit.
        let commits: Vec<_> = (0..100).map(|n| commit(n, 1000)).collect();
        let (kept, omitted) = fit_commits(commits, 100);
        assert!(kept.len() < 100 && kept.len() >= 10);
        assert_eq!(kept.len() as u32 + omitted, 100);
        assert_eq!(kept.first().unwrap().subject, "Commit 000");
        assert_eq!(kept.last().unwrap().subject, "Commit 099");
        // The newest commits are kept as well as the oldest, in order, with a gap between.
        let numbers: Vec<usize> = kept
            .iter()
            .map(|c| c.subject[7..].parse().unwrap())
            .collect();
        assert!(numbers.windows(2).all(|w| w[0] < w[1]));
        let gap = numbers.windows(2).filter(|w| w[1] != w[0] + 1).count();
        assert_eq!(gap, 1);
        let size: usize = kept
            .iter()
            .map(|c| c.subject.len() + c.body.len() + 16)
            .sum();
        assert!(size <= MAX_COMMIT_TEXT_BYTES);
    }

    #[test]
    fn short_commit_lists_are_kept_whole_and_one_huge_commit_does_not_stop_the_rest() {
        let few: Vec<_> = (0..5).map(|n| commit(n, 10)).collect();
        let (kept, omitted) = fit_commits(few, 5);
        assert_eq!((kept.len(), omitted), (5, 0));

        let mut mixed: Vec<_> = (0..4).map(|n| commit(n, 10)).collect();
        mixed.insert(2, commit(99, 5000)); // never fits in the limit with its neighbours
        mixed[2].subject = "Huge".into();
        mixed[2].body = "y".repeat(MAX_COMMIT_TEXT_BYTES);
        let (kept, omitted) = fit_commits(mixed, 5);
        assert_eq!(kept.len(), 4);
        assert_eq!(omitted, 1);
        assert!(kept.iter().all(|c| c.subject != "Huge"));
    }

    #[test]
    fn name_status_output_is_read_back() {
        let parsed = parse_name_status("M\0src/a.rs\0A\0new file.txt\0D\0gone.rs\0");
        assert_eq!(
            parsed,
            vec![
                ('M', "src/a.rs".to_owned()),
                ('A', "new file.txt".to_owned()),
                ('D', "gone.rs".to_owned())
            ]
        );
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod git_tests;
