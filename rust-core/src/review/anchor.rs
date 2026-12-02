//! Where a comment shows in a diff: the gutter marker's row, or "outside the diff".
//!
//! This maps inside one diff only. Mapping a comment across new commits and rebases is phase 5.

use std::collections::BTreeMap;

use super::{
    model::{ReviewComment, ReviewSeverity},
    rows::ReviewDiffRow,
};

/// One marker in the gutter. Several comments on one row share a marker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub row_index: usize,
    pub comment_ids: Vec<String>,
    /// The highest severity among the comments.
    pub severity: ReviewSeverity,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placement {
    pub markers: Vec<Marker>,
    /// Comments on a line the diff does not show, or on a file it does not contain. They are
    /// listed in the side column under their file, marked "outside the diff".
    pub outside_diff: Vec<String>,
    /// Comments with no known place at this head.
    pub outdated: Vec<String>,
}

/// The row a line of `path` is shown on, if any. Deletion rows have no new-side line.
#[cfg(test)]
pub fn row_for_line(rows: &[ReviewDiffRow], path: &str, line: u32) -> Option<usize> {
    rows.iter()
        .position(|row| row.path.as_deref() == Some(path) && row.new_line == Some(line))
}

/// The last row of `path` whose new-side line is within `start..=end`.
fn last_row_in_range(rows: &[ReviewDiffRow], path: &str, start: u32, end: u32) -> Option<usize> {
    rows.iter().rposition(|row| {
        row.path.as_deref() == Some(path)
            && row
                .new_line
                .is_some_and(|line| (start..=end).contains(&line))
    })
}

/// The first row of a file, its `diff --git` header.
fn header_row(rows: &[ReviewDiffRow], path: &str) -> Option<usize> {
    rows.iter().position(|row| {
        row.kind == "header"
            && row.text.starts_with("diff --git ")
            && row.path.as_deref() == Some(path)
    })
}

