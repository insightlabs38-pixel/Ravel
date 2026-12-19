//! Durable evidence for a bounded active-branch rewrite. An old executable
//! cannot interpret version-16 metadata as an ordinary branch advance.
use crate::{
    format::Identity,
    object::ObjectId,
    refs::{BranchName, read_branch},
    replay::{ReplaySource, decode_choices, encode_choices},
    repository::{Repository, database, sql_error},
    selector::{Revision, resolve},
    stack_replay::StackChoices,
    workspace::{active_branch, schema},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::io;
use uuid::Uuid;

const LIMIT: usize = 128;
const MAX_RECEIPT: usize = 5 << 20;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub base: String,
    pub onto: String,
    pub source: String,
    pub head: String,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub source: String,
    pub result: String,
    choices: String,
}

#[derive(Debug, Serialize)]
pub struct PreparedRebase {
    pub operation: Uuid,
    pub receipt: Recipe,
}

/// The in-process stack planner derived each step from exact checked inputs
/// and verified the final closure. A decoded journal can never make this type.
pub(crate) struct BuiltRecipe(Recipe);

impl BuiltRecipe {
    pub(crate) fn into_recipe(self, old: Option<ObjectId>, new: ObjectId) -> io::Result<Recipe> {
        self.0.check_binding(old, new)?;
        Ok(self.0)
    }
}

fn decode_id(s: &str) -> io::Result<ObjectId> {
    s.parse().map_err(io::Error::other)
}

impl Recipe {
    pub(crate) fn check_binding(&self, old: Option<ObjectId>, new: ObjectId) -> io::Result<()> {
        if self.steps.is_empty()
            || self.steps.len() > LIMIT
            || Some(decode_id(&self.source)?) != old
            || decode_id(&self.head)? != new
            || self.base == self.onto
            || self.source == self.head
        {
            return invalid("rebase receipt does not match its bounded exact branch rewrite");
        }
        Ok(())
    }

    fn encoded(&self) -> io::Result<String> {
        let text = serde_json::to_string(self).map_err(io::Error::other)?;
        if text.len() > MAX_RECEIPT {
            return invalid("rebase receipt exceeds its byte budget");
        }
        Ok(text)
    }
}

#[cfg(any(unix, windows))]
impl Repository {
    pub fn prepare_rebase(
        &self,
        base: &Revision,
        onto: &Revision,
        committer: Identity,
        choices: StackChoices,
    ) -> io::Result<PreparedRebase> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let read = db.transaction().map_err(sql_error)?;
        crate::journal::ensure_idle(&read)?;
        let branch = active_branch(&read)?;
        let source = read_branch(&read, &branch)?
            .ok_or_else(|| io::Error::other("active branch has no commit to rebase"))?;
        let base = resolve(self, &read, base)?;
        let onto = resolve(self, &read, onto)?;
        read.commit().map_err(sql_error)?;
        if base == onto {
            return invalid("already based on the requested destination");
        }
        let planned =
            self.plan_unpublished_stack(&branch, base, source, onto, committer, choices)?;
        let receipt = Recipe {
            base: base.to_string(),
            onto: onto.to_string(),
            source: source.to_string(),
            head: planned.head.to_string(),
            steps: planned
                .steps
                .into_iter()
                .map(|step| {
                    Ok(Step {
                        source: step.replay.commit.to_string(),
                        result: step.result.to_string(),
                        choices: encode_choices(&step.choices)?,
                    })
                })
                .collect::<io::Result<_>>()?,
        };
        receipt.check_binding(Some(source), planned.head)?;
        if self.commit_merge_bases(source, planned.head)?.as_slice() == [source] {
            return invalid("the result is not an active-branch history rewrite");
        }
        let operation =
            self.record_rebase_intent(&branch, source, planned.head, BuiltRecipe(receipt.clone()))?;
        Ok(PreparedRebase { operation, receipt })
    }

    pub(crate) fn verify_rebase_recipe(
        &self,
        branch: &BranchName,
        old: Option<ObjectId>,
        new: ObjectId,
        recipe: &Recipe,
    ) -> io::Result<()> {
        recipe.check_binding(old, new)?;
        let Some(source) = old else {
            return invalid("rebase needs an original branch tip");
        };
        self.verify_commit_pair(source, new)?;
        // A missing or torn recipe must never be interpretable as an ordinary
        // fast-forward worktree intent.
        if self.commit_merge_bases(source, new)?.as_slice() == [source] {
            return invalid("the result is not an active-branch history rewrite");
        }
        let mut original = decode_id(&recipe.base)?;
        let mut replayed = decode_id(&recipe.onto)?;
        for step in &recipe.steps {
            let commit = decode_id(&step.source)?;
            let result = decode_id(&step.result)?;
            if crate::history::load_commit(self, commit)?
                .parents
                .as_slice()
                != [original]
            {
                return invalid("rebase receipt omits or reorders a source commit");
            }
            self.verify_exact_replay_step(
                branch,
                Some(replayed),
                result,
                ReplaySource {
                    commit,
                    parent: Some(original),
                },
                &decode_choices(&step.choices)?,
            )?;
            original = commit;
            replayed = result;
        }
        if original != source || replayed != new {
            return invalid("rebase receipt does not end at the journaled tips");
        }
        Ok(())
    }
}

