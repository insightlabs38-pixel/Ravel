//! Explicit three-way planning for Ravel's normalized pipeline definition.
use super::{MAX_TEXT, Pipeline, Task};
use crate::{
    format::Mode,
    object::ObjectId,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

#[derive(Debug, Serialize)]
pub struct PipelineMergePlan {
    pub base: String,
    pub ours: String,
    pub theirs: String,
    pub path: String,
    pub mode: u8,
    pub pipeline: Option<String>,
    pub toml: Option<String>,
    pub conflicts: Vec<PipelineMergeConflict>,
}

#[derive(Debug, Serialize)]
pub struct PipelineMergeConflict {
    pub subject: String,
    pub reason: &'static str,
    pub detail: Option<String>,
}

impl Repository {
    /// Compare verified committed pipeline files without executing them or writing a resolution.
    pub fn plan_pipeline_merge(
        &self,
        base: &Revision,
        ours: &Revision,
        theirs: &Revision,
        path: &RepoPath,
    ) -> io::Result<PipelineMergePlan> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let base = resolve(self, &tx, base)?;
        let ours = resolve(self, &tx, ours)?;
        let theirs = resolve(self, &tx, theirs)?;
        tx.commit().map_err(sql_error)?;
        let (base_mode, a) = committed(self, base, path)?;
        let (ours_mode, b) = committed(self, ours, path)?;
        let (theirs_mode, c) = committed(self, theirs, path)?;
        let mode = if ours_mode == base_mode {
            theirs_mode
        } else {
            ours_mode
        };
        let (merged, conflicts) = combine(&a, &b, &c);
        let (pipeline, toml) = if let Some((id, text)) = merged {
            (Some(id.to_string()), Some(text))
        } else {
            (None, None)
        };
        Ok(PipelineMergePlan {
            base: base.to_string(),
            ours: ours.to_string(),
            theirs: theirs.to_string(),
            path: path.as_str().into(),
            mode: mode as u8,
            pipeline,
            toml,
            conflicts,
        })
    }
}

fn committed(repo: &Repository, id: ObjectId, path: &RepoPath) -> io::Result<(Mode, Pipeline)> {
    let root = crate::history::load_commit(repo, id)?.root;
    let (mode, blob) = crate::restore::tree_entry(repo, root, path)?
        .filter(|(mode, _)| matches!(*mode, Mode::File | Mode::Executable))
        .ok_or_else(|| {
            invalid("pipeline merge requires an ordinary file in all three revisions")
        })?;
    let size = repo.pool().blob_length(blob)?;
    if size > MAX_TEXT as u64 {
        return Err(invalid("pipeline merge input exceeds 256 KiB"));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    repo.pool().copy_blob_sized(blob, size, &mut bytes)?;
    let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    Ok((mode, Pipeline::parse(text)?))
}

fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}

fn choose<T: Eq + Copy>(base: T, ours: T, theirs: T) -> Result<T, ()> {
    if ours == theirs || theirs == base {
        Ok(ours)
    } else if ours == base {
        Ok(theirs)
    } else {
        Err(())
    }
}

type Combination = (Option<(ObjectId, String)>, Vec<PipelineMergeConflict>);
fn combine(base: &Pipeline, ours: &Pipeline, theirs: &Pipeline) -> Combination {
    let a = tasks(&base.tasks);
    let b = tasks(&ours.tasks);
    let c = tasks(&theirs.tasks);
    let mut conflicts = Vec::new();
    let name = choose(&base.name, &ours.name, &theirs.name).unwrap_or_else(|()| {
        conflicts.push(conflict("pipeline.name", "overlapping_value"));
        &base.name
    });
    let isolated_jobs = choose(base.isolated_jobs, ours.isolated_jobs, theirs.isolated_jobs)
        .unwrap_or_else(|()| {
            conflicts.push(conflict("pipeline.isolated_jobs", "overlapping_value"));
            base.isolated_jobs
        });
    let mut selected = Vec::new();
    let all: BTreeSet<_> = a.keys().chain(b.keys()).chain(c.keys()).copied().collect();
    for key in all {
        let x = a.get(key).copied();
        let y = b.get(key).copied();
        let z = c.get(key).copied();
        match choose(x, y, z) {
            Ok(Some(item)) => selected.push(item.clone()),
            Ok(None) => (),
            Err(()) => conflicts.push(conflict(
                format!("task.{key}"),
                if x.is_none() {
                    "both_added"
                } else if y.is_none() || z.is_none() {
                    "delete_modify"
                } else {
                    "overlapping_task"
                },
            )),
        }
    }
    if !conflicts.is_empty() {
        return (None, conflicts);
    }
    let candidate = Pipeline {
        schema: base.schema,
        name: name.to_owned(),
        isolated_jobs,
        tasks: selected,
    };
    // Combining independently valid tasks can still produce an invalid DAG:
    // detect the interaction with exactly the ordinary normalization and parser.
    let result = candidate.canonical().and_then(|text| {
        let reread = Pipeline::parse(&text)?;
        if reread != candidate {
            return Err(invalid("pipeline merge did not round-trip exactly"));
        }
        Ok((reread.identity()?, text))
    });
    match result {
        Ok(pair) => (Some(pair), conflicts),
        Err(e) => {
            let mut row = conflict("pipeline", "invalid_combination");
            row.detail = Some(e.to_string());
            conflicts.push(row);
            (None, conflicts)
        }
    }
}

fn tasks(input: &[Task]) -> BTreeMap<&str, &Task> {
    input
        .iter()
        .map(|task| (task.name.as_str(), task))
        .collect()
}
fn conflict(subject: impl Into<String>, reason: &'static str) -> PipelineMergeConflict {
    PipelineMergeConflict {
        subject: subject.into(),
        reason,
        detail: None,
    }
}
