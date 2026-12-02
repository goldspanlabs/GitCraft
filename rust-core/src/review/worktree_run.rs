//! The worktree a review run reads, and the check afterwards that nothing was changed
//! (section 7 of `docs/agent-phase2-spec.md`).
//!
//! The agent's own sandbox is what stops it writing. The check here is the second line: it
//! notices a change and has the run's findings thrown away.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{self, BufRead, BufReader},
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

use crate::{commit_message::secret_reason, git_cli, GitCraftError, RepoSession};

/// The reason a review worktree is locked with, so pruning and clean-up leave it alone.
pub const LOCK_REASON: &str = "GitCraft review run";

/// Files and folders an agent would read as its own configuration, compared without case since
/// the macOS filesystem ignores it.
const AGENT_CONFIG: [&str; 6] = [
    ".claude",
    ".mcp.json",
    ".gemini",
    ".codex",
    ".agents",
    ".cursor",
];
/// `.env.*` files with these endings hold placeholders and are kept.
const ENV_PLACEHOLDERS: [&str; 3] = [".example", ".sample", ".template"];
/// How many changed paths one failure names.
const NAMED_PATHS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewTamperCheck {
    /// The worktree's folder or its `.git` file was replaced or removed.
    GitFile,
    Head,
    Index,
    Files,
    Refs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewTamperFailure {
    pub check: ReviewTamperCheck,
    /// What the user is told.
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub failures: Vec<ReviewTamperFailure>,
    /// Refs that differ from before the run, whoever changed them.
    pub changed_refs: Vec<String>,
}

impl Verdict {
    pub fn is_clean(&self) -> bool {
        self.failures.is_empty()
    }

    fn fail(&mut self, check: ReviewTamperCheck, detail: impl Into<String>) {
        self.failures.push(ReviewTamperFailure {
            check,
            detail: detail.into(),
        });
    }
}

/// What a file looked like. The change time cannot be set by a program, so a rewrite that
/// keeps the size and restores the modification time still shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileState {
    mode: u32,
    inode: u64,
    /// Size, modification time, and change time. Not recorded for folders, whose times move
    /// when something harmless such as `.DS_Store` appears in them.
    content: Option<(u64, i64, i64, i64, i64)>,
}

/// Ref name to the object and, for a symbolic ref, its target. Git's names are bytes, and two
/// that are not valid text would read alike once decoded.
type Refs = BTreeMap<Vec<u8>, Vec<u8>>;

#[derive(Debug)]
struct Baseline {
    git_file: Vec<u8>,
    head: Vec<u8>,
    index: Vec<u8>,
    files: BTreeMap<PathBuf, FileState>,
    refs: Refs,
}

/// A review worktree and what it looked like before the agent started.
#[derive(Debug)]
pub struct ReviewWorktree {
    run_id: String,
    path: PathBuf,
    removed: Vec<String>,
    baseline: Baseline,
}

impl ReviewWorktree {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The paths taken out before the run, for the run's start note.
    pub fn removed(&self) -> &[String] {
        &self.removed
    }
}

/// Environment for the agent of run `run_id`. Git writes the committer's name into a ref's log,
/// so a ref the agent moves carries the run's name, which tells it apart from what the user or
/// the app does meanwhile. An agent that clears its environment is not caught this way.
pub fn run_environment(run_id: &str) -> Vec<(String, String)> {
    let name = marker(run_id);
    let email = "review@gitcraft.invalid";
    [
        ("GIT_AUTHOR_NAME", name.as_str()),
        ("GIT_AUTHOR_EMAIL", email),
        ("GIT_COMMITTER_NAME", name.as_str()),
        ("GIT_COMMITTER_EMAIL", email),
        // Tags and other refs have no log unless Git is told to keep one. (Codex leaves out
        // variables with "KEY" in their names, which rules out `GIT_CONFIG_KEY_0`.)
        ("GIT_CONFIG_PARAMETERS", "'core.logAllRefUpdates=always'"),
    ]
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .to_vec()
}

fn marker(run_id: &str) -> String {
    format!("gitcraft-review-{run_id}")
}

fn is_run_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn is_full_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Runs Git so that nothing in a repository's settings starts a program: no hooks and no file
/// system monitor.
fn quiet_git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, GitCraftError> {
    let mut all = vec![
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ];
    all.extend_from_slice(args);
    // Bytes, since what is compared must not lose any.
    git_cli::run_bytes(dir, &all)
}

