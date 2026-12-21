//! A conservative TOML value merge using source spans, not reserialization.
//! Only existing values are moved. Independent wire layout edits are kept
//! from one unambiguous side, rather than discarding comments or order.
use crate::{
    format::Mode,
    merge_state::{FileResolution, MAX_FILE_RESOLUTIONS, MAX_RESOLUTION_BYTES},
    object::ObjectId,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    ops::Range,
};
use toml_edit::{ImDocument, Item, Table};

const MAX_FILE: usize = 256 << 10;
const MAX_VALUES: usize = 8192;
const MAX_DEPTH: usize = 64;
type KeyPath = Vec<String>;

#[derive(Debug, Serialize)]
pub struct TomlMergePlan {
    pub base: String,
    pub ours: String,
    pub theirs: String,
    pub path: String,
    pub mode: u8,
    pub merged: Option<String>,
    pub conflicts: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_conflict: Option<&'static str>,
}

struct Plan {
    merged: Option<String>,
    conflicts: Vec<KeyPath>,
    layout_conflict: Option<&'static str>,
}

struct Layout<'a> {
    input: &'a str,
    ranges: BTreeMap<KeyPath, Range<usize>>,
    order: Vec<KeyPath>,
}

impl<'a> Layout<'a> {
    fn parse(input: &'a str) -> io::Result<Self> {
        if input.len() > MAX_FILE {
            return Err(invalid("TOML value merge exceeds 256 KiB per input"));
        }
        let document = ImDocument::parse(input)
            .map_err(|e| invalid(&format!("TOML input could not be parsed: {e}")))?;
        let mut ranges = BTreeMap::new();
        collect(document.as_table(), &mut Vec::new(), &mut ranges)?;
        let mut order: Vec<_> = ranges.keys().cloned().collect();
        order.sort_unstable_by_key(|key| ranges[key].start);
        let mut previous = 0;
        for key in &order {
            let span = &ranges[key];
            if span.start < previous || span.start >= span.end || input.get(span.clone()).is_none()
            {
                return Err(invalid(
                    "TOML parser returned invalid or overlapping value spans",
                ));
            }
            previous = span.end;
        }
        Ok(Self {
            input,
            ranges,
            order,
        })
    }

    fn values(&self, path: &KeyPath) -> &str {
        &self.input[self.ranges[path].clone()]
    }

    fn outer_chunks(&self) -> impl Iterator<Item = &str> {
        let mut previous = 0;
        self.order
            .iter()
            .map(move |key| {
                let value = &self.ranges[key];
                let range = previous..value.start;
                previous = value.end;
                &self.input[range]
            })
            .chain(std::iter::once_with(move || {
                let from = self.order.last().map_or(0, |key| self.ranges[key].end);
                &self.input[from..]
            }))
    }

    fn same_layout(&self, other: &Self) -> bool {
        self.order == other.order && self.outer_chunks().eq(other.outer_chunks())
    }
}

fn collect(
    table: &Table,
    path: &mut KeyPath,
    ranges: &mut BTreeMap<KeyPath, Range<usize>>,
) -> io::Result<()> {
    if path.len() >= MAX_DEPTH {
        return Err(invalid("TOML value merge exceeds 64 table components"));
    }
    for (key, item) in table.iter() {
        path.push(key.to_owned());
        match item {
            Item::Table(nested) => collect(nested, path, ranges)?,
            Item::Value(value) => {
                if ranges.len() == MAX_VALUES {
                    return Err(invalid("TOML value merge exceeds its value count"));
                }
                let span = value
                    .span()
                    .ok_or_else(|| invalid("TOML value has no exact source span"))?;
                if ranges.insert(path.clone(), span).is_some() {
                    return Err(invalid("TOML parser returned a duplicate canonical key"));
                }
            }
            // Array-of-table membership and order stay opaque in the
            // exact outer layout rather than being aligned heuristically.
            Item::ArrayOfTables(_) => (),
            Item::None => return Err(invalid("TOML parser returned an absent table entry")),
        }
        path.pop();
    }
    Ok(())
}

