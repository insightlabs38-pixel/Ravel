//! A read-only, conservative three-way plan for exact committed JSON.
use crate::{
    json_diff::committed_json,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::{collections::BTreeSet, io};

#[derive(Debug, Serialize)]
pub struct JsonMergePlan {
    pub base: String,
    pub ours: String,
    pub theirs: String,
    pub path: String,
    pub merged: Option<Value>,
    pub mode: u8,
    pub conflicts: Vec<JsonConflict>,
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
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let base = resolve(self, &tx, base)?;
        let ours = resolve(self, &tx, ours)?;
        let theirs = resolve(self, &tx, theirs)?;
        tx.commit().map_err(sql_error)?;
        let (base_mode, a) = committed_json(self, base, path)?;
        let (ours_mode, b) = committed_json(self, ours, path)?;
        let (theirs_mode, c) = committed_json(self, theirs, path)?;
        let mode = if ours_mode == base_mode {
            theirs_mode
        } else {
            ours_mode
        };
        let mut conflicts = Vec::new();
        let value = merge(Some(&a), Some(&b), Some(&c), "", &mut conflicts)?;
        Ok(JsonMergePlan {
            base: base.to_string(),
            ours: ours.to_string(),
            theirs: theirs.to_string(),
            path: path.as_str().to_owned(),
            mode: mode as u8,
            merged: if conflicts.is_empty() { value } else { None },
            conflicts,
        })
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
            if let Some(child) = merge(a.get(key), b.get(key), c.get(key), &pointer, conflicts)? {
                merged.insert(key.clone(), child);
            }
        }
        return Ok(Some(Value::Object(merged)));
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
