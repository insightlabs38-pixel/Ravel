//! A read-only, conservative three-way plan for exact committed JSON.
use crate::{
    format::Mode,
    json_diff::committed_json,
    merge_state::{FileResolution, MAX_FILE_RESOLUTIONS, MAX_RESOLUTION_BYTES},
    object::ObjectId,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
};

#[derive(Debug, Serialize)]
pub struct JsonMergePlan {
    pub base: String,
    pub ours: String,
    pub theirs: String,
    pub path: String,
    pub merged: Option<Value>,
    pub mode: u8,
    pub conflicts: Vec<JsonConflict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyed_array: Option<JsonArrayRule>,
}

/// An explicit schema assertion for one ordered array in a committed file.
#[derive(Clone, Debug, Serialize)]
pub struct JsonArrayRule {
    pointer: String,
    key: String,
}

impl JsonArrayRule {
    pub fn new(pointer: &str, key: &str) -> io::Result<Self> {
        let valid_tokens = pointer.split('/').skip(1).all(|token| {
            token
                .split('~')
                .skip(1)
                .all(|rest| rest.starts_with(['0', '1']))
        });
        if (!pointer.is_empty() && !pointer.starts_with('/'))
            || !valid_tokens
            || pointer.len() > 4096
            || pointer.chars().any(char::is_control)
            || key.is_empty()
            || key.len() > 256
            || key.chars().any(char::is_control)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid JSON array pointer or key",
            ));
        }
        Ok(Self {
            pointer: pointer.into(),
            key: key.into(),
        })
    }

    fn invalid(&self, reason: &str) -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("keyed JSON array {:?}: {reason}", self.pointer),
        )
    }

    fn checked_rows<'a>(&self, mut value: &'a Value) -> io::Result<Vec<(&'a str, &'a Value)>> {
        for token in self.pointer.split('/').skip(1) {
            let name = token.replace("~1", "/").replace("~0", "~");
            value = value
                .as_object()
                .and_then(|object| object.get(&name))
                .ok_or_else(|| self.invalid("pointer must traverse existing object properties"))?;
        }
        let list = value
            .as_array()
            .ok_or_else(|| self.invalid("pointer does not name an array"))?;
        let mut ids = BTreeSet::new();
        let mut order = Vec::with_capacity(list.len());
        for item in list {
            let id = item
                .as_object()
                .and_then(|object| object.get(&self.key))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| self.invalid("each row needs a nonempty string key"))?;
            if !ids.insert(id) {
                return Err(self.invalid("duplicate row key"));
            }
            order.push((id, item));
        }
        Ok(order)
    }

    fn align<'value>(
        &self,
        [base, ours, theirs]: [&'value Value; 3],
    ) -> io::Result<Option<ArrayAlignment<'_, 'value>>> {
        let base = self.checked_rows(base)?;
        let ours = self.checked_rows(ours)?;
        let theirs = self.checked_rows(theirs)?;
        if base == ours || base == theirs || ours == theirs {
            // All rows were schema-checked. Ordinary three-way equality
            // will select the exact array without inferring an order.
            return Ok(None);
        }
        let disjoint;
        let order = if same_keys(&ours, &theirs) && extends_keys(&base, &ours) {
            &ours
        } else if same_keys(&base, &ours) && extends_keys(&base, &theirs) {
            &theirs
        } else if same_keys(&base, &theirs) && extends_keys(&base, &ours) {
            &ours
        } else if let Some(ordered) = merge_disjoint_insertions(&base, &ours, &theirs) {
            disjoint = ordered;
            &disjoint
        } else if let Some(rows) = align_base_subsets(&base, &ours, &theirs)
            .or_else(|| align_mixed_membership(&base, &ours, &theirs))
        {
            return Ok(Some(ArrayAlignment {
                pointer: &self.pointer,
                rows,
            }));
        } else {
            return Err(self
                .invalid("membership or order changed ambiguously; use ordinary file resolution"));
        };
        // Every chosen position comes from an unchanged base anchor or a
        // single established insertion sequence between two such anchors.
        let sources = [&base, &ours, &theirs];
        let mut offsets = [0; 3];
        let rows = order
            .iter()
            .map(|(id, _)| {
                std::array::from_fn(|side| {
                    let (key, value) = *sources[side].get(offsets[side])?;
                    if key != *id {
                        return None;
                    }
                    offsets[side] += 1;
                    Some(value)
                })
            })
            .collect();
        if offsets
            .into_iter()
            .zip(sources)
            .any(|(n, rows)| n != rows.len())
        {
            return Err(self.invalid("validated row alignment lost a key"));
        }
        Ok(Some(ArrayAlignment {
            pointer: &self.pointer,
            rows,
        }))
    }
}