/// Settings that switch off every filter program `worktree` is configured with, as variables,
/// since a filter's name may hold characters that `-c` cannot carry. The reviewed branch says
/// which files a filter applies to, and a filter runs outside the agent's sandbox.
fn without_filters(worktree: &Path) -> Result<Vec<(String, OsString)>, GitCraftError> {
    let listed = quiet_git(worktree, &["config", "--list", "--name-only", "-z"])?;
    let names: BTreeSet<&[u8]> = listed
        .split(|&b| b == 0)
        .filter_map(|key| {
            let rest = key.strip_prefix(b"filter.")?;
            Some(&rest[..rest.iter().rposition(|&b| b == b'.')?])
        })
        .collect();
    let mut settings = Vec::new();
    for name in names {
        // An empty command is no command, and a filter that is not required may be absent.
        for (key, value) in [("smudge", ""), ("process", ""), ("required", "false")] {
            let mut full = b"filter.".to_vec();
            full.extend_from_slice(name);
            full.push(b'.');
            full.extend_from_slice(key.as_bytes());
            settings.push((OsString::from_vec(full), value));
        }
    }
    let mut variables = vec![(
        "GIT_CONFIG_COUNT".to_owned(),
        OsString::from(settings.len().to_string()),
    )];
    for (at, (key, value)) in settings.into_iter().enumerate() {
        variables.push((format!("GIT_CONFIG_KEY_{at}"), key));
        variables.push((format!("GIT_CONFIG_VALUE_{at}"), value.into()));
    }
    Ok(variables)
}

/// Writes every file of a worktree that was added without them, running no hook, file system
/// monitor, or filter. Files kept by Git LFS are left as their pointers.
fn check_out(worktree: &Path) -> Result<(), GitCraftError> {
    // Read inside the worktree, where settings that apply only to it are in force.
    let variables = without_filters(worktree)?;
    let variables: Vec<(&str, OsString)> = variables
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect();
    git_cli::mutate_with(
        worktree,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            // A new worktree takes over the sparse patterns of the checkout it is made from,
            // and the review needs every file. The user's settings are not changed.
            "-c",
            "core.sparseCheckout=false",
            "-c",
            "index.sparse=false",
            "reset",
            "--hard",
            "--quiet",
            "--no-recurse-submodules",
        ],
        &variables,
        Vec::new(),
    )
    .map(|_| ())
}

fn is_stripped(name: &str) -> bool {
    let name = name.to_lowercase();
    AGENT_CONFIG.contains(&name.as_str())
        || name == ".env"
        || (name.starts_with(".env.") && !ENV_PLACEHOLDERS.iter().any(|end| name.ends_with(end)))
}

/// Removes agent configuration and secret files from the checkout at `root`. A symbolic link is
/// removed or passed over, never followed.
fn strip(root: &Path, folder: &Path, removed: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        // The worktree's own `.git` file stays. Any other `.git` could point anywhere.
        let own_git = name == ".git" && folder == root;
        let is_dir = entry.file_type()?.is_dir();
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let relative = relative.to_string_lossy().into_owned();
        // The files the diff leaves out as secrets must not be there to read either.
        let secret = !is_dir && secret_reason(&relative);
        if !own_git && (name.eq_ignore_ascii_case(".git") || is_stripped(&name) || secret) {
            if is_dir {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
            removed.push(relative);
        } else if is_dir {
            strip(root, &path, removed)?;
        }
    }
    Ok(())
}

fn walk(root: &Path, folder: &Path, files: &mut BTreeMap<PathBuf, FileState>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        // The metadata of a link itself, not of what it points to.
        let meta = fs::symlink_metadata(&path)?;
        // Only the file Finder writes. A folder or a link by that name could hold anything.
        if entry.file_name() == ".DS_Store" && meta.is_file() {
            continue;
        }
        let state = FileState {
            mode: meta.mode(),
            inode: meta.ino(),
            content: (!meta.is_dir()).then(|| {
                (
                    meta.len(),
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.ctime(),
                    meta.ctime_nsec(),
                )
            }),
        };
        files.insert(path.strip_prefix(root).unwrap_or(&path).to_owned(), state);
        if meta.is_dir() {
            walk(root, &path, files)?;
        }
    }
    Ok(())
}

fn file_states(root: &Path) -> io::Result<BTreeMap<PathBuf, FileState>> {
    let mut files = BTreeMap::new();
    walk(root, root, &mut files)?;
    Ok(files)
}