pub(crate) fn ensure_schema(tx: &Transaction<'_>) -> io::Result<()> {
    crate::replay::ensure_choice_schema(tx)?;
    if schema(tx)? < 16 {
        tx.execute_batch(
            "ALTER TABLE switch_intent ADD COLUMN rebased INTEGER NOT NULL DEFAULT 0 CHECK(rebased IN (0,1));
             CREATE TABLE rebase_intents(
                operation TEXT PRIMARY KEY REFERENCES switch_intent(operation) ON DELETE CASCADE,
                recipe TEXT NOT NULL CHECK(length(recipe) BETWEEN 1 AND 5242880)
             ) WITHOUT ROWID, STRICT;
             CREATE TABLE rebase_provenance(
                operation TEXT PRIMARY KEY REFERENCES operation_events(id),
                recipe TEXT NOT NULL CHECK(length(recipe) BETWEEN 1 AND 5242880)
             ) WITHOUT ROWID, STRICT;
             PRAGMA user_version=16;",
        ).map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn write_recipe(
    tx: &Transaction<'_>,
    operation: Uuid,
    recipe: &Recipe,
    finished: bool,
) -> io::Result<()> {
    let id = operation.to_string();
    let text = recipe.encoded()?;
    if finished {
        tx.execute(
            "INSERT INTO rebase_provenance VALUES(?1, ?2)",
            params![id, text],
        )
        .map_err(sql_error)?;
    } else {
        if tx
            .execute(
                "UPDATE switch_intent SET rebased=1 WHERE operation=?1",
                [&id],
            )
            .map_err(sql_error)?
            != 1
        {
            return invalid("rebase intent disappeared before its receipt was recorded");
        }
        tx.execute(
            "INSERT INTO rebase_intents VALUES(?1, ?2)",
            params![id, text],
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn read_intent(db: &Connection, operation: &str) -> io::Result<Option<Recipe>> {
    if schema(db)? < 16 {
        return Ok(None);
    }
    let marker: Option<u8> = db
        .query_row(
            "SELECT rebased FROM switch_intent WHERE operation=?1",
            [operation],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_error)?;
    let recipe = read_recipe(db, operation, false)?;
    match (marker, recipe) {
        (Some(1), Some(value)) => Ok(Some(value)),
        (Some(0) | None, None) => Ok(None),
        _ => invalid("inconsistent rebase journal marker and receipt"),
    }
}

fn read_recipe(db: &Connection, id: &str, finished: bool) -> io::Result<Option<Recipe>> {
    let sql = if finished {
        "SELECT length(CAST(recipe AS BLOB)), recipe FROM rebase_provenance WHERE operation=?1"
    } else {
        "SELECT length(CAST(recipe AS BLOB)), recipe FROM rebase_intents WHERE operation=?1"
    };
    let mut query = db.prepare(sql).map_err(sql_error)?;
    let mut rows = query.query([id]).map_err(sql_error)?;
    let Some(row) = rows.next().map_err(sql_error)? else {
        return Ok(None);
    };
    let bytes: usize = row.get(0).map_err(sql_error)?;
    if !(1..=MAX_RECEIPT).contains(&bytes) {
        return invalid("rebase receipt exceeds its stored byte budget");
    }
    let text: &str = row
        .get_ref(1)
        .map_err(sql_error)?
        .as_str()
        .map_err(io::Error::other)?;
    let recipe: Recipe = serde_json::from_str(text).map_err(io::Error::other)?;
    if recipe.encoded()? != text {
        return invalid("rebase receipt is not canonical");
    }
    recipe.check_binding(Some(decode_id(&recipe.source)?), decode_id(&recipe.head)?)?;
    Ok(Some(recipe))
}

impl Repository {
    pub fn rebase_provenance(&self, operation: Uuid) -> io::Result<Option<Recipe>> {
        let db = database(&self.info().root.join(".ravel"), false)?;
        if schema(&db)? < 16 {
            return Ok(None);
        }
        let id = operation.to_string();
        let recipe = read_recipe(&db, &id, true)?;
        if let Some(recipe) = &recipe {
            let (before, after, kind) = db
                .query_row(
                    "SELECT before_id,after_id,kind FROM operation_events WHERE id=?1",
                    [&id],
                    |row| {
                        Ok((
                            row.get::<_, Option<[u8; 32]>>(0)?,
                            row.get::<_, [u8; 32]>(1)?,
                            row.get::<_, u8>(2)?,
                        ))
                    },
                )
                .map_err(sql_error)?;
            if kind != crate::operations::OperationKind::Commit as u8 {
                return invalid("completed rebase receipt belongs to another operation kind");
            }
            recipe.check_binding(before.map(ObjectId), ObjectId(after))?;
        }
        Ok(recipe)
    }
}

fn invalid<T>(message: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message))
}
