//! Structured line changes for reviewing a redacted SOP before publication.

use std::collections::{HashMap, HashSet};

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

/// Store one LCS growth bit per old line, in reverse order so each bit describes
/// a suffix. Each machine-word update covers 64 old lines. Rows cost
/// O(new.len() * ceil(old.len() / 64)) word operations and storage.
fn append_lcs_ops(old: &[&str], new: &[&str], offset: usize, operations: &mut Vec<DiffOp>) {
    const BITS: usize = u64::BITS as usize;
    let masks: Vec<_> = old
        .rchunks(BITS)
        .map(|block| {
            let mut masks = HashMap::new();
            for (bit, &line) in block.iter().rev().enumerate() {
                *masks.entry(line).or_insert(0u64) |= 1u64 << bit;
            }
            masks
        })
        .collect();

    let words = masks.len();
    let mut state = vec![0u64; words];
    let mut rows = Vec::with_capacity(new.len() * words);
    for &line in new.iter().rev() {
        // Bit-parallel LCS recurrence. Subtraction selects the first match in
        // each gap between growth bits. Both carry chains cross word boundaries.
        let (mut carry, mut borrow) = (1u64, false);
        for (word, masks) in state.iter_mut().zip(&masks) {
            let candidates = *word | masks.get(line).copied().unwrap_or(0);
            let shifted = (*word << 1) | carry;
            carry = *word >> (BITS - 1);
            let (delta, first_borrow) = candidates.overflowing_sub(shifted);
            let (delta, second_borrow) = delta.overflowing_sub(u64::from(borrow));
            borrow = first_borrow || second_borrow;
            *word = candidates & !delta;
        }
        rows.extend_from_slice(&state);
    }

    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if old[i] == new[j] {
            operations.push(DiffOp::Equal);
            i += 1;
            j += 1;
        } else {
            let bit = old.len() - 1 - i;
            let word = rows[(new.len() - 1 - j) * words + bit / BITS];
            // Deleting wins ties whenever removing old[i] preserves the LCS length.
            if word & (1u64 << (bit % BITS)) == 0 {
                operations.push(DiffOp::Delete(offset + i));
                i += 1;
            } else {
                operations.push(DiffOp::Insert(offset + j));
                j += 1;
            }
        }
    }
    operations.extend((offset + i..offset + old.len()).map(DiffOp::Delete));
    operations.extend((offset + j..offset + new.len()).map(DiffOp::Insert));
}

pub(super) fn diff_line_changes(before: &str, after: &str) -> (Vec<SopLineDiff>, usize) {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    // Equal leading lines are always consumed before the deletion tie-break.
    let prefix = old_lines
        .iter()
        .zip(&new_lines)
        .take_while(|(a, b)| a == b)
        .count();
    let old = &old_lines[prefix..];
    let new = &new_lines[prefix..];
    let mut suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    if suffix > 0 {
        // A repeated line in the edit could match the common tail earlier. Keep
        // that tail in the LCS calculation to preserve the exact line numbers.
        let edited: HashSet<_> = old[..old.len() - suffix]
            .iter()
            .chain(&new[..new.len() - suffix])
            .copied()
            .collect();
        if old[old.len() - suffix..]
            .iter()
            .any(|line| edited.contains(line))
        {
            suffix = 0;
        }
    }
    let old = &old[..old.len() - suffix];
    let new = &new[..new.len() - suffix];
    let mut operations = Vec::with_capacity(old.len() + new.len());
    let old_set: HashSet<_> = old.iter().copied().collect();
    if !new.iter().any(|line| old_set.contains(line)) {
        operations.extend((prefix..prefix + old.len()).map(DiffOp::Delete));
        operations.extend((prefix..prefix + new.len()).map(DiffOp::Insert));
    } else {
        append_lcs_ops(old, new, prefix, &mut operations);
    }

    let mut changes = Vec::new();
    let mut unchanged = prefix + suffix;
    let mut operation_index = 0usize;
    while operation_index < operations.len() {
        if matches!(operations[operation_index], DiffOp::Equal) {
            unchanged += 1;
            operation_index += 1;
            continue;
        }

        let mut deleted = Vec::new();
        let mut inserted = Vec::new();
        while operation_index < operations.len() {
            match operations[operation_index] {
                DiffOp::Equal => break,
                DiffOp::Delete(index) => {
                    deleted.push(index);
                    operation_index += 1;
                }
                DiffOp::Insert(index) => {
                    inserted.push(index);
                    operation_index += 1;
                }
            }
        }

        let paired = deleted.len().min(inserted.len());
        for pair_index in 0..paired {
            let old_line = deleted[pair_index];
            let new_line = inserted[pair_index];
            changes.push(SopLineDiff {
                line_no: new_line + 1,
                old_line_no: Some(old_line + 1),
                new_line_no: Some(new_line + 1),
                change: SopLineChange::Modified,
                before: Some(old_lines[old_line].to_string()),
                after: Some(new_lines[new_line].to_string()),
            });
        }
        for old_line in deleted.iter().skip(paired) {
            changes.push(SopLineDiff {
                line_no: *old_line + 1,
                old_line_no: Some(*old_line + 1),
                new_line_no: None,
                change: SopLineChange::Removed,
                before: Some(old_lines[*old_line].to_string()),
                after: None,
            });
        }
        for new_line in inserted.iter().skip(paired) {
            changes.push(SopLineDiff {
                line_no: *new_line + 1,
                old_line_no: None,
                new_line_no: Some(*new_line + 1),
                change: SopLineChange::Added,
                before: None,
                after: Some(new_lines[*new_line].to_string()),
            });
        }
    }

    (changes, unchanged)
}

#[cfg(test)]
mod tests {
    use super::*;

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
