//! Reading the staged changes for a commit message: which files to send, what to leave out,
//! and how much of the patch fits.
//!
//! What is sent goes to the user's agent and from there to its provider, so the rules lean
//! towards leaving things out: files that look like secrets are never sent, and the user is
//! told which files were left out and why.

use std::{ffi::OsString, fs};

use crate::{
    agents::tasks::commit_message::{CommitMessageInput, CommitMessageOptions},
    git_cli, GitCraftError, RepoSession,
};

const RECENT_SUBJECTS: &str = "10";
const GUIDANCE_FILES: [&str; 2] = ["AGENTS.md", "CONTRIBUTING.md"];
const GUIDANCE_MAX_CHARS: usize = 3000;
/// How much of a guidance file is read. It is cut to `GUIDANCE_MAX_CHARS` after.
const GUIDANCE_READ_BYTES: u64 = 64 * 1024;
/// At most this many paths, and this many bytes of paths, on one `git diff` command line.
const BATCH_MAX_PATHS: usize = 100;
const BATCH_MAX_ARG_BYTES: usize = 32 * 1024;

const LOCKFILES: [&str; 11] = [
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "Cargo.lock",
    "Package.resolved",
    "Gemfile.lock",
    "poetry.lock",
    "go.sum",
    "Podfile.lock",
    "composer.lock",
    "bun.lockb",
];
const GENERATED_DIRS: [&str; 4] = ["node_modules", "vendor", "dist", "build"];
const SECRET_SUFFIXES: [&str; 7] = [".pem", ".key", ".p12", ".pfx", ".keystore", ".jks", ".kdbx"];
const SECRET_PREFIXES: [&str; 5] = ["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa", "credentials"];
/// A folder with one of these names is left out whole.
const SECRET_DIRS: [&str; 6] = [".ssh", ".aws", ".gnupg", ".env", "secrets", "credentials"];
/// A file like `.env.example` is meant to be committed, and holds no secrets.
const TEMPLATE_SUFFIXES: [&str; 4] = [".example", ".sample", ".template", ".dist"];

pub(crate) struct StagedFile {
    pub(crate) path: String,
    pub(crate) added: u32,
    pub(crate) deleted: u32,
    pub(crate) binary: bool,
}

/// Whether `path` looks like it holds a secret. Every folder in the path counts, not only the
/// file's own name, so `credentials/service.json` and `.ssh/config.sample` are left out. Only
/// the file's own name can be a template such as `.env.example`.
pub(crate) fn secret_reason(path: &str) -> bool {
    let mut components: Vec<String> = path.split('/').map(str::to_ascii_lowercase).collect();
    let name = components.pop().unwrap_or_default();
    if components
        .iter()
        .any(|dir| SECRET_DIRS.contains(&dir.as_str()))
    {
        return true;
    }
    if TEMPLATE_SUFFIXES
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        return false;
    }
    name == ".env"
        || name.starts_with(".env.")
        || name == "secrets"
        || name.starts_with("secrets.")
        || SECRET_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
        || SECRET_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Why a staged file is left out, before the generated-file attribute is looked at.
pub(crate) fn exclusion_reason(file: &StagedFile) -> Option<&'static str> {
    if secret_reason(&file.path) {
        return Some("looks like a secret");
    }
    if file.binary {
        return Some("binary file");
    }
    let name = file.path.rsplit('/').next().unwrap_or(&file.path);
    if LOCKFILES.contains(&name) {
        return Some("lockfile");
    }
    let dirs_only = file.path.rsplit_once('/').map_or("", |(dirs, _)| dirs);
    if dirs_only
        .split('/')
        .any(|dir| GENERATED_DIRS.contains(&dir))
        || file.path.starts_with("Sources/Generated/")
        || file.path.contains("/Sources/Generated/")
    {
        return Some("generated or vendored");
    }
    None
}

/// The staged files with their line counts. A name that is not valid text is returned apart,
/// because it cannot be given back to git as an argument.
pub(crate) fn parse_numstat(bytes: &[u8]) -> (Vec<StagedFile>, Vec<(String, u32, u32)>) {
    let mut files = Vec::new();
    let mut unreadable = Vec::new();
    for record in bytes.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let mut parts = record.splitn(3, |&b| b == b'\t');
        let (Some(added), Some(deleted), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let count = |field: &[u8]| {
            std::str::from_utf8(field)
                .ok()
                .and_then(|t| t.parse::<u32>().ok())
        };
        let binary = added == b"-" || deleted == b"-";
        match String::from_utf8(path.to_vec()) {
            Ok(path) => files.push(StagedFile {
                path,
                added: count(added).unwrap_or(0),
                deleted: count(deleted).unwrap_or(0),
                binary,
            }),
            // The name cannot be used, but the line counts still belong in the totals.
            Err(_) => unreadable.push((
                String::from_utf8_lossy(path).into_owned(),
                if binary { 0 } else { count(added).unwrap_or(0) },
                if binary {
                    0
                } else {
                    count(deleted).unwrap_or(0)
                },
            )),
        }
    }
    (files, unreadable)
}