/// Places comments on the rows of the diff for `head_oid`.
///
/// A comment on a range goes under the last line of the range that the diff shows, as on
/// GitHub, so that it does not split the lines it is about. A comment on
/// a whole file (both lines 0) goes on the file's header row.
pub fn place_comments(
    rows: &[ReviewDiffRow],
    comments: &[ReviewComment],
    head_oid: &str,
) -> Placement {
    let mut placement = Placement::default();
    let mut by_row: BTreeMap<usize, Vec<&ReviewComment>> = BTreeMap::new();
    for comment in comments {
        let Some(at) = comment.anchor_at(head_oid) else {
            placement.outdated.push(comment.id.clone());
            continue;
        };
        let row = if at.line_start == 0 {
            header_row(rows, &at.path)
        } else {
            // One pass over the rows. A range can be as long as a u32, so it must not be
            // walked line by line. Rows of a file run in ascending new-side order, so the
            // last one inside the range is the highest.
            last_row_in_range(rows, &at.path, at.line_start, at.line_end)
        };
        match row {
            Some(index) => by_row.entry(index).or_default().push(comment),
            None => placement.outside_diff.push(comment.id.clone()),
        }
    }
    placement.markers = by_row
        .into_iter()
        .map(|(row_index, group)| Marker {
            row_index,
            severity: group
                .iter()
                .map(|c| c.severity)
                .max()
                .unwrap_or(ReviewSeverity::Info),
            comment_ids: group.iter().map(|c| c.id.clone()).collect(),
        })
        .collect();
    placement
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::{model::*, rows::review_rows};

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const PATCH: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -10,2 +10,3 @@\n ctx\n+added\n ctx2\n-gone\n";

    fn comment(
        id: &str,
        path: &str,
        start: u32,
        end: u32,
        severity: ReviewSeverity,
    ) -> ReviewComment {
        ReviewComment {
            id: id.into(),
            review_id: "r".into(),
            run_id: None,
            origin: ReviewCommentOrigin::Human,
            commit_oid: HEAD.into(),
            path: path.into(),
            line_start: start,
            line_end: end,
            severity,
            category: String::new(),
            title: String::new(),
            rationale: String::new(),
            suggested_patch: None,
            confidence: None,
            status: ReviewCommentStatus::Open,
            resolved_by: None,
            reopened_at_ms: None,
            checks: vec![],
            created_at_ms: 0,
            updated_at_ms: 0,
        }
    }

    #[test]
    fn a_comment_goes_on_the_row_that_shows_its_line() {
        let rows = review_rows(PATCH).unwrap();
        let placed = place_comments(
            &rows,
            &[comment("c1", "a.rs", 11, 11, ReviewSeverity::Low)],
            HEAD,
        );
        assert_eq!(placed.markers.len(), 1);
        assert_eq!(rows[placed.markers[0].row_index].text, "+added");
        assert!(placed.outside_diff.is_empty() && placed.outdated.is_empty());
    }

    #[test]
    fn a_range_uses_its_last_shown_line_and_several_comments_share_a_marker() {
        let rows = review_rows(PATCH).unwrap();
        let comments = [
            comment("c1", "a.rs", 5, 12, ReviewSeverity::Low), // 5 to 9 are not shown
            comment("c2", "a.rs", 10, 10, ReviewSeverity::High),
            comment("c3", "a.rs", 11, 40, ReviewSeverity::Info), // 12 is the last shown
        ];
        let placed = place_comments(&rows, &comments, HEAD);
        assert_eq!(placed.markers.len(), 2);
        assert_eq!(placed.markers[0].comment_ids, vec!["c2"]);
        assert_eq!(rows[placed.markers[0].row_index].text, " ctx");
        assert_eq!(placed.markers[1].comment_ids, vec!["c1", "c3"]);
        assert_eq!(placed.markers[1].severity, ReviewSeverity::Low);
        assert_eq!(rows[placed.markers[1].row_index].text, " ctx2");
    }

    #[test]
    fn a_line_outside_the_hunks_or_in_an_unlisted_file_is_outside_the_diff() {
        let rows = review_rows(PATCH).unwrap();
        let comments = [
            comment("far", "a.rs", 400, 410, ReviewSeverity::Info),
            comment("nofile", "b.rs", 1, 1, ReviewSeverity::Info),
        ];
        let placed = place_comments(&rows, &comments, HEAD);
        assert!(placed.markers.is_empty());
        assert_eq!(placed.outside_diff, vec!["far", "nofile"]);
    }

    #[test]
    fn a_whole_file_comment_sits_on_the_files_header() {
        let rows = review_rows(PATCH).unwrap();
        let placed = place_comments(
            &rows,
            &[comment("f", "a.rs", 0, 0, ReviewSeverity::Info)],
            HEAD,
        );
        assert_eq!(rows[placed.markers[0].row_index].kind, "header");
        assert!(rows[placed.markers[0].row_index]
            .text
            .starts_with("diff --git"));
        let missing = place_comments(
            &rows,
            &[comment("f", "zzz.rs", 0, 0, ReviewSeverity::Info)],
            HEAD,
        );
        assert_eq!(missing.outside_diff, vec!["f"]);
    }

    #[test]
    fn a_comment_made_at_another_head_is_not_placed() {
        let rows = review_rows(PATCH).unwrap();
        let mut old = comment("old", "a.rs", 11, 11, ReviewSeverity::Info);
        old.commit_oid = OTHER.into();
        let placed = place_comments(&rows, &[old], HEAD);
        assert!(placed.markers.is_empty());
        assert_eq!(placed.outdated, vec!["old"]);
    }

    #[test]
    fn a_comment_moves_with_its_latest_check_and_is_outdated_without_one() {
        let mut c = comment("c", "a.rs", 1, 1, ReviewSeverity::Low); // made at HEAD
        assert_eq!(c.anchor_at(HEAD).unwrap().line_start, 1);
        assert_eq!(c.anchor_at(OTHER), None);
        c.checks.push(ReviewCommentCheck {
            run_id: "r".into(),
            head_oid: OTHER.into(),
            report: ReviewReport::StillPresent,
            anchor: Some(ReviewAnchor {
                path: "a.rs".into(),
                line_start: 5,
                line_end: 5,
            }),
            reason: String::new(),
        });
        assert_eq!(c.anchor_at(OTHER).unwrap().line_start, 5);
        c.checks[0].report = ReviewReport::Unknown;
        assert_eq!(c.anchor_at(OTHER), None);
        // Fixed and resolved: the collapsed card keeps its old place.
        c.checks[0].report = ReviewReport::Fixed;
        c.status = ReviewCommentStatus::Resolved;
        assert_eq!(c.anchor_at(OTHER).unwrap().line_start, 1);
    }

    #[test]
    fn a_moved_comment_is_marked_on_its_new_row() {
        let rows = review_rows(PATCH).unwrap();
        let mut moved = comment("m", "a.rs", 400, 400, ReviewSeverity::Info);
        moved.commit_oid = OTHER.into();
        moved.checks.push(ReviewCommentCheck {
            run_id: "r".into(),
            head_oid: HEAD.into(),
            report: ReviewReport::StillPresent,
            anchor: Some(ReviewAnchor {
                path: "a.rs".into(),
                line_start: 11,
                line_end: 11,
            }),
            reason: String::new(),
        });
        let placed = place_comments(&rows, &[moved], HEAD);
        assert_eq!(rows[placed.markers[0].row_index].text, "+added");
        assert!(placed.outdated.is_empty());
    }

    #[test]
    fn row_for_line_ignores_deleted_lines_and_other_files() {
        let rows = review_rows(PATCH).unwrap();
        assert_eq!(rows[row_for_line(&rows, "a.rs", 10).unwrap()].text, " ctx");
        assert_eq!(row_for_line(&rows, "a.rs", 13), None);
        assert_eq!(row_for_line(&rows, "other.rs", 10), None);
    }

    #[test]
    fn a_huge_line_range_is_placed_in_one_pass() {
        let rows = review_rows(PATCH).unwrap();
        let started = std::time::Instant::now();
        let huge = comment("big", "a.rs", 1, u32::MAX, ReviewSeverity::Info);
        let far = comment("far", "a.rs", 500_000, u32::MAX, ReviewSeverity::Info);
        let placed = place_comments(&rows, &[huge, far], HEAD);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(placed.markers.len(), 1);
        assert_eq!(rows[placed.markers[0].row_index].text, " ctx2");
        assert_eq!(placed.outside_diff, vec!["far"]);
    }
}