/// Adds the name of every log under `folder` that holds an entry made by `committer`. The
/// logs are read as files because Git's own walk passes over an annotated tag's, and shows
/// nothing of a ref that was moved and put back unless it is asked about that ref.
fn logs_naming(
    logs: &Path,
    folder: &Path,
    committer: &[u8],
    found: &mut Vec<String>,
) -> io::Result<()> {
    let Some(entries) = unless_gone(fs::read_dir(folder))? else {
        return Ok(());
    };
    for entry in entries {
        let Some(entry) = unless_gone(entry)? else {
            continue;
        };
        let path = entry.path();
        let Some(kind) = unless_gone(entry.file_type())? else {
            continue;
        };
        if kind.is_dir() {
            logs_naming(logs, &path, committer, found)?;
        } else if kind.is_file() && unless_gone(log_names(&path, committer))? == Some(true) {
            let name = path.strip_prefix(logs).unwrap_or(&path);
            found.push(name.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

/// `None` for something that went away while the logs were being searched. The user, or the
/// app, may delete a branch or a checkout at any time, and a folder can take a file's name or
/// the other way round.
fn unless_gone<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    use io::ErrorKind::{IsADirectory, NotADirectory, NotFound};
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) if matches!(err.kind(), NotFound | NotADirectory | IsADirectory) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Whether an entry of the log at `path` was made by `committer`.
fn log_names(path: &Path, committer: &[u8]) -> io::Result<bool> {
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        // The message after the tab is free text, and is not searched.
        let entry = line.split(|&b| b == b'\t').next().unwrap_or_default();
        if entry.windows(committer.len()).any(|part| part == committer) {
            return Ok(true);
        }
        line.clear();
    }
    Ok(false)
}

/// The `.git` file of a worktree, if the folder is still a real folder holding a real file.
fn read_git_file(worktree: &Path) -> Option<Vec<u8>> {
    let git_file = worktree.join(".git");
    let real_dir = fs::symlink_metadata(worktree).ok()?.is_dir();
    let meta = fs::symlink_metadata(&git_file).ok()?;
    if real_dir && meta.is_file() && meta.len() < 16 * 1024 {
        fs::read(git_file).ok()
    } else {
        None
    }
}

fn head_of(worktree: &Path) -> Result<Vec<u8>, GitCraftError> {
    let mut head = quiet_git(worktree, &["rev-parse", "HEAD"])?;
    head.extend(quiet_git(
        worktree,
        &["rev-parse", "--symbolic-full-name", "HEAD"],
    )?);
    Ok(head)
}

fn index_of(worktree: &Path) -> Result<Vec<u8>, GitCraftError> {
    // `-v` marks entries Git was told to assume unchanged or to skip.
    let mut index = quiet_git(worktree, &["ls-files", "--stage", "-v", "-z"])?;
    // An intention to add a file shows only in the entry's flags. The rest of this listing is
    // file times and numbers, which Git may rewrite in an index that has not changed.
    let detail = quiet_git(worktree, &["ls-files", "--debug", "-z"])?;
    const FLAGS: &[u8] = b"\tflags: ";
    for line in detail.split(|&b| b == b'\n') {
        if let Some(at) = line.windows(FLAGS.len()).position(|part| part == FLAGS) {
            index.extend_from_slice(&line[at..]);
        }
    }
    Ok(index)
}

impl RepoSession {
    pub(crate) fn review_worktrees_root(&self) -> PathBuf {
        PathBuf::from(self.common_dir())
            .join("gitcraft")
            .join("worktrees")
    }

    /// Read from the shared Git directory, which is still there if the checkout a run was
    /// started from is removed while the agent works.
    fn all_refs(&self) -> Result<Refs, GitCraftError> {
        let listed = quiet_git(
            Path::new(&self.common_dir()),
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname) %(symref)",
            ],
        )?;
        Ok(listed
            .split(|&b| b == b'\n')
            .filter_map(|line| {
                let space = line.iter().position(|&b| b == b' ')?;
                Some((line[..space].to_vec(), line[space + 1..].to_vec()))
            })
            .collect())
    }

    /// Makes a detached, locked worktree at `head_oid` for run `run_id`, takes agent
    /// configuration and secret files out of it, and records what it and the repository look
    /// like.
    pub fn create_review_worktree(
        &self,
        run_id: &str,
        head_oid: &str,
    ) -> Result<ReviewWorktree, GitCraftError> {
        if !is_run_id(run_id) {
            return Err(GitCraftError::message("The run id is not valid."));
        }
        if !is_full_oid(head_oid) {
            return Err(GitCraftError::message("The commit id is not valid."));
        }
        let root = self.review_worktrees_root();
        fs::create_dir_all(&root)?;
        let path = root.join(run_id);
        let path_text = path.to_str().ok_or_else(|| {
            GitCraftError::message("The repository's path cannot be used for a review.")
        })?;
        self.with_mutation_lock(|| {
            git_cli::mutate(
                &self.path,
                &[
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "core.fsmonitor=false",
                    "worktree",
                    "add",
                    "--detach",
                    // The files are written by `check_out`, with filters off.
                    "--no-checkout",
                    "--lock",
                    "--reason",
                    LOCK_REASON,
                    "--",
                    path_text,
                    head_oid,
                ],
            )
        })?;
        match check_out(&path).and_then(|()| self.prepare_review_worktree(&path)) {
            Ok((removed, baseline)) => Ok(ReviewWorktree {
                run_id: run_id.to_owned(),
                path,
                removed,
                baseline,
            }),
            Err(err) => {
                // The error that stopped the preparation is the one worth reporting.
                let _ = self.remove_leftover_review_worktree(run_id);
                Err(err)
            }
        }
    }

    fn prepare_review_worktree(
        &self,
        path: &Path,
    ) -> Result<(Vec<String>, Baseline), GitCraftError> {
        let mut removed = Vec::new();
        strip(path, path, &mut removed)?;
        removed.sort();
        let files = file_states(path)?;
        let git_file = read_git_file(path)
            .ok_or_else(|| GitCraftError::message("The review worktree was not made properly."))?;
        let baseline = Baseline {
            git_file,
            head: head_of(path)?,
            index: index_of(path)?,
            files,
            refs: self.all_refs()?,
        };
        Ok((removed, baseline))
    }

    /// Compares the worktree and the repository with how they were before the run. A check that
    /// cannot be made counts as failed.
    pub fn verify_review_worktree(&self, tree: &ReviewWorktree) -> Verdict {
        let mut verdict = Verdict::default();
        let before = &tree.baseline;
        // Checked first: Git run in a worktree whose `.git` was replaced would obey whatever
        // repository it now points to.
        if read_git_file(&tree.path).as_ref() != Some(&before.git_file) {
            verdict.fail(
                ReviewTamperCheck::GitFile,
                "The review worktree's folder or its .git file was changed.",
            );
        } else {
            // Files first, so that nothing Git does here can be mistaken for the agent's work.
            match file_states(&tree.path) {
                Ok(now) if now == before.files => {}
                Ok(now) => {
                    let changed: BTreeSet<&PathBuf> = before
                        .files
                        .keys()
                        .chain(now.keys())
                        .filter(|path| before.files.get(*path) != now.get(*path))
                        .collect();
                    let named: Vec<_> = changed
                        .iter()
                        .take(NAMED_PATHS)
                        .map(|path| path.to_string_lossy().into_owned())
                        .collect();
                    verdict.fail(
                        ReviewTamperCheck::Files,
                        format!("Files changed in the review worktree: {}", named.join(", ")),
                    );
                }
                Err(err) => verdict.fail(
                    ReviewTamperCheck::Files,
                    format!("The review worktree's files could not be checked ({err})."),
                ),
            }
            if head_of(&tree.path).ok().as_ref() != Some(&before.head) {
                verdict.fail(ReviewTamperCheck::Head, "The review worktree's HEAD moved.");
            }
            if index_of(&tree.path).ok().as_ref() != Some(&before.index) {
                verdict.fail(
                    ReviewTamperCheck::Index,
                    "The review worktree's index changed.",
                );
            }
        }
        self.verify_refs(tree, &mut verdict);
        verdict
    }

    fn verify_refs(&self, tree: &ReviewWorktree, verdict: &mut Verdict) {
        let before = &tree.baseline.refs;
        let now = match self.all_refs() {
            Ok(now) => now,
            Err(err) => {
                verdict.fail(
                    ReviewTamperCheck::Refs,
                    format!("The repository's refs could not be checked ({err})."),
                );
                return;
            }
        };
        verdict.changed_refs = before
            .keys()
            .chain(now.keys())
            .filter(|name| before.get(*name) != now.get(*name))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect();
        match self.logs_naming_run(&tree.run_id) {
            Ok(by_run) if by_run.is_empty() => {}
            Ok(by_run) => verdict.fail(
                ReviewTamperCheck::Refs,
                format!("The run changed: {}", by_run.join(", ")),
            ),
            Err(err) => verdict.fail(
                ReviewTamperCheck::Refs,
                format!("The repository's ref logs could not be checked ({err})."),
            ),
        }
    }

    /// The refs and checkouts whose logs hold an entry made by run `run_id`, whether or not
    /// they ended where they started.
    fn logs_naming_run(&self, run_id: &str) -> io::Result<Vec<String>> {
        let common_dir = PathBuf::from(self.common_dir());
        let committer = format!(" {} <", marker(run_id)).into_bytes();
        let mut found = Vec::new();
        let logs = common_dir.join("logs");
        logs_naming(&logs, &logs, &committer, &mut found)?;
        // Each linked checkout, the review's own among them, keeps the log of its HEAD apart.
        let checkouts = match fs::read_dir(common_dir.join("worktrees")) {
            Ok(entries) => entries.collect::<io::Result<Vec<_>>>()?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        for checkout in checkouts {
            let logs = checkout.path().join("logs");
            let mut own = Vec::new();
            logs_naming(&logs, &logs, &committer, &mut own)?;
            let checkout = checkout.file_name().to_string_lossy().into_owned();
            found.extend(
                own.into_iter()
                    .map(|name| format!("{name} of worktree {checkout}")),
            );
        }
        found.sort();
        Ok(found)
    }

    /// Removes a review worktree, whatever state the run left it in.
    pub fn remove_review_worktree(&self, tree: ReviewWorktree) -> Result<(), GitCraftError> {
        // Put back what Git needs to recognise the folder, without writing through a link.
        if fs::symlink_metadata(&tree.path).is_ok_and(|meta| meta.is_dir())
            && read_git_file(&tree.path).as_ref() != Some(&tree.baseline.git_file)
        {
            let git_file = tree.path.join(".git");
            match fs::symlink_metadata(&git_file) {
                Ok(meta) if meta.is_dir() => fs::remove_dir_all(&git_file)?,
                Ok(_) => fs::remove_file(&git_file)?,
                Err(_) => {}
            }
            fs::write(&git_file, &tree.baseline.git_file)?;
        }
        self.remove_leftover_review_worktree(&tree.run_id)
    }

    /// The run ids of review worktrees that belong to none of `live_run_ids`, such as ones a
    /// crash left behind. They are removed only when the user asks.
    pub fn leftover_review_worktrees(
        &self,
        live_run_ids: &[String],
    ) -> Result<Vec<String>, GitCraftError> {
        let root = self.review_worktrees_root();
        let mut found = BTreeSet::new();
        match fs::read_dir(&root) {
            Ok(entries) => {
                for entry in entries {
                    found.insert(entry?.file_name());
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        // One whose folder is gone is still registered with Git.
        for checkout in crate::worktree::list_entries(&self.path)? {
            let path = Path::new(&checkout.path);
            if path.parent() == Some(root.as_path()) {
                found.extend(path.file_name().map(OsString::from));
            }
        }
        Ok(found
            .into_iter()
            .filter_map(|name| name.into_string().ok())
            .filter(|name| is_run_id(name) && !live_run_ids.contains(name))
            .collect())
    }

    /// Removes the review worktree of `run_id` and its registration. Only a folder directly
    /// under GitCraft's own worktrees folder can be removed this way.
    pub fn remove_leftover_review_worktree(&self, run_id: &str) -> Result<(), GitCraftError> {
        if !is_run_id(run_id) {
            return Err(GitCraftError::message("The run id is not valid."));
        }
        let path = self.review_worktrees_root().join(run_id);
        // A link put in the folder's place is removed itself. Git is never pointed at it.
        if fs::symlink_metadata(&path).is_ok_and(|meta| !meta.is_dir()) {
            fs::remove_file(&path)?;
        }
        let path_text = path.to_string_lossy().into_owned();
        let common_dir = PathBuf::from(self.common_dir());
        self.with_mutation_lock(|| {
            if !crate::worktree::contains_path(&common_dir, &path_text, None)? {
                return match fs::remove_dir_all(&path) {
                    Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err.into()),
                    _ => Ok(()),
                };
            }
            // Not being locked is fine.
            let _ = git_cli::mutate(&common_dir, &["worktree", "unlock", "--", &path_text]);
            let remove = ["worktree", "remove", "--force", "--", path_text.as_str()];
            if git_cli::mutate(&common_dir, &remove).is_ok() {
                return Ok(());
            }
            // Git refuses a folder it no longer recognises. Once the folder is gone it will
            // drop the registration.
            if fs::symlink_metadata(&path).is_ok() {
                fs::remove_dir_all(&path)?;
            }
            git_cli::mutate(&common_dir, &remove)
        })
    }
}

#[cfg(test)]
#[path = "worktree_run_tests.rs"]
mod tests;