fn same_keys(a: &[(&str, &Value)], b: &[(&str, &Value)]) -> bool {
    a.iter()
        .map(|(key, _)| key)
        .eq(b.iter().map(|(key, _)| key))
}

fn extends_keys(base: &[(&str, &Value)], next: &[(&str, &Value)]) -> bool {
    let mut base = base.iter().peekable();
    for (key, _) in next {
        if base.peek().is_some_and(|(expected, _)| expected == key) {
            base.next();
        }
    }
    base.peek().is_none()
}

type Row<'a> = (&'a str, &'a Value);

/// Both sides must retain every base key in order. A gap is chosen if one
/// side leaves it empty, or both give the same full order for that gap.
/// Moving a shared insertion between gaps or inventing an interleave in
/// the same gap would need semantic authority that the rule does not have.
fn merge_disjoint_insertions<'a>(
    base: &[Row<'a>],
    ours: &[Row<'a>],
    theirs: &[Row<'a>],
) -> Option<Vec<Row<'a>>> {
    let (mut ours, mut theirs) = (ours, theirs);
    let mut added = BTreeSet::new();
    let mut result = Vec::with_capacity(base.len());
    for anchor in base.iter().copied().map(Some).chain(std::iter::once(None)) {
        let (i, j) = if let Some((key, _)) = anchor {
            (
                ours.iter().position(|row| row.0 == key)?,
                theirs.iter().position(|row| row.0 == key)?,
            )
        } else {
            (ours.len(), theirs.len())
        };
        let left = &ours[..i];
        let right = &theirs[..j];
        let inserted = if left.is_empty() {
            right
        } else if right.is_empty() || same_keys(left, right) {
            left
        } else {
            return None;
        };
        for &row in inserted {
            if !added.insert(row.0) {
                return None;
            }
            result.push(row);
        }
        if let Some(anchor) = anchor {
            result.push(anchor);
            ours = &ours[i + 1..];
            theirs = &theirs[j + 1..];
        }
    }
    Some(result)
}

/// Each side must contain only base keys in their original order. Record
/// absent rows explicitly so a deletion and an independent edit can merge,
/// but a deletion of an edited row still has two competing intents.
fn align_base_subsets<'a>(
    base: &[Row<'a>],
    ours: &[Row<'a>],
    theirs: &[Row<'a>],
) -> Option<Vec<[Option<&'a Value>; 3]>> {
    let mut ours = ours.iter().peekable();
    let mut theirs = theirs.iter().peekable();
    let rows = base
        .iter()
        .map(|(key, value)| {
            let left = if ours.peek().is_some_and(|row| &row.0 == key) {
                ours.next().map(|row| row.1)
            } else {
                None
            };
            let right = if theirs.peek().is_some_and(|row| &row.0 == key) {
                theirs.next().map(|row| row.1)
            } else {
                None
            };
            [Some(*value), left, right]
        })
        .collect();
    (ours.next().is_none() && theirs.next().is_none()).then_some(rows)
}

struct SideProjection<'rows, 'value> {
    retained: Vec<Option<&'value Value>>,
    insertions: BTreeMap<usize, &'rows [Row<'value>]>,
}

/// Return a side's membership in the original base order. An insertion
/// must still have the exact adjacent base anchors (or a true array edge)
/// in the side that made it. A missing anchor on that side could hide more
/// than one intended gap, so it does not yield an inferred order.
fn project_membership<'rows, 'value>(
    positions: &BTreeMap<&str, usize>,
    side: &'rows [Row<'value>],
) -> Option<SideProjection<'rows, 'value>> {
    let mut retained = vec![None; positions.len()];
    let mut insertions = BTreeMap::new();
    let mut next = 0;
    let mut start = 0;
    for (offset, &(key, value)) in side.iter().enumerate() {
        let Some(&position) = positions.get(key) else {
            continue;
        };
        if position < next {
            return None;
        }
        if start < offset {
            if next != position {
                return None;
            }
            insertions.insert(position, &side[start..offset]);
        }
        retained[position] = Some(value);
        next = position + 1;
        start = offset + 1;
    }
    if start < side.len() {
        if next != retained.len() {
            return None;
        }
        insertions.insert(next, &side[start..]);
    }
    Some(SideProjection {
        retained,
        insertions,
    })
}

fn align_mixed_membership<'value>(
    base: &[Row<'value>],
    ours: &[Row<'value>],
    theirs: &[Row<'value>],
) -> Option<Vec<[Option<&'value Value>; 3]>> {
    let positions: BTreeMap<_, _> = base.iter().enumerate().map(|(n, row)| (row.0, n)).collect();
    let ours = project_membership(&positions, ours)?;
    let theirs = project_membership(&positions, theirs)?;
    let mut used = BTreeSet::new();
    let mut merged = Vec::with_capacity(base.len());
    for (gap, anchor) in base
        .iter()
        .map(Some)
        .chain(std::iter::once(None))
        .enumerate()
    {
        let left = ours.insertions.get(&gap).copied().unwrap_or_default();
        let right = theirs.insertions.get(&gap).copied().unwrap_or_default();
        if !left.is_empty() && !right.is_empty() && !same_keys(left, right) {
            return None;
        }
        for index in 0..left.len().max(right.len()) {
            let (a, b) = (left.get(index), right.get(index));
            if !used.insert(a.or(b)?.0) {
                return None;
            }
            merged.push([None, a.map(|row| row.1), b.map(|row| row.1)]);
        }
        if let Some(anchor) = anchor {
            merged.push([Some(anchor.1), ours.retained[gap], theirs.retained[gap]]);
        }
    }
    Some(merged)
}

struct ArrayAlignment<'rule, 'value> {
    pointer: &'rule str,
    rows: Vec<[Option<&'value Value>; 3]>,
}

#[derive(Debug, Serialize)]
pub struct JsonConflict {
    pub pointer: String,
    pub reason: &'static str,
    pub base: JsonSide,
    pub ours: JsonSide,
    pub theirs: JsonSide,
}

#[derive(Debug, Serialize)]
pub struct JsonSide {
    present: bool,
    value: Option<Value>,
}

impl Repository {
    pub fn plan_json_merge(
        &self,
        base: &Revision,
        ours: &Revision,
        theirs: &Revision,
        path: &RepoPath,
    ) -> io::Result<JsonMergePlan> {
        self.plan_json_merge_keyed(base, ours, theirs, path, None)
    }

    pub fn plan_json_merge_keyed(
        &self,
        base: &Revision,
        ours: &Revision,
        theirs: &Revision,
        path: &RepoPath,
        rule: Option<&JsonArrayRule>,
    ) -> io::Result<JsonMergePlan> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let base = resolve(self, &tx, base)?;
        let ours = resolve(self, &tx, ours)?;
        let theirs = resolve(self, &tx, theirs)?;
        tx.commit().map_err(sql_error)?;
        self.json_merge_at(base, ours, theirs, path, rule)
    }

    /// Record selected clean JSON solutions at the exact pending draft.
    /// Any unsupported path or unresolved value leaves every choice unchanged.
    pub fn choose_json_merge_paths(&self, paths: &[RepoPath]) -> io::Result<uuid::Uuid> {
        self.choose_json_merge_paths_keyed(paths, None)
    }

    pub fn choose_json_merge_paths_keyed(
        &self,
        paths: &[RepoPath],
        rule: Option<&JsonArrayRule>,
    ) -> io::Result<uuid::Uuid> {
        if paths.is_empty()
            || paths.len() > MAX_FILE_RESOLUTIONS
            || paths.iter().collect::<BTreeSet<_>>().len() != paths.len()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "JSON resolution needs 1 to 16 distinct conflict paths",
            ));
        }
        let draft = self
            .pending_merge()?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no merge conflict draft"))?;
        let mut planned = Vec::with_capacity(paths.len());
        let mut remaining = MAX_RESOLUTION_BYTES;
        for path in paths {
            let at = draft
                .conflicts
                .binary_search_by(|row| row.conflict.path.cmp(path))
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::NotFound, "path is not in the merge draft")
                })?;
            let previous = &draft.conflicts[at];
            let plan = self
                .json_merge_at(draft.base, draft.ours, draft.theirs, path, rule)
                .map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!("{}: {error}; no resolution was recorded", path.as_str()),
                    )
                })?;
            let Some(value) = plan.merged else {
                let pointer = plan
                    .conflicts
                    .first()
                    .map(|c| c.pointer.as_str())
                    .unwrap_or("");
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "{}: JSON plan has {} conflicting value(s), first at {:?}; no resolution was recorded",
                        path.as_str(),
                        plan.conflicts.len(),
                        pointer,
                    ),
                ));
            };
            let mut output = LimitedOutput {
                bytes: Vec::new(),
                remaining,
            };
            serde_json::to_writer_pretty(&mut output, &value).map_err(io::Error::other)?;
            output.write_all(b"\n")?;
            remaining = output.remaining;
            let mode = Mode::try_from(plan.mode).map_err(io::Error::other)?;
            planned.push((path, output.bytes, mode, (previous.choice, previous.custom)));
        }
        let edits: Vec<_> = planned
            .iter()
            .map(|(path, bytes, mode, previous)| FileResolution {
                path,
                data: bytes,
                mode: *mode,
                expected: Some(*previous),
            })
            .collect();
        self.choose_merge_files(draft.operation, &edits)?;
        Ok(draft.operation)
    }

    fn json_merge_at(
        &self,
        base: ObjectId,
        ours: ObjectId,
        theirs: ObjectId,
        path: &RepoPath,
        rule: Option<&JsonArrayRule>,
    ) -> io::Result<JsonMergePlan> {
        let (base_mode, a) = committed_json(self, base, path)?;
        let (ours_mode, b) = committed_json(self, ours, path)?;
        let (theirs_mode, c) = committed_json(self, theirs, path)?;
        let mode = if ours_mode == base_mode {
            theirs_mode
        } else {
            ours_mode
        };
        let alignment = rule
            .map(|rule| rule.align([&a, &b, &c]))
            .transpose()?
            .flatten();
        let mut conflicts = Vec::new();
        let value = merge(
            Some(&a),
            Some(&b),
            Some(&c),
            "",
            &mut conflicts,
            alignment.as_ref(),
        )?;
        Ok(JsonMergePlan {
            base: base.to_string(),
            ours: ours.to_string(),
            theirs: theirs.to_string(),
            path: path.as_str().to_owned(),
            mode: mode as u8,
            merged: if conflicts.is_empty() { value } else { None },
            conflicts,
            keyed_array: rule.cloned(),
        })
    }
}

