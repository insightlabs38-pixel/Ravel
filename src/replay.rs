//! Durable provenance for replaying one exact native commit delta.
use crate::{
    object::ObjectId,
    path::RepoPath,
    repository::{Repository, database, sql_error},
    workspace::schema,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use std::{collections::BTreeMap, io};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplaySource {
    pub commit: ObjectId,
    pub parent: Option<ObjectId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Choice {
    Ours = 1,
    Theirs = 2,
    Base = 3,
}

pub type ReplayChoices = BTreeMap<RepoPath, Choice>;
const MAX_CHOICE_BYTES: usize = 1 << 20;
const MAX_CHOICES: usize = 4096;

#[derive(Debug)]
pub struct PreparedReplay {
    pub operation: Uuid,
    pub resulting_commit: ObjectId,
    pub source: ReplaySource,
}

pub(crate) fn ensure_schema(tx: &Transaction<'_>) -> io::Result<()> {
    crate::changes::change_schema(tx)?;
    if schema(tx)? < 13 {
        tx.execute_batch(
            "ALTER TABLE switch_intent ADD COLUMN replayed INTEGER NOT NULL DEFAULT 0 CHECK(replayed IN (0,1));
             CREATE TABLE replay_intents(
                operation TEXT PRIMARY KEY REFERENCES switch_intent(operation) ON DELETE CASCADE,
                source BLOB NOT NULL CHECK(length(source)=32),
                parent BLOB CHECK(parent IS NULL OR length(parent)=32)
             ) WITHOUT ROWID, STRICT;
             CREATE TABLE replay_provenance(
                operation TEXT PRIMARY KEY REFERENCES operation_events(id),
                source BLOB NOT NULL CHECK(length(source)=32),
                parent BLOB CHECK(parent IS NULL OR length(parent)=32)
             ) WITHOUT ROWID, STRICT;
             PRAGMA user_version=13;",
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn ensure_choice_schema(tx: &Transaction<'_>) -> io::Result<()> {
    ensure_file_schema(tx)?;
    if schema(tx)? < 15 {
        tx.execute_batch(
            "ALTER TABLE replay_intents ADD COLUMN choices TEXT NOT NULL DEFAULT '[]';
             ALTER TABLE replay_provenance ADD COLUMN choices TEXT NOT NULL DEFAULT '[]';
             PRAGMA user_version=15;",
        )
        .map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn ensure_file_schema(tx: &Transaction<'_>) -> io::Result<()> {
    ensure_schema(tx)?;
    if schema(tx)? < 14 {
        tx.execute_batch(
            "CREATE TABLE merge_file_resolutions(
                operation TEXT NOT NULL,
                path TEXT NOT NULL,
                node BLOB NOT NULL CHECK(length(node)=33),
                PRIMARY KEY(operation,path),
                FOREIGN KEY(operation,path) REFERENCES merge_choices(operation,path) ON DELETE CASCADE
             ) WITHOUT ROWID, STRICT;
             PRAGMA user_version=14;",
        ).map_err(sql_error)?;
    }
    Ok(())
}

pub(crate) fn encode_choices(values: &ReplayChoices) -> io::Result<String> {
    if values.len() > MAX_CHOICES {
        return Err(invalid("replay choice count exceeds its bound"));
    }
    let rows: Vec<_> = values
        .iter()
        .map(|(path, choice)| (path.as_str(), *choice as u8))
        .collect();
    let encoded = serde_json::to_string(&rows).map_err(io::Error::other)?;
    if encoded.len() > MAX_CHOICE_BYTES {
        return Err(invalid("replay choices exceed their byte bound"));
    }
    Ok(encoded)
}

pub(crate) fn decode_choices(text: &str) -> io::Result<ReplayChoices> {
    if text.len() > MAX_CHOICE_BYTES {
        return Err(invalid("replay choices exceed their byte bound"));
    }
    let rows: Vec<(String, u8)> = serde_json::from_str(text).map_err(io::Error::other)?;
    if rows.len() > MAX_CHOICES {
        return Err(invalid("replay choice count exceeds its bound"));
    }
    let mut values = ReplayChoices::new();
    for (path, tag) in rows {
        let choice = match tag {
            1 => Choice::Ours,
            2 => Choice::Theirs,
            3 => Choice::Base,
            _ => return Err(invalid("unknown replay conflict choice")),
        };
        if values
            .insert(path.parse().map_err(io::Error::other)?, choice)
            .is_some()
        {
            return Err(invalid("duplicate replay conflict choice"));
        }
    }
    if encode_choices(&values)? != text {
        return Err(invalid("noncanonical replay choices"));
    }
    Ok(values)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn record_intent(
    tx: &Transaction<'_>,
    operation: Uuid,
    replay: ReplaySource,
) -> io::Result<()> {
    if tx
        .execute(
            "UPDATE switch_intent SET replayed=1 WHERE operation=?1",
            [operation.to_string()],
        )
        .map_err(sql_error)?
        != 1
    {
        return Err(io::Error::other(
            "missing switch record for replay provenance",
        ));
    }
    tx.execute(
        "INSERT INTO replay_intents(operation,source,parent) VALUES(?1,?2,?3)",
        params![
            operation.to_string(),
            &replay.commit.0[..],
            replay.parent.map(|id| id.0.to_vec())
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(crate) fn record_completed(
    tx: &Transaction<'_>,
    operation: Uuid,
    replay: ReplaySource,
) -> io::Result<()> {
    tx.execute(
        "INSERT INTO replay_provenance(operation,source,parent) VALUES(?1,?2,?3)",
        params![
            operation.to_string(),
            &replay.commit.0[..],
            replay.parent.map(|id| id.0.to_vec())
        ],
    )
    .map_err(sql_error)?;
    Ok(())
}

pub(crate) fn store_choices(
    tx: &Transaction<'_>,
    operation: Uuid,
    choices: &ReplayChoices,
    completed: bool,
) -> io::Result<()> {
    if choices.is_empty() {
        return Ok(());
    }
    let sql = if completed {
        "UPDATE replay_provenance SET choices=?2 WHERE operation=?1"
    } else {
        "UPDATE replay_intents SET choices=?2 WHERE operation=?1"
    };
    if tx
        .execute(
            sql,
            params![operation.to_string(), encode_choices(choices)?],
        )
        .map_err(sql_error)?
        != 1
    {
        return Err(invalid("missing replay receipt for resolved choices"));
    }
    Ok(())
}

pub(crate) fn read_choices(
    c: &Connection,
    operation: &str,
    completed: bool,
) -> io::Result<ReplayChoices> {
    if schema(c)? < 15 {
        return Ok(ReplayChoices::new());
    }
    let sql = if completed {
        "SELECT CASE WHEN length(CAST(choices AS BLOB))<=1048576 THEN choices ELSE NULL END FROM replay_provenance WHERE operation=?1"
    } else {
        "SELECT CASE WHEN length(CAST(choices AS BLOB))<=1048576 THEN choices ELSE NULL END FROM replay_intents WHERE operation=?1"
    };
    match c
        .query_row(sql, [operation], |r| r.get::<_, Option<String>>(0))
        .optional()
        .map_err(sql_error)?
    {
        None => Ok(ReplayChoices::new()),
        Some(Some(text)) => decode_choices(&text),
        Some(None) => Err(invalid("replay choices exceed their byte bound")),
    }
}

pub(crate) fn read_intent(c: &Connection, operation: &str) -> io::Result<Option<ReplaySource>> {
    if schema(c)? < 13 {
        return Ok(None);
    }
    let flag: bool = c
        .query_row(
            "SELECT replayed FROM switch_intent WHERE operation=?1",
            [operation],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    let source = read(
        c,
        operation,
        "SELECT source,parent FROM replay_intents WHERE operation=?1",
    )?;
    if flag != source.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "replay journal is missing its exact source",
        ));
    }
    Ok(source)
}

impl Repository {
    pub fn replay_provenance(&self, operation: Uuid) -> io::Result<Option<ReplaySource>> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        read(
            &c,
            &operation.to_string(),
            "SELECT source,parent FROM replay_provenance WHERE operation=?1",
        )
    }

    pub fn replay_choices(&self, operation: Uuid) -> io::Result<ReplayChoices> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        read_choices(&c, &operation.to_string(), true)
    }
}

fn read(c: &Connection, operation: &str, sql: &str) -> io::Result<Option<ReplaySource>> {
    if schema(c)? < 13 {
        return Ok(None);
    }
    let data: Option<(Vec<u8>, Option<Vec<u8>>)> = c
        .query_row(sql, [operation], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()
        .map_err(sql_error)?;
    data.map(|(source, parent)| {
        Ok(ReplaySource {
            commit: identity(source)?,
            parent: parent.map(identity).transpose()?,
        })
    })
    .transpose()
}

fn identity(bytes: Vec<u8>) -> io::Result<ObjectId> {
    bytes
        .try_into()
        .map(ObjectId)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid replay object identity"))
}
