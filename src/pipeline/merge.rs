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
    let isolated_checkout = choose(
        base.isolated_checkout,
        ours.isolated_checkout,
        theirs.isolated_checkout,
    )
    .unwrap_or_else(|()| {
        conflicts.push(conflict("pipeline.isolated_checkout", "overlapping_value"));
        base.isolated_checkout
    });
    let resource_capacity = choose(
        base.resource_capacity,
        ours.resource_capacity,
        theirs.resource_capacity,
    )
    .unwrap_or_else(|()| {
        conflicts.push(conflict("pipeline.resource_capacity", "overlapping_value"));
        base.resource_capacity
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
            Err(()) => match (x, y, z) {
                (Some(x), Some(y), Some(z)) if same_execution(x, y) && same_execution(x, z) => {
                    let mark = conflicts.len();
                    let env = merge_environment(key, x, y, z, &mut conflicts);
                    if conflicts.len() == mark {
                        let mut task = x.clone();
                        task.environment = env;
                        selected.push(task);
                    }
                }
                (Some(x), Some(y), Some(z))
                    if same_task_shape(x, y)
                        && same_task_shape(x, z)
                        && x.environment == y.environment
                        && x.environment == z.environment =>
                {
                    let mark = conflicts.len();
                    let overrides = merge_platform_commands(key, x, y, z, &mut conflicts);
                    if conflicts.len() == mark {
                        let mut task = x.clone();
                        task.argv_by_platform = overrides;
                        selected.push(task);
                    }
                }
                _ => conflicts.push(conflict(
                    format!("task.{key}"),
                    if x.is_none() {
                        "both_added"
                    } else if y.is_none() || z.is_none() {
                        "delete_modify"
                    } else {
                        "overlapping_task"
                    },
                )),
            },
        }
    }
    if !conflicts.is_empty() {
        return (None, conflicts);
    }
    let candidate = Pipeline {
        schema: base.schema,
        name: name.to_owned(),
        isolated_jobs,
        isolated_checkout,
        resource_capacity,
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

fn same_execution(base: &Task, side: &Task) -> bool {
    same_task_shape(base, side) && base.argv_by_platform == side.argv_by_platform
}

// Keep the fallback command, provider, inputs, cache policy and any future
// task attribute atomic. Independent environment merges may not change
// commands; independent platform-command merges may not change environment.
fn same_task_shape(base: &Task, side: &Task) -> bool {
    let Task {
        name,
        argv,
        argv_by_platform: _,
        needs,
        directory,
        timeout_seconds,
        resource_weight,
        environment: _,
        outputs,
        inputs,
        inputs_only,
        image,
        deterministic_cache,
        deterministic_host_cache,
    } = base;
    name == &side.name
        && argv == &side.argv
        && needs == &side.needs
        && directory == &side.directory
        && *timeout_seconds == side.timeout_seconds
        && *resource_weight == side.resource_weight
        && outputs == &side.outputs
        && inputs == &side.inputs
        && *inputs_only == side.inputs_only
        && image == &side.image
        && *deterministic_cache == side.deterministic_cache
        && *deterministic_host_cache == side.deterministic_host_cache
}

fn merge_environment(
    task: &str,
    base: &Task,
    ours: &Task,
    theirs: &Task,
    conflicts: &mut Vec<PipelineMergeConflict>,
) -> BTreeMap<String, String> {
    let keys: BTreeSet<_> = base
        .environment
        .keys()
        .chain(ours.environment.keys())
        .chain(theirs.environment.keys())
        .collect();
    let mut merged = BTreeMap::new();
    let mut folded = BTreeSet::new();
    for key in keys {
        if !folded.insert(key.to_ascii_uppercase()) {
            conflicts.push(conflict(
                format!("task.{task}.environment"),
                "ambiguous_environment_key",
            ));
            return BTreeMap::new();
        }
        let value = choose(
            base.environment.get(key),
            ours.environment.get(key),
            theirs.environment.get(key),
        );
        match value {
            Ok(Some(value)) => {
                merged.insert(key.clone(), value.clone());
            }
            Ok(None) => {}
            Err(()) => conflicts.push(conflict(
                format!("task.{task}.environment.{key}"),
                "overlapping_environment_value",
            )),
        }
    }
    merged
}

fn merge_platform_commands(
    task: &str,
    base: &Task,
    ours: &Task,
    theirs: &Task,
    conflicts: &mut Vec<PipelineMergeConflict>,
) -> BTreeMap<String, Vec<String>> {
    let mut merged = BTreeMap::new();
    for host in ["linux", "macos", "windows"] {
        match choose(
            base.argv_by_platform.get(host),
            ours.argv_by_platform.get(host),
            theirs.argv_by_platform.get(host),
        ) {
            Ok(Some(argv)) => {
                merged.insert(host.to_owned(), argv.clone());
            }
            Ok(None) => (),
            Err(()) => conflicts.push(conflict(
                format!("task.{task}.argv_by_platform.{host}"),
                "overlapping_platform_command",
            )),
        }
    }
    merged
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

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(command: &str, env: &str) -> Pipeline {
        Pipeline::parse(&format!(
            "schema=1\nname='build'\n[[tasks]]\nname='compile'\nargv=['{command}']\n[tasks.environment]\n{env}"
        ))
        .unwrap()
    }

    fn portable(fallback: &str, variants: &str, env: &str) -> Pipeline {
        Pipeline::parse(&format!(
            "schema=1\nname='build'\n[[tasks]]\nname='compile'\nargv=['{fallback}']\n[tasks.argv_by_platform]\n{variants}\n[tasks.environment]\n{env}"
        ))
        .unwrap()
    }

    #[test]
    fn disjoint_native_platform_edits_merge_as_whole_argument_vectors() {
        let linux = "linux=['linux-program','old']\n";
        let before = portable("base", linux, "HOME_CODE='default'");
        let ours = portable(
            "base",
            "linux=['linux-program','new']\n",
            "HOME_CODE='default'",
        );
        let theirs = portable(
            "base",
            &format!("{linux}windows=['windows-program','unchanged space']"),
            "HOME_CODE='default'",
        );
        let wanted = portable(
            "base",
            "linux=['linux-program','new']\nwindows=['windows-program','unchanged space']",
            "HOME_CODE='default'",
        );
        for combos in [(&ours, &theirs), (&theirs, &ours)] {
            let (plan, conflicts) = combine(&before, combos.0, combos.1);
            assert!(conflicts.is_empty());
            let (id, text) = plan.unwrap();
            assert_eq!(id, wanted.identity().unwrap());
            let actual = Pipeline::parse(&text).unwrap();
            assert_eq!(
                actual.tasks[0].native_argv("linux"),
                ["linux-program", "new"]
            );
            assert_eq!(
                actual.tasks[0].native_argv("windows"),
                ["windows-program", "unchanged space"]
            );
            assert_eq!(actual.tasks[0].native_argv("macos"), ["base"]);
        }
        let remove = portable("base", "", "HOME_CODE='default'");
        let (plan, conflicts) = combine(&before, &remove, &theirs);
        assert!(conflicts.is_empty());
        assert_eq!(
            Pipeline::parse(&plan.unwrap().1).unwrap().tasks[0].native_argv("linux"),
            ["base"]
        );
    }

    #[test]
    fn never_splices_same_host_argv_or_combines_command_and_environment_edits() {
        let before = portable("base", "linux=['old','arg']", "FLAG='old'");
        let ours = portable("base", "linux=['new','arg']", "FLAG='old'");
        let theirs = portable("base", "linux=['old','other-arg']", "FLAG='old'");
        let (plan, conflicts) = combine(&before, &ours, &theirs);
        assert!(plan.is_none());
        assert_eq!(conflicts[0].reason, "overlapping_platform_command");
        assert_eq!(conflicts[0].subject, "task.compile.argv_by_platform.linux");
        assert!(conflicts[0].detail.is_none());

        let environment = portable("base", "linux=['old','arg']", "FLAG='changed'");
        let replacement = portable("other-base", "linux=['old','arg']", "FLAG='old'");
        for editorial in [&environment, &replacement] {
            let (plan, conflicts) = combine(&before, &ours, editorial);
            assert!(plan.is_none());
            assert_eq!(conflicts[0].reason, "overlapping_task");
        }
    }

    #[test]
    fn aligned_literal_environment_values_merge_exactly_in_both_directions() {
        let base = fixture(
            "cc",
            "FIRST='old'\nSECOND='old'\nREMOVE='legacy'\nKEEP='base'\n",
        );
        let ours = fixture("cc", "FIRST='new'\nSECOND='old'\nKEEP='base'\n");
        let theirs = fixture(
            "cc",
            "FIRST='old'\nSECOND='new'\nREMOVE='legacy'\nKEEP='base'\nADDED='true'\n",
        );
        let wanted = fixture(
            "cc",
            "FIRST='new'\nSECOND='new'\nKEEP='base'\nADDED='true'\n",
        );
        for (left, right) in [(&ours, &theirs), (&theirs, &ours)] {
            let (merged, issues) = combine(&base, left, right);
            assert!(issues.is_empty(), "{issues:?}");
            assert_eq!(
                merged,
                Some((wanted.identity().unwrap(), wanted.canonical().unwrap()))
            );
        }
    }

    #[test]
    fn conflicting_values_hide_values_and_changed_execution_remains_atomic() {
        let base = fixture("cc", "FIRST='old-literal'\nSECOND='keep'\n");
        let ours = fixture("cc", "SECOND='keep'\n");
        let theirs = fixture("cc", "FIRST='other-literal'\nSECOND='keep'\n");
        let (merged, issues) = combine(&base, &ours, &theirs);
        assert!(merged.is_none());
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].subject, "task.compile.environment.FIRST");
        assert_eq!(issues[0].reason, "overlapping_environment_value");
        assert!(issues[0].detail.is_none());
        let command = fixture("c++", "FIRST='old-literal'\nSECOND='keep'\n");
        let (merged, issues) = combine(&base, &ours, &command);
        assert!(merged.is_none());
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].reason, "overlapping_task");
    }
    #[test]
    fn case_aliases_and_merged_environment_budget_remain_refusals() {
        use std::fmt::Write;

        let base = fixture("cc", "KEPT='yes'\n");
        let ours = fixture("cc", "KEPT='yes'\nTARGET='one'\n");
        let theirs = fixture("cc", "KEPT='yes'\ntarget='two'\n");
        let (merged, issues) = combine(&base, &ours, &theirs);
        assert!(merged.is_none());
        assert_eq!(issues[0].reason, "ambiguous_environment_key");

        let mut left = String::new();
        let mut right = String::new();
        for n in 0..100 {
            writeln!(left, "LEFT{n}='l'").unwrap();
            writeln!(right, "RIGHT{n}='r'").unwrap();
        }
        let ours = fixture("cc", &left);
        let theirs = fixture("cc", &right);
        let (merged, issues) = combine(&base, &ours, &theirs);
        assert!(merged.is_none());
        assert_eq!(issues[0].reason, "invalid_combination");
    }
}