/// Paths that a `.gitattributes` file marks as generated. A set, since a diff can have many
/// thousands of files and each is looked up.
pub(crate) fn generated_by_attribute(
    repo: &std::path::Path,
    source: &DiffSource<'_>,
    paths: &[&str],
) -> std::collections::HashSet<String> {
    if paths.is_empty() {
        return Default::default();
    }
    let input: Vec<u8> = paths.iter().flat_map(|p| p.bytes().chain([0])).collect();
    // Staged changes read the attributes as staged, so an edit to `.gitattributes` that is not
    // staged cannot change what is left out. A range reads them from the commit being
    // reviewed, never from the checkout. `--source` needs git 2.40; on an older git the
    // command fails and nothing is marked as generated, so only the path rules apply.
    let source_arg;
    let mut args = vec!["check-attr"];
    match source {
        DiffSource::Staged => args.push("--cached"),
        DiffSource::Range { to, .. } => {
            source_arg = format!("--source={to}");
            args.push(&source_arg);
        }
    }
    args.extend(["-z", "--stdin", "linguist-generated"]);
    let Ok(output) = git_cli::run_with_env(repo, &args, &[], Some(input)) else {
        return Default::default();
    };
    let fields: Vec<&str> = output.split('\0').collect();
    fields
        .chunks(3)
        .filter(|chunk| chunk.len() == 3 && matches!(chunk[2], "set" | "true"))
        .map(|chunk| chunk[0].to_owned())
        .collect()
}

/// The sections of a patch, one per file, each starting at a `diff --git` line.
pub(crate) fn split_sections(patch: &str) -> Vec<String> {
    let mut sections: Vec<String> = Vec::new();
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") || sections.is_empty() {
            sections.push(String::new());
        }
        if let Some(current) = sections.last_mut() {
            current.push_str(line);
        }
    }
    sections.retain(|section| !section.trim().is_empty());
    sections
}

/// The first `max_chars` characters of `text`.
pub(crate) fn first_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// Which changes a patch is read from.
#[derive(Clone, Copy, Debug)]
pub(crate) enum DiffSource<'a> {
    /// What is staged now.
    Staged,
    /// The changes from `from` to `to`, both full commit ids.
    Range { from: &'a str, to: &'a str },
}

/// What reading one file's patch gave.
enum PatchRead {
    /// Exactly this file's own patch.
    Section(String),
    /// Its patch is larger than the whole budget.
    TooBig,
    /// No patch for exactly this path was found, so nothing is sent for it.
    Unmatched,
}

