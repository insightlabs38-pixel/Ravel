//! Deterministic bounded text differencing. Oversize is a visible result, not
//! an implicit unbounded allocation or an invented edit count.
use serde::Serialize;
use std::collections::HashMap;

pub(crate) const TEXT_LIMIT: usize = 256 * 1024;
const MATRIX_CELLS: usize = 1_000_000;
const MAX_EDITS: usize = 4_096;
const SPARSE_DISTANCE: usize = 128;
const SPARSE_WIDTH: usize = 2 * SPARSE_DISTANCE + 3;
const SPARSE_STEPS: usize = 1_000_000;
const STAT_PROBE_DISTANCE: usize = 16;
const STAT_PROBE_MIN_CELLS: usize = 65_536;

#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextKind {
    Text,
    Binary,
    Omitted,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EditKind {
    Remove,
    Add,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct Edit {
    pub kind: EditKind,
    pub line: usize,
    /// Kept byte-exact, including a trailing newline when present.
    pub text: String,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct TextDiff {
    pub kind: TextKind,
    pub inserted: Option<usize>,
    pub deleted: Option<usize>,
    pub edits: Vec<Edit>,
    pub edits_omitted: bool,
}

pub fn compare_lines(old: Option<&[u8]>, new: Option<&[u8]>, include_edits: bool) -> TextDiff {
    line_comparison::<false>(old, new, include_edits)
}

pub(crate) fn compare_review_lines(
    old: Option<&[u8]>,
    new: Option<&[u8]>,
    include_edits: bool,
) -> TextDiff {
    line_comparison::<true>(old, new, include_edits)
}

fn line_comparison<const SPARSE_REVIEW: bool>(
    old: Option<&[u8]>,
    new: Option<&[u8]>,
    include_edits: bool,
) -> TextDiff {
    let (Some(old), Some(new)) = (old, new) else {
        return fallback(TextKind::Omitted);
    };
    if old.len() > TEXT_LIMIT || new.len() > TEXT_LIMIT {
        return fallback(TextKind::Omitted);
    }
    let (Ok(old), Ok(new)) = (std::str::from_utf8(old), std::str::from_utf8(new)) else {
        return fallback(TextKind::Binary);
    };
    if old.contains('\0') || new.contains('\0') {
        return fallback(TextKind::Binary);
    }
    let old: Vec<_> = old.split_inclusive('\n').collect();
    let new: Vec<_> = new.split_inclusive('\n').collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old = &old[prefix..old.len() - suffix];
    let new = &new[prefix..new.len() - suffix];
    let columns = new.len() + 1;
    let Some(cells) = (old.len() + 1).checked_mul(columns) else {
        return fallback(TextKind::Omitted);
    };
    if cells > MATRIX_CELLS && (!SPARSE_REVIEW || old.len().abs_diff(new.len()) > SPARSE_DISTANCE) {
        return fallback(TextKind::Omitted);
    }
    if !include_edits && (old.is_empty() || new.is_empty()) {
        return exact_counts(old.len(), new.len(), 0);
    }
    let mut edits = Vec::new();
    let mut inserted = 0;
    let mut deleted = 0;
    // Reuse the same bounded LCS table for exact stable matches and stats.
    // Intern lines so table filling has constant-size comparisons.
    let mut intern = HashMap::new();
    let mut next = 0u32;
    let ids: Vec<u32> = old
        .iter()
        .chain(new)
        .map(|&line| {
            *intern.entry(line).or_insert_with(|| {
                next += 1;
                next
            })
        })
        .collect();
    let (a, b) = ids.split_at(old.len());
    if cells > MATRIX_CELLS {
        return sparse_edits(
            (a, b),
            (old, new),
            prefix,
            include_edits,
            SPARSE_DISTANCE,
            SPARSE_STEPS,
        )
        .unwrap_or_else(|| fallback(TextKind::Omitted));
    }
    if SPARSE_REVIEW
        && !include_edits
        && cells >= STAT_PROBE_MIN_CELLS
        && a.len().abs_diff(b.len()) <= STAT_PROBE_DISTANCE
    {
        // Stats need only the shortest distance, not the original matrix
        // script order. Keep failed probes cheap on dense edits.
        if let Some(stats) = sparse_edits(
            (a, b),
            (old, new),
            prefix,
            false,
            STAT_PROBE_DISTANCE,
            cells / 8,
        ) {
            return stats;
        }
    }
    if !include_edits {
        // Counts need just the length, not a traceback or tie ordering.
        // Keep the same admission bounds and exact sparse fallback above.
        let retained = if cells >= STAT_PROBE_MIN_CELLS && a.len().min(b.len()) >= 64 {
            lcs_length_words(a, b)
        } else {
            lcs_length(a, b)
        };
        return exact_counts(a.len(), b.len(), retained);
    }
    let mut table = vec![0u32; cells];
    if !a.is_empty() && !b.is_empty() {
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                let position = i * columns + j;
                table[position] = if a[i] == b[j] {
                    1 + table[position + columns + 1]
                } else {
                    table[position + columns].max(table[position + 1])
                };
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
        } else if i < a.len()
            && (j == b.len() || table[(i + 1) * columns + j] >= table[i * columns + j + 1])
        {
            deleted += 1;
            if include_edits && edits.len() < MAX_EDITS {
                edits.push(Edit {
                    kind: EditKind::Remove,
                    line: prefix + i + 1,
                    text: old[i].to_owned(),
                });
            }
            i += 1;
        } else {
            inserted += 1;
            if include_edits && edits.len() < MAX_EDITS {
                edits.push(Edit {
                    kind: EditKind::Add,
                    line: prefix + j + 1,
                    text: new[j].to_owned(),
                });
            }
            j += 1;
        }
    }
    let edits_omitted = include_edits && inserted + deleted > MAX_EDITS;
    if edits_omitted {
        edits.clear();
    }
    TextDiff {
        kind: TextKind::Text,
        inserted: Some(inserted),
        deleted: Some(deleted),
        edits,
        edits_omitted,
    }
}

fn exact_counts(old: usize, new: usize, retained: usize) -> TextDiff {
    TextDiff {
        kind: TextKind::Text,
        inserted: Some(new - retained),
        deleted: Some(old - retained),
        edits: Vec::new(),
        edits_omitted: false,
    }
}

fn lcs_length(a: &[u32], b: &[u32]) -> usize {
    let (rows, columns) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    if columns.is_empty() {
        return 0;
    }
    let mut previous = vec![0u32; columns.len()];
    for &row in rows {
        let mut diagonal = 0;
        let mut left = 0;
        for (&column, cell) in columns.iter().zip(&mut previous) {
            let above = *cell;
            left = if row == column {
                diagonal + 1
            } else {
                left.max(above)
            };
            diagonal = above;
            *cell = left;
        }
    }
    previous.last().copied().unwrap_or(0) as usize
}

fn lcs_length_words(a: &[u32], b: &[u32]) -> usize {
    let (rows, columns) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let words = columns.len().div_ceil(64);
    if words == 0 || columns.len() * words > (128 << 10) / std::mem::size_of::<u64>() {
        return lcs_length(a, b);
    }

    // Positions where extending the column prefix increases the LCS length.
    // Treat the words as one unsigned bit string. Shift carry and subtract
    // borrow must propagate from one low word into the next one.
    let mut alphabet = HashMap::new();
    let mut matches = Vec::<u64>::with_capacity(columns.len() * words);
    for (column, &id) in columns.iter().enumerate() {
        let start = *alphabet.entry(id).or_insert_with(|| {
            let start = matches.len();
            matches.resize(start + words, 0);
            start
        });
        matches[start + column / 64] |= 1 << (column % 64);
    }
    let mut state = vec![0u64; words];
    for &id in rows {
        let Some(&start) = alphabet.get(&id) else {
            continue; // A row symbol absent from the columns changes no prefix.
        };
        let mut shift = 1;
        let mut borrow = false;
        for (word, &symbol) in state.iter_mut().zip(&matches[start..start + words]) {
            let old = *word;
            let union = symbol | old;
            let shifted = (old << 1) | shift;
            shift = old >> 63;
            let (diff, carry) = union.overflowing_sub(shifted);
            let (diff, carry_in) = diff.overflowing_sub(u64::from(borrow));
            borrow = carry || carry_in;
            *word = union & !diff;
        }
    }
    state.iter().map(|word| word.count_ones() as usize).sum()
}

#[derive(Clone, Copy, Default)]
struct SparseStep {
    x: i32,
    y: i32,
    inserted: bool,
}

/// Bounded shortest edit frontier for a wide comparison with sparse changes.
/// The normal matrix path retains all of its existing tie ordering.
fn sparse_edits(
    (old_ids, new_ids): (&[u32], &[u32]),
    (old_lines, new_lines): (&[&str], &[&str]),
    prefix: usize,
    patch: bool,
    max_distance: usize,
    max_steps: usize,
) -> Option<TextDiff> {
    let n = old_ids.len() as i32;
    let m = new_ids.len() as i32;
    let center = SPARSE_DISTANCE as i32 + 1;
    let slot = |diagonal: i32| (center + diagonal) as usize;
    let mut previous = [-1; SPARSE_WIDTH];
    // Optional traceback records a chosen edit endpoint per diagonal, not
    // every matched line or every cell in the comparison.
    let mut trace = patch.then(Vec::new);
    let mut work = 0;
    let mut first = 0;
    while first < n && first < m && old_ids[first as usize] == new_ids[first as usize] {
        first += 1;
        work += 1;
    }
    if work > max_steps {
        return None;
    }
    previous[slot(0)] = first;
    if first == n && first == m {
        return Some(TextDiff {
            kind: TextKind::Text,
            inserted: Some(0),
            deleted: Some(0),
            edits: Vec::new(),
            edits_omitted: false,
        });
    }
    let valid = |x, y| (0..=n).contains(&x) && (0..=m).contains(&y);
    for distance in 1..=max_distance.min(SPARSE_DISTANCE) as i32 {
        let mut current = [-1; SPARSE_WIDTH];
        let mut steps = [SparseStep::default(); SPARSE_WIDTH];
        let mut solved = false;
        for diagonal in (-distance..=distance).step_by(2) {
            let add = previous[slot(diagonal + 1)];
            let remove_from = previous[slot(diagonal - 1)];
            let remove = remove_from + 1;
            let can_add = add >= 0 && valid(add, add - diagonal);
            let can_remove = remove_from >= 0 && valid(remove, remove - diagonal);
            let inserted = can_add && (!can_remove || add >= remove);
            let mut x = match (inserted, can_remove) {
                (true, _) => add,
                (false, true) => remove,
                _ => continue,
            };
            let mut y = x - diagonal;
            steps[slot(diagonal)] = SparseStep { x, y, inserted };
            loop {
                work += 1;
                if work > max_steps {
                    return None;
                }
                if x == n || y == m || old_ids[x as usize] != new_ids[y as usize] {
                    break;
                }
                x += 1;
                y += 1;
            }
            current[slot(diagonal)] = x;
            if x == n && y == m {
                solved = true;
                break;
            }
        }
        if let Some(trace) = &mut trace {
            trace.push(steps);
        }
        if solved {
            let deleted = ((distance + n - m) / 2) as usize;
            let mut edits = Vec::new();
            if let Some(trace) = trace {
                let (mut x, mut y) = (n, m);
                for steps in trace.iter().rev() {
                    let edit = steps[slot(x - y)];
                    x = edit.x;
                    y = edit.y;
                    if edit.inserted {
                        edits.push(Edit {
                            kind: EditKind::Add,
                            line: prefix + y as usize,
                            text: new_lines[y as usize - 1].to_owned(),
                        });
                        y -= 1;
                    } else {
                        edits.push(Edit {
                            kind: EditKind::Remove,
                            line: prefix + x as usize,
                            text: old_lines[x as usize - 1].to_owned(),
                        });
                        x -= 1;
                    }
                }
                edits.reverse();
            }
            return Some(TextDiff {
                kind: TextKind::Text,
                inserted: Some(distance as usize - deleted),
                deleted: Some(deleted),
                edits,
                edits_omitted: false,
            });
        }
        previous = current;
    }
    None
}

fn fallback(kind: TextKind) -> TextDiff {
    TextDiff {
        kind,
        inserted: None,
        deleted: None,
        edits: Vec::new(),
        edits_omitted: true,
    }
}

#[cfg(test)]
mod sparse_tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn check_application(old: &[&str], new: &[&str], diff: &TextDiff) {
        let mut removed = BTreeSet::new();
        let mut added = BTreeMap::new();
        for edit in &diff.edits {
            match edit.kind {
                EditKind::Remove => {
                    assert_eq!(old[edit.line - 1], edit.text);
                    assert!(removed.insert(edit.line));
                }
                EditKind::Add => {
                    assert_eq!(new[edit.line - 1], edit.text);
                    assert!(added.insert(edit.line, edit.text.as_str()).is_none());
                }
            }
        }
        assert_eq!(diff.deleted, Some(removed.len()));
        assert_eq!(diff.inserted, Some(added.len()));
        let mut retained = old
            .iter()
            .enumerate()
            .filter_map(|(i, line)| (!removed.contains(&(i + 1))).then_some(*line));
        let replayed: Vec<_> = (1..=new.len())
            .map(|i| {
                if let Some(line) = added.get(&i) {
                    *line
                } else {
                    retained.next().unwrap()
                }
            })
            .collect();
        assert_eq!(replayed, new);
        assert!(retained.next().is_none());
    }

    #[test]
    fn stats_rows_match_stable_edits_on_repetitions_and_dense_boundary() {
        let tokens = ["a\n", "b\n", "c\n"];
        let mut all = Vec::new();
        for length in 0u32..=4 {
            for mut sequence in 0..3usize.pow(length) {
                let mut text = String::new();
                for _ in 0..length {
                    text.push_str(tokens[sequence % tokens.len()]);
                    sequence /= tokens.len();
                }
                all.push(text);
            }
        }
        let compare = |a: &[u8], b: &[u8]| {
            let stats = compare_review_lines(Some(a), Some(b), false);
            let full = compare_review_lines(Some(a), Some(b), true);
            assert_eq!(stats.kind, full.kind);
            assert_eq!(stats.inserted, full.inserted);
            assert_eq!(stats.deleted, full.deleted);
            assert!(stats.edits.is_empty());
            assert_eq!(stats.edits_omitted, stats.kind != TextKind::Text);
        };
        for a in &all {
            for b in &all {
                compare(a.as_bytes(), b.as_bytes());
            }
        }
        use std::fmt::Write as _;
        let mut dense_a = String::new();
        let mut dense_b = String::new();
        for i in 0..999 {
            writeln!(dense_a, "a-{i}").unwrap();
            writeln!(dense_b, "b-{i}").unwrap();
        }
        compare(dense_a.as_bytes(), dense_b.as_bytes());
        compare(dense_a.as_bytes(), b"a-998");
        compare(b"a-998", dense_b.as_bytes());
        compare(b"\xff", b"invalid input");
        compare(b"null\0", b"binary");
        let unbounded = [b'x'; TEXT_LIMIT + 1];
        compare(&unbounded, b"over the input bound");
    }

    #[test]
    fn word_length_keeps_carries_and_padding_correct_for_varied_alphabets() {
        fn random_lines(state: &mut u64, length: usize, alphabet: u32) -> Vec<u32> {
            (0..length)
                .map(|_| {
                    *state ^= *state << 13;
                    *state ^= *state >> 7;
                    *state ^= *state << 17;
                    (*state >> 32) as u32 % alphabet
                })
                .collect()
        }
        let mut seed = 0xe415_3fca_852c_9461;
        for a in [0, 1, 63, 64, 65, 127, 128, 129, 191, 255, 300] {
            for b in [0, 1, 63, 64, 65, 127, 128, 129, 191, 257] {
                for alphabet in [1, 2, 7, 31, 257, 1024] {
                    let rows = random_lines(&mut seed, a, alphabet);
                    let columns = random_lines(&mut seed, b, alphabet);
                    let want = lcs_length(&rows, &columns);
                    assert_eq!(
                        lcs_length_words(&rows, &columns),
                        want,
                        "{a} × {b}, alphabet {alphabet}"
                    );
                    assert_eq!(lcs_length_words(&columns, &rows), want);
                }
            }
        }
        assert_eq!(lcs_length_words(&vec![0; 999], &vec![1; 999]), 0);
    }

    #[test]
    fn large_sparse_file_produces_exact_line_numbers_and_can_replay_edits() {
        let source: Vec<_> = (0..6_000).map(|n| format!("line-{n:05}\n")).collect();
        let before: Vec<_> = source.iter().map(String::as_str).collect();
        let mut after = before.clone();
        after[10] = "replaced\n";
        after.remove(2_550);
        after.insert(3_101, "inserted one\n");
        after.insert(4_601, "inserted two\n");
        let a = before.concat();
        let b = after.concat();
        let patch = compare_review_lines(Some(a.as_bytes()), Some(b.as_bytes()), true);
        assert_eq!(patch.kind, TextKind::Text);
        assert!(!patch.edits_omitted);
        assert_eq!(patch.inserted, Some(3));
        assert_eq!(patch.deleted, Some(2));
        check_application(&before, &after, &patch);
        assert_eq!(
            compare_lines(Some(a.as_bytes()), Some(b.as_bytes()), true).kind,
            TextKind::Omitted
        );
        let stats = compare_review_lines(Some(a.as_bytes()), Some(b.as_bytes()), false);
        assert_eq!((stats.inserted, stats.deleted), (Some(3), Some(2)));
        assert!(stats.edits.is_empty());
    }

    #[test]
    fn dense_oversized_distance_still_refuses_to_invent_counts() {
        let a = "genuinely different before\n".repeat(2_048);
        let b = "genuinely different after\n".repeat(2_048);
        let result = compare_review_lines(Some(a.as_bytes()), Some(b.as_bytes()), true);
        assert_eq!(result.kind, TextKind::Omitted);
        assert_eq!((result.inserted, result.deleted), (None, None));
        assert!(result.edits.is_empty());
        assert!(result.edits_omitted);
    }

    #[test]
    fn sparse_frontier_matches_lcs_distance_for_small_random_sequences() {
        let alphabet = ["a\n", "b\n", "c\n", "d\n"];
        let mut seed = 0x1439b388u32;
        for n in 0..1200 {
            let mut random = |len| {
                (0..len)
                    .map(|_| {
                        seed ^= seed << 13;
                        seed ^= seed >> 17;
                        seed ^= seed << 5;
                        seed % 4
                    })
                    .collect::<Vec<_>>()
            };
            let a = random(n % 35);
            let b = random((n * 17) % 33);
            let a_lines: Vec<_> = a.iter().map(|&id| alphabet[id as usize]).collect();
            let b_lines: Vec<_> = b.iter().map(|&id| alphabet[id as usize]).collect();
            let before = a_lines.concat();
            let after = b_lines.concat();
            let baseline = compare_lines(Some(before.as_bytes()), Some(after.as_bytes()), true);
            let sparse = sparse_edits(
                (&a, &b),
                (&a_lines, &b_lines),
                0,
                true,
                SPARSE_DISTANCE,
                SPARSE_STEPS,
            )
            .unwrap();
            assert_eq!(
                (baseline.inserted, baseline.deleted),
                (sparse.inserted, sparse.deleted)
            );
            check_application(&a_lines, &b_lines, &sparse);
        }
    }
}

