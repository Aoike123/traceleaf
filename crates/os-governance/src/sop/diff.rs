//! Structured line changes for reviewing a redacted SOP before publication.

use std::collections::HashSet;

use similar::algorithms::{Capture, lcs};
use similar::{DiffTag, TextDiff};

use super::{SopDiffSummary, SopLineChange, SopLineDiff};

impl SopDiffSummary {
    pub(super) fn from_changes(
        changes: Vec<SopLineDiff>,
        unchanged: usize,
        redactions_count: usize,
    ) -> Self {
        let mut added = 0usize;
        let mut removed = 0usize;
        let mut modified = 0usize;
        for change in &changes {
            match change.change {
                SopLineChange::Added => added += 1,
                SopLineChange::Removed => removed += 1,
                SopLineChange::Modified => modified += 1,
            }
        }
        Self {
            changes,
            added,
            removed,
            modified,
            unchanged,
            redactions_count,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffOp {
    Equal,
    Delete(usize),
    Insert(usize),
}

fn append_op(op: &similar::DiffOp, offset: usize, output: &mut Vec<DiffOp>) {
    if let similar::DiffOp::Equal { len, .. } = op {
        output.resize(output.len() + len, DiffOp::Equal);
    } else {
        output.extend(op.old_range().map(|i| DiffOp::Delete(offset + i)));
        output.extend(op.new_range().map(|i| DiffOp::Insert(offset + i)));
    }
}

// One side is a subsequence of the other. Consume each equal line as soon as
// possible so a repeated line keeps its earliest eligible line number.
fn append_subsequence(
    old: &[&str],
    new: &[&str],
    old_start: usize,
    new_start: usize,
    ops: &mut Vec<DiffOp>,
) {
    let inserting = old.len() < new.len();
    let (shorter, longer) = if inserting { (old, new) } else { (new, old) };
    let mut remaining = shorter.iter().peekable();
    for (index, line) in longer.iter().enumerate() {
        ops.push(if remaining.next_if_eq(&line).is_some() {
            DiffOp::Equal
        } else if inserting {
            DiffOp::Insert(new_start + index)
        } else {
            DiffOp::Delete(old_start + index)
        });
    }
}

// Several shortest scripts can align repeated or reordered lines. Use similar's
// exact, delete-first LCS walk on the differing middle when the alignment matters.
fn append_lcs_ops(old: &[&str], new: &[&str], offset: usize, operations: &mut Vec<DiffOp>) {
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    let mut trace = Capture::new();
    lcs::diff_deadline_raw(&mut trace, old, 0..old_end, new, 0..new_end, None)
        .expect("Capture trace with no deadline is infallible");
    let (mut i, mut j) = (0, 0);
    for op in trace.ops() {
        if i == old_end || j == new_end {
            break;
        }
        append_op(op, offset, operations);
        (i, j) = (op.old_range().end, op.new_range().end);
    }

    // The common suffix adds the same length to every LCS in the middle.
    // Once either cursor reaches it, its remaining lines all occur on the other side.
    append_subsequence(&old[i..], &new[j..], offset + i, offset + j, operations);
}

pub(super) fn diff_line_changes(before: &str, after: &str) -> (Vec<SopLineDiff>, usize) {
    let old: Vec<_> = before.lines().collect();
    let new: Vec<_> = after.lines().collect();
    let mut diff = TextDiff::from_lines(before, after);
    // A lone CR splits a TextDiff line, but is content in an SOP line.
    if diff.old_len() != old.len() || diff.new_len() != new.len() {
        diff = TextDiff::from_slices(&old, &new);
    }
    let mut deleted = HashSet::new();
    let mut inserted = HashSet::new();
    for op in diff.ops().iter().filter(|op| op.tag() != DiffTag::Equal) {
        deleted.extend(old[op.old_range()].iter().copied());
        inserted.extend(new[op.new_range()].iter().copied());
    }
    let mut operations = Vec::new();
    if inserted.is_empty() && deleted.is_empty() {
        return (Vec::new(), old.len());
    } else if inserted.is_empty() || deleted.is_empty() {
        append_subsequence(&old, &new, 0, 0, &mut operations);
    } else if new.iter().any(|line| deleted.contains(line))
        || old.iter().any(|line| inserted.contains(line))
    {
        append_lcs_ops(&old, &new, 0, &mut operations);
    } else {
        for op in diff.ops() {
            append_op(op, 0, &mut operations);
        }
    }

    let mut changes = Vec::new();
    let mut unchanged = 0;
    for hunk in operations.chunk_by(|a, b| (*a == DiffOp::Equal) == (*b == DiffOp::Equal)) {
        if hunk[0] == DiffOp::Equal {
            unchanged += hunk.len();
            continue;
        }
        let mut deleted = hunk.iter().filter_map(|op| match op {
            DiffOp::Delete(i) => Some(*i),
            _ => None,
        });
        let mut inserted = hunk.iter().filter_map(|op| match op {
            DiffOp::Insert(i) => Some(*i),
            _ => None,
        });
        loop {
            let (old_idx, new_idx) = (deleted.next(), inserted.next());
            let (change, line_no) = match (old_idx, new_idx) {
                (Some(_), Some(j)) => (SopLineChange::Modified, j + 1),
                (Some(i), None) => (SopLineChange::Removed, i + 1),
                (None, Some(j)) => (SopLineChange::Added, j + 1),
                (None, None) => break,
            };
            changes.push(SopLineDiff {
                line_no,
                old_line_no: old_idx.map(|i| i + 1),
                new_line_no: new_idx.map(|j| j + 1),
                change,
                before: old_idx.map(|i| old[i].to_owned()),
                after: new_idx.map(|j| new[j].to_owned()),
            });
        }
    }
    (changes, unchanged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_endings_preserve_sop_content_and_line_numbers() {
        let (changes, unchanged) =
            diff_line_changes("head\r\nold\rtext\r\nend", "head\nnew\rtext\nend\n");
        assert_eq!((changes.len(), unchanged), (1, 2));
        let change = &changes[0];
        assert_eq!(
            (change.change, change.old_line_no, change.new_line_no),
            (SopLineChange::Modified, Some(2), Some(2))
        );
        assert_eq!(change.before.as_deref(), Some("old\rtext"));
        assert_eq!(change.after.as_deref(), Some("new\rtext"));
    }

    #[test]
    fn duplicate_suffix_keeps_the_earliest_equal_line() {
        let (changes, unchanged) = diff_line_changes("intro\nold\nsame", "intro\nsame\nsame");
        assert_eq!(unchanged, 2);
        assert_eq!(changes.len(), 2);
        assert_eq!(
            (changes[0].old_line_no, changes[0].new_line_no),
            (Some(2), None)
        );
        assert_eq!(
            (changes[1].old_line_no, changes[1].new_line_no),
            (None, Some(3))
        );
    }
    #[test]
    fn packed_lcs_preserves_scalar_trace_across_word_boundaries() {
        let alphabet = ["a", "b", "c", "d"];
        for len in [1, 2, 63, 64, 65, 127, 129] {
            let old: Vec<_> = (0..len).map(|i| alphabet[(i / 9 + i * 3) % 4]).collect();
            let new: Vec<_> = (0..len + 7)
                .map(|i| alphabet[(i / 5 + i * 2) % 4])
                .collect();
            let mut lengths = vec![vec![0; new.len() + 1]; old.len() + 1];
            for i in (0..old.len()).rev() {
                for j in (0..new.len()).rev() {
                    lengths[i][j] = if old[i] == new[j] {
                        1 + lengths[i + 1][j + 1]
                    } else {
                        lengths[i + 1][j].max(lengths[i][j + 1])
                    };
                }
            }

            let mut actual = Vec::new();
            append_lcs_ops(&old, &new, 0, &mut actual);
            let (mut i, mut j) = (0, 0);
            for op in actual {
                if i < old.len() && j < new.len() && old[i] == new[j] {
                    assert_eq!(op, DiffOp::Equal);
                    i += 1;
                    j += 1;
                } else if j == new.len()
                    || (i < old.len() && lengths[i + 1][j] >= lengths[i][j + 1])
                {
                    assert_eq!(op, DiffOp::Delete(i));
                    i += 1;
                } else {
                    assert_eq!(op, DiffOp::Insert(j));
                    j += 1;
                }
            }
            assert_eq!((i, j), (old.len(), new.len()));
        }
    }
}