/// A name as Git writes it in a diff header: plain, unless it holds a character that Git
/// quotes (a quote, a backslash, a control character), when it is wrapped in double quotes
/// with C escapes. Other characters are left as they are, since the commands that read the
/// diff turn `core.quotepath` off.
fn git_quoted(name: &str) -> String {
    let needs_quotes = name
        .chars()
        .any(|c| c == '"' || c == '\\' || c.is_ascii_control());
    if !needs_quotes {
        return name.to_owned();
    }
    let mut out = String::from("\"");
    for c in name.chars() {
        match c {
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{b}' => out.push_str("\\v"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_ascii_control() => out.push_str(&format!("\\{:03o}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The patch of exactly `path`: every section whose header names this path on both sides,
/// joined. Git's pathspecs are literal here, but a path still matches what is below it: if
/// `config` was a file and is now a folder holding `.env`, a diff of `config` also holds the
/// patch of `config/.env`, and that section is not taken. A file that became a symbolic link
/// (or the reverse) has two sections, a deletion and a creation, and both are taken.
pub(crate) fn section_for(text: &str, path: &str) -> Option<String> {
    let header = format!(
        "diff --git {} {}\n",
        git_quoted(&format!("a/{path}")),
        git_quoted(&format!("b/{path}"))
    );
    let own: Vec<String> = split_sections(text)
        .into_iter()
        .filter(|section| section.starts_with(&header))
        .collect();
    (!own.is_empty()).then(|| own.concat())
}

/// Reads a guidance file as text. A symbolic link is not followed, since it could point at a
/// file with secrets, and only a regular file is read, and only its start.
pub(crate) fn read_guidance(path: &std::path::Path) -> Option<String> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(GUIDANCE_READ_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

impl RepoSession {
    /// The patch of each file in `batch`, in the same order. At most about `budget` bytes of
    /// any one read is kept in memory.
    fn read_patches(
        &self,
        source: &DiffSource<'_>,
        batch: &[&StagedFile],
        budget: usize,
    ) -> Result<Vec<PatchRead>, GitCraftError> {
        let batch_cap = budget.saturating_mul(4).clamp(256 * 1024, 8 * 1024 * 1024);
        let (text, truncated) =
            self.capped_diff(source, batch.iter().map(|f| f.path.as_str()), batch_cap)?;
        if !truncated {
            return Ok(batch
                .iter()
                .map(|file| {
                    section_for(&text, &file.path).map_or(PatchRead::Unmatched, PatchRead::Section)
                })
                .collect());
        }
        // Too much for one read, so one file at a time, to find which are too large.
        batch
            .iter()
            .map(|file| {
                let (text, truncated) =
                    self.capped_diff(source, [file.path.as_str()], budget + 1)?;
                Ok(if truncated {
                    PatchRead::TooBig
                } else {
                    section_for(&text, &file.path).map_or(PatchRead::Unmatched, PatchRead::Section)
                })
            })
            .collect()
    }

    /// The staged diff of `paths`, matched literally, with at most `cap` bytes kept.
    fn capped_diff<'a>(
        &self,
        source: &DiffSource<'a>,
        paths: impl IntoIterator<Item = &'a str>,
        cap: usize,
    ) -> Result<(String, bool), GitCraftError> {
        // Paths are matched exactly: a file named `*.rs` or `:(top)x` must not select
        // other files, including ones that were left out.
        let mut args: Vec<&str> = vec!["diff"];
        match source {
            DiffSource::Staged => args.push("--cached"),
            DiffSource::Range { from, to } => args.extend([*from, *to]),
        }
        args.extend([
            "--no-color",
            "--no-ext-diff",
            // A configured text converter could put other content in a file's patch.
            "--no-textconv",
            "--no-renames",
            // The headers are matched by name, so do not let the user's `diff.noprefix` or
            // `diff.mnemonicPrefix` change them.
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "-U3",
            "--",
        ]);
        args.extend(paths);
        let (bytes, truncated) = git_cli::run_capped(
            &self.path,
            &args,
            &[("GIT_LITERAL_PATHSPECS", OsString::from("1"))],
            cap,
        )?;
        Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
    }

    /// Reads the staged changes for a commit message.
    ///
    /// Files that look like secrets, binary files, lock files, and generated or vendored files
    /// are left out and listed with the reason. The rest are included, smallest first, until
    /// `options.max_patch_bytes` is used up. A file is included whole or not at all.
    pub fn commit_message_input(
        &self,
        options: CommitMessageOptions,
    ) -> Result<CommitMessageInput, GitCraftError> {
        let quiet = git_cli::run_status(&self.path, &["diff", "--cached", "--quiet"])?;
        match quiet.status.code() {
            Some(0) => return Err(GitCraftError::message("Nothing is staged.")),
            Some(1) => {}
            _ => {
                return Err(GitCraftError::message(
                    "The staged changes could not be read.",
                ))
            }
        }

        let numstat = git_cli::run_bytes(
            &self.path,
            &[
                "diff",
                "--cached",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-textconv",
                "--no-ext-diff",
            ],
        )?;
        let (staged, unreadable) = parse_numstat(&numstat);
        let files_changed = (staged.len() + unreadable.len()) as u32;
        let insertions: u32 = staged
            .iter()
            .filter(|f| !f.binary)
            .map(|f| f.added)
            .sum::<u32>()
            + unreadable.iter().map(|(_, added, _)| added).sum::<u32>();
        let deletions: u32 = staged
            .iter()
            .filter(|f| !f.binary)
            .map(|f| f.deleted)
            .sum::<u32>()
            + unreadable
                .iter()
                .map(|(_, _, deleted)| deleted)
                .sum::<u32>();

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
        let names: Vec<&str> = candidates.iter().map(|f| f.path.as_str()).collect();
        let generated = generated_by_attribute(&self.path, &DiffSource::Staged, &names);
        candidates.retain(|file| {
            if generated.contains(&file.path) {
                excluded.push(format!("{} (marked as generated)", file.path));
                false
            } else {
                true
            }
        });

        // Smallest first, by lines changed, then by name. Files are taken whole or not at all
        // until the budget is used up.
        let budget = options.max_patch_bytes as usize;
        let (patch, truncated) = self.fill_patch_budget(
            &DiffSource::Staged,
            &candidates,
            budget,
            None,
            &mut excluded,
        )?;

        let branch =
            match git_cli::run_status(&self.path, &["symbolic-ref", "--short", "-q", "HEAD"]) {
                Ok(out) if out.status.success() => out.stdout.trim().to_owned(),
                _ => "(detached HEAD)".to_owned(),
            };
        let recent_subjects =
            match git_cli::run_status(&self.path, &["log", "-n", RECENT_SUBJECTS, "--format=%s"]) {
                Ok(out) if out.status.success() => out
                    .stdout
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned)
                    .collect(),
                // A repository with no commits yet has no history to follow.
                _ => Vec::new(),
            };
        let guidance = GUIDANCE_FILES.iter().find_map(|name| {
            let text = read_guidance(&self.path.join(name))?;
            let text = first_chars(text.trim(), GUIDANCE_MAX_CHARS);
            (!text.is_empty()).then(|| format!("{name}:\n{text}"))
        });

        Ok(CommitMessageInput {
            patch,
            files_changed,
            insertions,
            deletions,
            truncated,
            excluded_paths: excluded,
            branch,
            recent_subjects,
            guidance,
        })
    }
}

impl RepoSession {
    /// Reads the patches of `candidates`, smallest first, each whole or not at all, until
    /// `budget` bytes are used. A file whose patch is larger than `per_file_cap` is left out too.
    /// Each file left out is added to `excluded` with the reason. Returns the patch text and
    /// whether any file was left out for size.
    pub(crate) fn fill_patch_budget(
        &self,
        source: &DiffSource<'_>,
        candidates: &[&StagedFile],
        budget: usize,
        per_file_cap: Option<usize>,
        excluded: &mut Vec<String>,
    ) -> Result<(String, bool), GitCraftError> {
        let mut ordered: Vec<&StagedFile> = candidates.to_vec();
        ordered.sort_by(|a, b| {
            (a.added + a.deleted, a.path.as_bytes()).cmp(&(b.added + b.deleted, b.path.as_bytes()))
        });
        let mut patch = String::new();
        let mut truncated = false;
        let mut too_big = |path: &str, excluded: &mut Vec<String>| {
            truncated = true;
            excluded.push(format!("{path} (over the size limit)"));
        };
        let mut batch: Vec<&StagedFile> = Vec::new();
        let mut batch_bytes = 0;
        let mut batches: Vec<Vec<&StagedFile>> = Vec::new();
        for file in ordered {
            // A changed line takes at least two bytes of patch, so this file cannot fit and
            // need not be read at all.
            if (file.added as usize + file.deleted as usize).saturating_mul(2) > budget {
                too_big(&file.path, excluded);
                continue;
            }
            if !batch.is_empty()
                && (batch.len() >= BATCH_MAX_PATHS
                    || batch_bytes + file.path.len() > BATCH_MAX_ARG_BYTES)
            {
                batches.push(std::mem::take(&mut batch));
                batch_bytes = 0;
            }
            batch_bytes += file.path.len() + 1;
            batch.push(file);
        }
        if !batch.is_empty() {
            batches.push(batch);
        }
        for batch in batches {
            if patch.len() >= budget {
                // Nothing more can fit, so the rest is not read.
                for file in &batch {
                    too_big(&file.path, excluded);
                }
                continue;
            }
            for (file, read) in batch.iter().zip(self.read_patches(source, &batch, budget)?) {
                match read {
                    PatchRead::Section(section)
                        if patch.len() + section.len() <= budget
                            && per_file_cap.is_none_or(|cap| section.len() <= cap) =>
                    {
                        patch.push_str(&section);
                    }
                    PatchRead::Section(_) | PatchRead::TooBig => too_big(&file.path, excluded),
                    PatchRead::Unmatched => {
                        excluded.push(format!("{} (could not be matched in the diff)", file.path));
                    }
                }
            }
        }
        Ok((patch, truncated))
    }
}

#[cfg(test)]
mod tests {
    /// A set, so that a diff of many thousands of files is not searched once per file.
    #[test]
    fn files_marked_generated_come_back_as_a_set() {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
        };
        run(&["init", "-q"]);
        std::fs::write(
            dir.path().join(".gitattributes"),
            "made.txt linguist-generated\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("made.txt"), "x\n").unwrap();
        std::fs::write(dir.path().join("hand.txt"), "y\n").unwrap();
        run(&["add", "-A"]);

        let generated: std::collections::HashSet<String> =
            generated_by_attribute(dir.path(), &DiffSource::Staged, &["made.txt", "hand.txt"]);

        assert!(generated.contains("made.txt"));
        assert!(!generated.contains("hand.txt"));
    }

    use super::*;

    fn file(path: &str, binary: bool) -> StagedFile {
        StagedFile {
            path: path.to_owned(),
            added: 1,
            deleted: 0,
            binary,
        }
    }

    #[test]
    fn secret_looking_files_are_recognised_but_templates_are_not() {
        for path in [
            ".env",
            "config/.env",
            ".env.local",
            ".env.production",
            "server.pem",
            "keys/private.KEY",
            "cert.p12",
            "id_rsa",
            "id_ed25519.pub",
            "credentials.json",
            "secrets.yml",
            "secrets",
            ".ssh/config",
            "home/.aws/credentials",
            "app.keystore",
            "vault.kdbx",
            // A secret-looking folder anywhere in the path, and a template inside one.
            "credentials/service.json",
            ".env/private.txt",
            "app/secrets/db.yml",
            ".ssh/config.sample",
            "home/.aws/config.example",
            ".gnupg/pubring.kbx",
        ] {
            assert!(secret_reason(path), "{path}");
        }
        for path in [
            ".env.example",
            ".env.sample",
            "config/.env.template",
            ".env.dist",
            "src/environment.rs",
            "keyboard.swift",
            "secrets_manager.rs",
            "README.md",
            "docs/ssh.md",
            "src/.sshconfig",
        ] {
            assert!(!secret_reason(path), "{path}");
        }
    }

    #[test]
    fn the_reasons_for_leaving_a_file_out_are_checked_in_order() {
        assert_eq!(
            exclusion_reason(&file(".env", true)),
            Some("looks like a secret")
        );
        assert_eq!(
            exclusion_reason(&file("logo.png", true)),
            Some("binary file")
        );
        assert_eq!(
            exclusion_reason(&file("web/package-lock.json", false)),
            Some("lockfile")
        );
        assert_eq!(
            exclusion_reason(&file("Cargo.lock", false)),
            Some("lockfile")
        );
        for path in [
            "node_modules/x/index.js",
            "a/vendor/lib.c",
            "dist/app.js",
            "build/out.txt",
            "Sources/Generated/Models.swift",
            "macos-app/Sources/Generated/Models.swift",
        ] {
            assert_eq!(
                exclusion_reason(&file(path, false)),
                Some("generated or vendored"),
                "{path}"
            );
        }
        for path in [
            "src/main.rs",
            "distance.rs",
            "builder/mod.rs",
            "my-vendor.txt",
            "Sources/App/main.swift",
        ] {
            assert_eq!(exclusion_reason(&file(path, false)), None, "{path}");
        }
    }

    #[test]
    fn numstat_is_read_with_binary_and_unreadable_names() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"3\t1\tsrc/a.rs\0");
        bytes.extend_from_slice(b"-\t-\tlogo.png\0");
        bytes.extend_from_slice(b"0\t5\tname with spaces.txt\0");
        bytes.extend_from_slice(b"1\t1\tbad\xff.txt\0");
        let (files, unreadable) = parse_numstat(&bytes);
        let summary: Vec<(&str, u32, u32, bool)> = files
            .iter()
            .map(|f| (f.path.as_str(), f.added, f.deleted, f.binary))
            .collect();
        assert_eq!(
            summary,
            [
                ("src/a.rs", 3, 1, false),
                ("logo.png", 0, 0, true),
                ("name with spaces.txt", 0, 5, false)
            ]
        );
        assert_eq!(unreadable.len(), 1);
        assert!(unreadable[0].0.starts_with("bad"));
        // Its line counts are kept for the totals.
        assert_eq!((unreadable[0].1, unreadable[0].2), (1, 1));
        assert_eq!(parse_numstat(b"").0.len(), 0);
    }

    #[test]
    fn a_patch_is_split_into_one_section_per_file() {
        let patch = "diff --git a/a b/a\n+1\ndiff --git a/b b/b\n+2\n+3\n";
        assert_eq!(
            split_sections(patch),
            ["diff --git a/a b/a\n+1\n", "diff --git a/b b/b\n+2\n+3\n"]
        );
        assert!(split_sections("").is_empty());
        assert!(split_sections("\n\n").is_empty());
    }

    #[test]
    fn first_chars_counts_characters_not_bytes() {
        assert_eq!(first_chars("héllo wörld", 5), "héllo");
        assert_eq!(first_chars("abc", 10), "abc");
        assert_eq!(first_chars("", 3), "");
    }
}
