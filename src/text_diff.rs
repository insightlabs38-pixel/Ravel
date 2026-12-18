//! Deterministic bounded text differencing. Oversize is a visible result, not
//! an implicit unbounded allocation or an invented edit count.
use serde::Serialize;
use std::collections::HashMap;

pub(crate) const TEXT_LIMIT: usize = 256 * 1024;
const MATRIX_CELLS: usize = 1_000_000;
const MAX_EDITS: usize = 4_096;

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
    if cells > MATRIX_CELLS {
        return fallback(TextKind::Omitted);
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

fn fallback(kind: TextKind) -> TextDiff {
    TextDiff {
        kind,
        inserted: None,
        deleted: None,
        edits: Vec::new(),
        edits_omitted: true,
    }
}