struct LimitedOutput {
    bytes: Vec<u8>,
    remaining: usize,
}

impl Write for LimitedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.remaining = self.remaining.checked_sub(bytes.len()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "JSON resolution exceeds the 8 MiB output budget",
            )
        })?;
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn side(value: Option<&Value>) -> JsonSide {
    JsonSide {
        present: value.is_some(),
        value: value.cloned(),
    }
}

fn merge(
    base: Option<&Value>,
    ours: Option<&Value>,
    theirs: Option<&Value>,
    path: &str,
    conflicts: &mut Vec<JsonConflict>,
    alignment: Option<&ArrayAlignment<'_, '_>>,
) -> io::Result<Option<Value>> {
    if path.len() > 4096 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "JSON merge pointer exceeds 4096 bytes",
        ));
    }
    if ours == theirs || theirs == base {
        return Ok(ours.cloned());
    }
    if ours == base {
        return Ok(theirs.cloned());
    }
    if let (Some(Value::Object(a)), Some(Value::Object(b)), Some(Value::Object(c))) =
        (base, ours, theirs)
    {
        let mut merged = Map::new();
        for key in a
            .keys()
            .chain(b.keys())
            .chain(c.keys())
            .collect::<BTreeSet<_>>()
        {
            let pointer = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
            if let Some(child) = merge(
                a.get(key),
                b.get(key),
                c.get(key),
                &pointer,
                conflicts,
                alignment,
            )? {
                merged.insert(key.clone(), child);
            }
        }
        return Ok(Some(Value::Object(merged)));
    }
    if let Some(alignment) = alignment.filter(|rows| rows.pointer == path) {
        // Nested unselected arrays still use the ordinary atomic behavior.
        let mut merged = Vec::with_capacity(alignment.rows.len());
        let mut index = 0;
        for [a, b, c] in alignment.rows.iter().copied() {
            // Drop only settled deletions. Keep the projected row number
            // for an unresolved delete/modify just as for other conflicts.
            if a.is_some() && ((b.is_none() && (c.is_none() || c == a)) || (c.is_none() && b == a))
            {
                continue;
            }
            let pointer = format!("{path}/{index}");
            index += 1;
            let previous = conflicts.len();
            match merge(a, b, c, &pointer, conflicts, None)? {
                Some(value) => merged.push(value),
                None if conflicts.len() > previous => (),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "validated keyed array row has no value",
                    ));
                }
            }
        }
        return Ok(Some(Value::Array(merged)));
    }
    if conflicts.len() >= 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "JSON merge exceeds 1024 conflicts",
        ));
    }
    let reason = if base.is_none() {
        "both_added"
    } else if ours.is_none() || theirs.is_none() {
        "delete_modify"
    } else if ours.is_some_and(Value::is_array) && theirs.is_some_and(Value::is_array) {
        "array_changed"
    } else {
        "overlapping_value"
    };
    conflicts.push(JsonConflict {
        pointer: path.to_owned(),
        reason,
        base: side(base),
        ours: side(ours),
        theirs: side(theirs),
    });
    Ok(None)
}

