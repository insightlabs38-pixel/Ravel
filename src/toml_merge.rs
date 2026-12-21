//! A conservative TOML value merge using source spans, not reserialization.
//! One exact outer layout contributes its comments, key membership, and
//! ordering. Only known value spans are replaced, without reserialization.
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
use toml_edit::{ArrayOfTables, ImDocument, Item, Table};

const MAX_FILE: usize = 256 << 10;
const MAX_VALUES: usize = 8192;
const MAX_DEPTH: usize = 64;
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum KeyPart {
    Field(String),
    NamedRow(String),
}
type KeyPath = Vec<KeyPart>;
type ArrayNames = BTreeMap<KeyPath, BTreeSet<String>>;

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
    conflicts: Vec<Vec<String>>,
    layout_conflict: Option<&'static str>,
}

struct Layout<'a> {
    input: &'a str,
    ranges: BTreeMap<KeyPath, Range<usize>>,
    order: Vec<KeyPath>,
}

impl<'a> Layout<'a> {
    fn from_document(
        input: &'a str,
        document: &ImDocument<&str>,
        arrays: &BTreeSet<KeyPath>,
    ) -> io::Result<Self> {
        let mut ranges = BTreeMap::new();
        collect(
            document.as_table(),
            &mut Vec::new(),
            &mut ranges,
            arrays,
            false,
        )?;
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

    fn value(&self, path: &KeyPath) -> Option<&str> {
        self.ranges.get(path).map(|span| &self.input[span.clone()])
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

fn parse_document(input: &str) -> io::Result<ImDocument<&str>> {
    if input.len() > MAX_FILE {
        return Err(invalid("TOML value merge exceeds 256 KiB per input"));
    }
    ImDocument::parse(input).map_err(|e| invalid(&format!("TOML input could not be parsed: {e}")))
}

/// A name is only an identity when every row in the array has exactly one
/// distinct, nonempty string name. Unidentified arrays keep their old opaque
/// treatment, including all formatting and comments.
fn row_names(rows: &ArrayOfTables) -> Option<Vec<&str>> {
    let mut seen = BTreeSet::new();
    rows.iter()
        .map(|row| {
            let name = row.get("name")?.as_value()?.as_str()?;
            if name.is_empty() || name.len() > 512 || !seen.insert(name) {
                return None;
            }
            Some(name)
        })
        .collect()
}

fn scan_arrays(table: &Table, path: &mut KeyPath, candidates: &mut ArrayNames) -> io::Result<()> {
    check_depth(path)?;
    for (key, item) in table.iter() {
        path.push(KeyPart::Field(key.to_owned()));
        match item {
            Item::Table(nested) => scan_arrays(nested, path, candidates)?,
            Item::ArrayOfTables(rows) => {
                if let Some(names) = row_names(rows) {
                    if candidates.len() == MAX_VALUES {
                        return Err(invalid("TOML merge exceeds its named array count"));
                    }
                    candidates.insert(
                        path.clone(),
                        names.iter().map(|n| (*n).to_owned()).collect(),
                    );
                    for (row, name) in rows.iter().zip(names) {
                        path.push(KeyPart::NamedRow(name.to_owned()));
                        scan_arrays(row, path, candidates)?;
                        path.pop();
                    }
                }
            }
            _ => (),
        }
        path.pop();
    }
    Ok(())
}

fn check_depth(path: &KeyPath) -> io::Result<()> {
    if path.len() >= MAX_DEPTH {
        return Err(invalid("TOML value merge exceeds 64 table components"));
    }
    Ok(())
}

fn collect(
    table: &Table,
    path: &mut KeyPath,
    ranges: &mut BTreeMap<KeyPath, Range<usize>>,
    arrays: &BTreeSet<KeyPath>,
    named_row: bool,
) -> io::Result<()> {
    check_depth(path)?;
    for (key, item) in table.iter() {
        if named_row && key == "name" {
            // Name bytes remain part of the template, not a separately
            // editable value that could silently repoint a collected span.
            continue;
        }
        path.push(KeyPart::Field(key.to_owned()));
        match item {
            Item::Table(nested) => collect(nested, path, ranges, arrays, false)?,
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
            Item::ArrayOfTables(rows) if arrays.contains(path) => {
                let names = row_names(rows)
                    .ok_or_else(|| invalid("merged TOML changed an aligned array identity"))?;
                for (row, name) in rows.iter().zip(names) {
                    path.push(KeyPart::NamedRow(name.to_owned()));
                    collect(row, path, ranges, arrays, true)?;
                    path.pop();
                }
            }
            Item::ArrayOfTables(_) => (),
            Item::None => return Err(invalid("TOML parser returned an absent table entry")),
        }
        path.pop();
    }
    Ok(())
}

fn display_path(path: &KeyPath) -> Vec<String> {
    path.iter()
        .map(|part| match part {
            KeyPart::Field(key) => key.clone(),
            KeyPart::NamedRow(row) => format!("[name={row:?}]"),
        })
        .collect()
}

fn plan_values(base: &str, ours: &str, theirs: &str) -> io::Result<Plan> {
    let documents = [
        parse_document(base)?,
        parse_document(ours)?,
        parse_document(theirs)?,
    ];
    let mut names = [ArrayNames::new(), ArrayNames::new(), ArrayNames::new()];
    for (document, candidates) in documents.iter().zip(&mut names) {
        scan_arrays(document.as_table(), &mut Vec::new(), candidates)?;
    }
    // Only align named arrays when an existing side supplies the complete
    // membership: one side retains the original identities, or both sides
    // agree. The exact order and comments still come from the one layout
    // accepted below; there is no general array insertion or reordering rule.
    let arrays = names[0]
        .iter()
        .filter(|(path, base)| {
            names[1]
                .get(*path)
                .zip(names[2].get(*path))
                .is_some_and(|(ours, theirs)| ours == theirs || ours == *base || theirs == *base)
        })
        .map(|(path, _)| path.clone())
        .collect();
    let [base, ours, theirs] = [
        Layout::from_document(base, &documents[0], &arrays)?,
        Layout::from_document(ours, &documents[1], &arrays)?,
        Layout::from_document(theirs, &documents[2], &arrays)?,
    ];
    let unresolved = |why| Plan {
        merged: None,
        conflicts: Vec::new(),
        layout_conflict: Some(why),
    };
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
    let all_keys: BTreeSet<_> = base
        .ranges
        .keys()
        .chain(ours.ranges.keys())
        .chain(theirs.ranges.keys())
        .collect();
    for key in all_keys {
        let original = base.value(key);
        let local = ours.value(key);
        let incoming = theirs.value(key);
        let merged = if local == incoming || incoming == original {
            local
        } else if local == original {
            incoming
        } else {
            conflicts.push(display_path(key));
            continue;
        };
        if let Some(value) = merged {
            selected.insert(key, value);
        }
    }
    if !conflicts.is_empty() {
        return Ok(Plan {
            merged: None,
            conflicts,
            layout_conflict: None,
        });
    }
    if !selected.keys().copied().eq(template.ranges.keys()) {
        return Ok(unresolved(
            "resolved key membership does not fit a complete existing layout",
        ));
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
    let document = parse_document(&output)?;
    let check = Layout::from_document(&output, &document, &arrays)?;
    if !check.same_layout(template)
        || check
            .ranges
            .keys()
            .any(|key| check.value(key) != Some(selected[key]))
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
    fn named_pipeline_rows_merge_exact_values_across_one_reordering() {
        let header = "schema=1\nname='release'\nisolated_jobs=2\n";
        let first = "# build the exact site\n[[tasks]]\nname='build'\nargv=['/bin/sh','-ec','printf site > site.html']\noutputs=['site.html']\ntimeout_seconds=10\n";
        let second = "# keep the verification last in the dependency graph\n[[tasks]]\nname='verify'\nneeds=['build']\nargv=['/bin/sh','-ec','test -s site.html']\ntimeout_seconds=12\n";
        let later_build = first.replace("=10", " = 30");
        let stronger_verify = second.replace(
            "test -s site.html",
            "test -s site.html && test -r site.html",
        );
        let base = format!("{header}{first}{second}");
        let ours = format!("{header}{second}{later_build}");
        let theirs = format!("{header}{first}{stronger_verify}");
        let expected = format!("{header}{stronger_verify}{later_build}");
        let merged = plan_values(&base, &ours, &theirs).unwrap().merged.unwrap();
        assert_eq!(merged, expected);
        assert!(crate::pipeline::Pipeline::parse(&merged).is_ok());
        assert_eq!(
            plan_values(&base, &theirs, &ours).unwrap().merged.unwrap(),
            expected
        );
        let same_field = base.replace("=10", "=20");
        let conflict = plan_values(&base, &ours, &same_field).unwrap();
        assert!(conflict.merged.is_none());
        assert_eq!(
            conflict.conflicts,
            vec![vec!["tasks", "[name=\"build\"]", "timeout_seconds"]]
        );
    }

    #[test]
    fn named_rows_do_not_guess_membership_or_align_duplicates() {
        let base = "[[tasks]]\nname='a'\nx=1\n[[tasks]]\nname='b'\nx=2\n";
        let rename = base.replace("name='a'", "name='c'");
        let update = base.replace("x=1", "x=3");
        assert!(
            plan_values(base, &rename, &update)
                .unwrap()
                .merged
                .is_none()
        );
        let duplicate = base.replace("name='b'", "name='a'");
        let left = duplicate.replace("x=1", "x=3");
        let right = duplicate.replace("x=2", "x=4");
        assert!(
            plan_values(&duplicate, &left, &right)
                .unwrap()
                .merged
                .is_none()
        );
        assert_eq!(
            plan_values(base, &rename, base).unwrap().merged.as_deref(),
            Some(rename.as_str())
        );
    }

    #[test]
    fn one_named_membership_change_reuses_the_complete_template_and_preserves_comments() {
        let first = "# keep the build comment\n[[tasks]]\nname = 'build'\ntimeout = 10\n";
        let dropped = "# old optional task\n[[tasks]]\nname = 'old'\ntimeout = 15\n";
        let added = "# newly reviewed task\n[[tasks]]\nname = 'verify'\ntimeout = 20\n";
        let base = format!("{first}{dropped}");
        let structure = format!("{first}{added}");
        let value = base.replace("timeout = 10", "timeout = 30");
        let expected = structure.replace("timeout = 10", "timeout = 30");
        for (left, right) in [(&structure, &value), (&value, &structure)] {
            assert_eq!(
                plan_values(&base, left, right).unwrap().merged.as_deref(),
                Some(expected.as_str())
            );
        }
        let modify_removed = base.replace("timeout = 15", "timeout = 40");
        let conflict = plan_values(&base, &structure, &modify_removed).unwrap();
        assert!(conflict.merged.is_none());
        assert_eq!(
            conflict.conflicts,
            vec![vec!["tasks", "[name=\"old\"]", "timeout"]]
        );
        let different_layout = format!("{dropped}{first}");
        assert!(
            plan_values(&base, &structure, &different_layout)
                .unwrap()
                .layout_conflict
                .is_some()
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
        assert_eq!(membership.merged.as_deref(), Some("x=2\ny=1\n"));
        let both_new = plan_values("x=0\n", "x=0\ny=1\n", "x=0\nz=2\n").unwrap();
        assert!(both_new.layout_conflict.is_some() && both_new.merged.is_none());
        let modified_delete = plan_values("x=0\ny=1\n", "x=0\n", "x=0\ny=2\n").unwrap();
        assert_eq!(modified_delete.conflicts, vec![vec!["y"]]);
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
