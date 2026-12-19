//! Durable provenance for replaying one exact native commit delta.
use crate::{
    object::ObjectId,
    repository::{Repository, database, sql_error},
    workspace::schema,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::io;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplaySource {
    pub commit: ObjectId,
    pub parent: Option<ObjectId>,
}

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
        "INSERT INTO replay_intents VALUES(?1,?2,?3)",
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
        "INSERT INTO replay_provenance VALUES(?1,?2,?3)",
        params![
            operation.to_string(),
            &replay.commit.0[..],
            replay.parent.map(|id| id.0.to_vec())
        ],
    )
    .map_err(sql_error)?;
    Ok(())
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