fn plan_values(base: &str, ours: &str, theirs: &str) -> io::Result<Plan> {
    let [base, ours, theirs] = [
        Layout::parse(base)?,
        Layout::parse(ours)?,
        Layout::parse(theirs)?,
    ];
    let unresolved = |why| Plan {
        merged: None,
        conflicts: Vec::new(),
        layout_conflict: Some(why),
    };
    if !base.ranges.keys().eq(ours.ranges.keys()) || !base.ranges.keys().eq(theirs.ranges.keys()) {
        return Ok(unresolved(
            "key membership changed; leave additions, deletions and renames to ordinary file resolution",
        ));
    }
    let template = if ours.same_layout(&theirs) || theirs.same_layout(&base) {
        &ours
    } else if ours.same_layout(&base) {
        &theirs
    } else {
        return Ok(unresolved(
            "both sides changed text outside values; preserve each edit through ordinary file resolution",
        ));
    };
    let mut selected = BTreeMap::new();
    let mut conflicts = Vec::new();
    for key in base.ranges.keys() {
        let original = base.values(key);
        let local = ours.values(key);
        let incoming = theirs.values(key);
        if local == incoming || incoming == original {
            selected.insert(key.clone(), local);
        } else if local == original {
            selected.insert(key.clone(), incoming);
        } else {
            conflicts.push(key.clone());
        }
    }
    if !conflicts.is_empty() {
        return Ok(Plan {
            merged: None,
            conflicts,
            layout_conflict: None,
        });
    }
    let mut output = String::new();
    let mut stop = 0;
    for key in &template.order {
        let span = &template.ranges[key];
        append_bounded(&mut output, &template.input[stop..span.start])?;
        append_bounded(&mut output, selected[key])?;
        stop = span.end;
    }
    append_bounded(&mut output, &template.input[stop..])?;
    let check = Layout::parse(&output)?;
    if !check.same_layout(template)
        || check
            .ranges
            .keys()
            .any(|key| check.values(key) != selected[key])
    {
        return Err(invalid(
            "patched TOML values did not reparse at the exact keys and layout",
        ));
    }
    Ok(Plan {
        merged: Some(output),
        conflicts,
        layout_conflict: None,
    })
}

fn append_bounded(output: &mut String, text: &str) -> io::Result<()> {
    if text.len() > MAX_FILE.saturating_sub(output.len()) {
        return Err(invalid("TOML merge result exceeds 256 KiB"));
    }
    output.push_str(text);
    Ok(())
}

impl Repository {
    pub fn plan_toml_merge(
        &self,
        base: &Revision,
        ours: &Revision,
        theirs: &Revision,
        path: &RepoPath,
    ) -> io::Result<TomlMergePlan> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let base = resolve(self, &tx, base)?;
        let ours = resolve(self, &tx, ours)?;
        let theirs = resolve(self, &tx, theirs)?;
        tx.commit().map_err(sql_error)?;
        self.toml_at(base, ours, theirs, path)
    }

    fn toml_at(
        &self,
        base: ObjectId,
        ours: ObjectId,
        theirs: ObjectId,
        path: &RepoPath,
    ) -> io::Result<TomlMergePlan> {
        let (a_mode, a) = committed_toml(self, base, path)?;
        let (b_mode, b) = committed_toml(self, ours, path)?;
        let (c_mode, c) = committed_toml(self, theirs, path)?;
        let plan = plan_values(&a, &b, &c)?;
        let mode = if b_mode == a_mode { c_mode } else { b_mode };
        Ok(TomlMergePlan {
            base: base.to_string(),
            ours: ours.to_string(),
            theirs: theirs.to_string(),
            path: path.as_str().to_owned(),
            mode: mode as u8,
            merged: plan.merged,
            conflicts: plan.conflicts,
            layout_conflict: plan.layout_conflict,
        })
    }

    /// Store only fully checked TOML resolutions under the existing merge
    /// transaction. A failure changes no choices or working files.
    pub fn choose_toml_merge_paths(&self, paths: &[RepoPath]) -> io::Result<uuid::Uuid> {
        if paths.is_empty()
            || paths.len() > MAX_FILE_RESOLUTIONS
            || paths.iter().collect::<BTreeSet<_>>().len() != paths.len()
        {
            return Err(invalid(
                "TOML resolution requires 1 to 16 distinct conflict paths",
            ));
        }
        let draft = self
            .pending_merge()?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no merge conflict draft"))?;
        let mut remaining = MAX_RESOLUTION_BYTES;
        let mut staged = Vec::with_capacity(paths.len());
        for path in paths {
            let index = draft
                .conflicts
                .binary_search_by(|row| row.conflict.path.cmp(path))
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::NotFound, "path is not in the merge draft")
                })?;
            let previous = &draft.conflicts[index];
            let plan = self.toml_at(draft.base, draft.ours, draft.theirs, path)?;
            let Some(merged) = plan.merged else {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "{}: {}; no resolution was recorded",
                        path.as_str(),
                        plan.layout_conflict
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!(
                                "TOML values conflict at {:?}",
                                plan.conflicts
                                    .first()
                                    .map(Vec::as_slice)
                                    .unwrap_or_default()
                            ))
                    ),
                ));
            };
            remaining = remaining
                .checked_sub(merged.len())
                .ok_or_else(|| invalid("TOML resolutions exceed the aggregate byte budget"))?;
            let mode = Mode::try_from(plan.mode).map_err(io::Error::other)?;
            staged.push((path, merged, mode, (previous.choice, previous.custom)));
        }
        let resolutions: Vec<_> = staged
            .iter()
            .map(|(path, data, mode, expected)| FileResolution {
                path,
                data: data.as_bytes(),
                mode: *mode,
                expected: Some(*expected),
            })
            .collect();
        self.choose_merge_files(draft.operation, &resolutions)?;
        Ok(draft.operation)
    }
}