#[cfg(test)]
mod membership_geometry_tests {
    use super::*;
    use serde_json::json;

    fn document(names: &[&str]) -> Value {
        json!({"rows": names.iter().map(|name| json!({"identity":name})).collect::<Vec<_>>()})
    }

    fn plan(
        base: &Value,
        left: &Value,
        right: &Value,
    ) -> io::Result<(Option<Value>, Vec<JsonConflict>)> {
        let rule = JsonArrayRule::new("/rows", "identity")?;
        let alignment = rule.align([base, left, right])?;
        let mut conflicts = Vec::new();
        let value = merge(
            Some(base),
            Some(left),
            Some(right),
            "",
            &mut conflicts,
            alignment.as_ref(),
        )?;
        Ok((value, conflicts))
    }

    #[test]
    fn original_adjacent_anchors_allow_mixed_edits_without_guessing_at_gaps() {
        let base = document(&["a", "b", "c", "d", "e"]);
        let left = document(&["a", "x", "b", "c", "e"]);
        let right = document(&["a", "b", "d", "y", "e"]);
        for (ours, theirs) in [(&left, &right), (&right, &left)] {
            let (merged, conflicts) = plan(&base, ours, theirs).unwrap();
            assert!(conflicts.is_empty());
            assert_eq!(merged, Some(document(&["a", "x", "b", "y", "e"])));
        }
        for ambiguous in [
            // There were originally two possible gaps around the omitted c.
            document(&["a", "b", "unknown-gap", "d", "e"]),
            // The same new identity would have to appear at two boundaries.
            document(&["a", "b", "d", "x", "e"]),
            // Both sides add different orders inside one original gap.
            document(&["a", "z", "b", "d", "e"]),
            // Neither side has identical array content to the original.
            document(&["b", "a", "d", "e"]),
        ] {
            assert!(plan(&base, &left, &ambiguous).is_err(), "{ambiguous}");
            assert!(plan(&base, &ambiguous, &left).is_err(), "{ambiguous}");
        }
    }
}
