//! Reading the diff between two commits into the copy a review keeps of it (section 5 of
//! `docs/agent-phase2-spec.md`, "Snapshots"). It leaves out the same files the agent is not
//! sent, so a secret is never written under `.git/gitcraft/`.

use std::collections::HashMap;

use super::{
    context::ReviewPlan,
    rows::path_from_diff_line,
    snapshot::{SnapshotFile, SnapshotHeader},
    store::NewSnapshot,
    SCHEMA_VERSION,
};
use crate::{
    commit_message::{
        exclusion_reason, generated_by_attribute, parse_numstat, split_sections, DiffSource,
        StagedFile,
    },
    git_cli, GitCraftError, RepoSession,
};

/// The most patch text kept for one file, and for the whole diff.
const MAX_FILE_BYTES: usize = 100 * 1024;
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

impl RepoSession {
    /// The diff of `plan`, from its merge base to its head. Every changed file is listed.
    /// A secret, binary, generated, or very large one is listed without its patch.
    pub fn review_snapshot(&self, plan: &ReviewPlan) -> Result<NewSnapshot, GitCraftError> {
        let (from, to) = (plan.merge_base_oid.as_str(), plan.head_oid.as_str());
        let numstat = git_cli::run_bytes(
            &self.path,
            &[
                "diff",
                "--numstat",
                "-z",
                "--no-renames",
                "--no-textconv",
                "--no-ext-diff",
                from,
                to,
                "--",
            ],
        )?;
        let (changed, unreadable) = parse_numstat(&numstat);
        let mut candidates: Vec<&StagedFile> = changed
            .iter()
            .filter(|file| exclusion_reason(file).is_none())
            .collect();
        let source = DiffSource::Range { from, to };
        let names: Vec<&str> = candidates.iter().map(|f| f.path.as_str()).collect();
        let generated = generated_by_attribute(&self.path, &source, &names);
        candidates.retain(|file| !generated.contains(&file.path));
        let (patch, _) = self.fill_patch_budget(
            &source,
            &candidates,
            MAX_TOTAL_BYTES,
            Some(MAX_FILE_BYTES),
            &mut Vec::new(),
        )?;

        // Indexed by path once, since a diff can have many thousands of files.
        let sections = split_sections(&patch);
        let kept: HashMap<String, usize> = sections
            .iter()
            .filter_map(|section| {
                let path = section.lines().next().and_then(path_from_diff_line)?;
                Some((path, section.len()))
            })
            .collect();
        let mut files: Vec<SnapshotFile> = changed
            .iter()
            .map(|file| {
                let section = kept.get(&file.path);
                SnapshotFile {
                    path: file.path.clone(),
                    additions: file.added,
                    deletions: file.deleted,
                    stored: section.is_some(),
                    patch_bytes: section.map_or(0, |&bytes| bytes as u64),
                }
            })
            .collect();
        files.extend(
            unreadable
                .into_iter()
                .map(|(path, additions, deletions)| SnapshotFile {
                    path,
                    additions,
                    deletions,
                    stored: false,
                    patch_bytes: 0,
                }),
        );
        Ok(NewSnapshot {
            header: SnapshotHeader {
                schema_version: SCHEMA_VERSION,
                head_oid: plan.head_oid.clone(),
                base_oid: plan.base_oid.clone(),
                merge_base_oid: plan.merge_base_oid.clone(),
                files,
            },
            patch,
        })
    }
}