fn committed_toml(repo: &Repository, id: ObjectId, path: &RepoPath) -> io::Result<(Mode, String)> {
    let commit = crate::history::load_commit(repo, id)?;
    let (mode, body) = crate::restore::tree_entry(repo, commit.root, path)?.ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "TOML path has no committed file")
    })?;
    if !matches!(mode, Mode::File | Mode::Executable) {
        return Err(invalid(
            "TOML value merge requires an ordinary committed file",
        ));
    }
    let length = repo.pool().blob_length(body)?;
    if length > MAX_FILE as u64 {
        return Err(invalid("TOML value merge exceeds 256 KiB per input"));
    }
    let mut bytes = Vec::with_capacity(length as usize);
    repo.pool().copy_blob_sized(body, length, &mut bytes)?;
    let text = String::from_utf8(bytes).map_err(io::Error::other)?;
    Ok((mode, text))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_committed_values_and_one_exact_reordering_survive_without_reprinting_toml() {
        let a = "[package]\nname = 'p'\nversion = '0.1.0'\ndescription = 'old'\nedition = '2024'\n";
        let b = "[package]\n# Keep this comment with the moved key.\ndescription = 'old'\nname = 'p'\nversion = '0.2.0'\nedition = '2024'\n";
        let c = "[package]\nname = 'p'\nversion = '0.1.0'\ndescription = '''two\nlines'''\nedition = '2024'\n";
        let expected = b.replace("'old'", "'''two\nlines'''");
        assert_eq!(
            plan_values(a, b, c).unwrap().merged.as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(
            plan_values(a, c, b).unwrap().merged.as_deref(),
            Some(expected.as_str())
        );
    }

    #[test]
    fn quoted_dotted_key_does_not_alias_a_key_in_a_nested_table() {
        let a = "\"a.b\" = 1\n[a]\nb = 2\n";
        let b = "\"a.b\" = 3\n[a]\nb = 2\n";
        let c = "\"a.b\" = 1\n[a]\nb = 4\n";
        let actual = plan_values(a, b, c).unwrap().merged.unwrap();
        assert_eq!(actual, "\"a.b\" = 3\n[a]\nb = 4\n");
    }

    #[test]
    fn ambiguity_does_not_drop_comments_keys_or_inline_values() {
        let conflict = plan_values("x = 0\n", "x = 1\n", "x = 2\n").unwrap();
        assert_eq!(conflict.conflicts, vec![vec!["x"]]);
        assert!(conflict.merged.is_none());
        let comment = plan_values("x=0\n", "# first\nx=0\n", "# second\nx=0\n").unwrap();
        assert!(comment.layout_conflict.is_some() && comment.merged.is_none());
        let membership = plan_values("x=0\n", "x=0\ny=1\n", "x=2\n").unwrap();
        assert!(membership.layout_conflict.is_some());
        let inline = plan_values("x={a=1,b=2}\n", "x={a=3,b=2}\n", "x={a=1,b=4}\n").unwrap();
        assert_eq!(inline.conflicts, vec![vec!["x"]]);
        let array_layout = plan_values(
            "x=0\n[[a]]\nb=1\n",
            "x=3\n[[a]]\nb=1\n",
            "x=0\n[[a]]\nb=2\n",
        )
        .unwrap();
        assert_eq!(array_layout.merged.as_deref(), Some("x=3\n[[a]]\nb=2\n"));
        let disputed = plan_values("[[a]]\nb=1\n", "[[a]]\nb=3\n", "[[a]]\nb=2\n").unwrap();
        assert!(disputed.layout_conflict.is_some() && disputed.merged.is_none());
    }
}