#[cfg(test)]
mod stat_probe_tests {
    use super::*;
    use std::{hint::black_box, time::Instant};

    fn sample(dense: bool) -> (Vec<u8>, Vec<u8>) {
        let old: Vec<_> = (0..720).map(|n| format!("old-{n:04}\n")).collect();
        let mut new = old.clone();
        if dense {
            for (n, line) in new.iter_mut().enumerate() {
                *line = format!("dense-{n:04}\n");
            }
        } else {
            new[5] = "changed at left\n".into();
            new[710] = "changed at right\n".into();
        }
        (old.concat().into_bytes(), new.concat().into_bytes())
    }

    #[test]
    fn brief_stat_probe_keeps_exact_sparse_and_dense_matrix_results() {
        for dense in [false, true] {
            let (a, b) = sample(dense);
            let expected = compare_lines(Some(&a), Some(&b), false);
            let result = compare_review_lines(Some(&a), Some(&b), false);
            assert_eq!(result, expected);
            assert_eq!(result.inserted, Some(if dense { 720 } else { 2 }));
            assert_eq!(result.deleted, result.inserted);
            assert!(result.edits.is_empty() && !result.edits_omitted);
        }
    }

    #[test]
    #[ignore = "bounded stats probe A/B holdout"]
    fn stat_probe_comparison() {
        for dense in [false, true] {
            let (a, b) = sample(dense);
            let expected = compare_lines(Some(&a), Some(&b), false);
            for n in 0..8 {
                let time = |stock: bool| {
                    let start = Instant::now();
                    let result = black_box(if stock {
                        compare_lines(Some(&a), Some(&b), false)
                    } else {
                        compare_review_lines(Some(&a), Some(&b), false)
                    });
                    let elapsed = start.elapsed().as_micros();
                    assert_eq!(result, expected);
                    elapsed
                };
                let (a, b) = if n % 2 == 0 {
                    (time(true), time(false))
                } else {
                    let b = time(false);
                    (time(true), b)
                };
                println!("{dense},{n},{a},{b}");
            }
        }
    }
}
