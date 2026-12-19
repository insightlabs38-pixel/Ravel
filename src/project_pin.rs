//! Append-only repository retention receipts for prepared Project Snapshots.
//! No Project operation needs to move a repository branch.
use crate::{
    history::load_commit,
    repository::{Repository, database, sql_error},
    snapshot_identity::Pin,
    workspace::schema,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::io;
use uuid::Uuid;

impl Repository {
    pub(crate) fn retain_project_pin(
        &self,
        project: Uuid,
        operation: Uuid,
        pin: &Pin,
    ) -> io::Result<()> {
        if self.info().id != pin.repository || load_commit(self, pin.commit)?.root != pin.tree {
            return Err(invalid(
                "Project pin does not match repository or immutable tree",
            ));
        }
        self.verify_commit_closure(pin.commit)?;
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure_pin_schema(&tx)?;
        tx.execute(
            "INSERT INTO project_pins VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
            params![
                project.to_string(),
                operation.to_string(),
                pin.component.to_string(),
                &pin.commit.0[..],
                &pin.tree.0[..]
            ],
        )
        .map_err(sql_error)?;
        if !matches_pin(&tx, project, operation, pin)? {
            return Err(invalid("a different immutable Project pin already exists"));
        }
        tx.commit().map_err(sql_error)
    }

    // Project exchange has already verified the exact union of commit
    // closures. Preserve the same receipts without walking each history again.
    pub(crate) fn retain_exchange_pins(
        &self,
        project: Uuid,
        pins: &[(Uuid, Pin)],
    ) -> io::Result<()> {
        let mut roots = std::collections::BTreeMap::new();
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure_pin_schema(&tx)?;
        let mut insert = tx
            .prepare("INSERT INTO project_pins VALUES(?1,?2,?3,?4,?5)")
            .map_err(sql_error)?;
        let project = project.to_string();
        for (operation, pin) in pins {
            let root = match roots.entry(pin.commit) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    *entry.insert(load_commit(self, pin.commit)?.root)
                }
            };
            if self.info().id != pin.repository || root != pin.tree {
                return Err(invalid(
                    "Project exchange pin differs from its verified repository",
                ));
            }
            insert
                .execute(params![
                    project,
                    operation.to_string(),
                    pin.component.to_string(),
                    &pin.commit.0[..],
                    &pin.tree.0[..]
                ])
                .map_err(sql_error)?;
        }
        drop(insert);
        tx.commit().map_err(sql_error)
    }

    pub(crate) fn verify_project_pin_rows(
        &self,
        project: Uuid,
        pins: &[(Uuid, Pin)],
    ) -> io::Result<()> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        if schema(&tx)? < 11 {
            return Err(invalid("repository has no Project pin retention table"));
        }
        let mut receipt = tx.prepare(
            "SELECT commit_id,tree_id FROM project_pins WHERE project=?1 AND operation=?2 AND component=?3"
        ).map_err(sql_error)?;
        let project = project.to_string();
        for (operation, pin) in pins {
            if self.info().id != pin.repository {
                return Err(invalid(
                    "Project pin retention belongs to a different repository",
                ));
            }
            let found: Option<(Vec<u8>, Vec<u8>)> = receipt
                .query_row(
                    params![project, operation.to_string(), pin.component.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(sql_error)?;
            if !found.is_some_and(|(commit, tree)| {
                commit.as_slice() == pin.commit.0 && tree.as_slice() == pin.tree.0
            }) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "missing or different Project pin retention for commit {} in repository {}",
                        pin.commit, pin.repository
                    ),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn has_project_pin(
        &self,
        project: Uuid,
        operation: Uuid,
        pin: &Pin,
    ) -> io::Result<bool> {
        if self.info().id != pin.repository {
            return Ok(false);
        }
        let c = database(&self.info().root.join(".ravel"), false)?;
        matches_pin(&c, project, operation, pin)
    }
}

pub(crate) fn ensure_pin_schema(tx: &rusqlite::Transaction<'_>) -> io::Result<()> {
    crate::operations::ensure_schema(tx)?;
    if schema(tx)? < 11 {
        tx.execute_batch(
                "CREATE TABLE project_pins(
                   project TEXT NOT NULL, operation TEXT NOT NULL, component TEXT NOT NULL,
                   commit_id BLOB NOT NULL CHECK(length(commit_id)=32), tree_id BLOB NOT NULL CHECK(length(tree_id)=32),
                   PRIMARY KEY(project,operation,component)
                 ) WITHOUT ROWID, STRICT;
                 PRAGMA user_version=11;"
            ).map_err(sql_error)?;
    }
    Ok(())
}

fn matches_pin(c: &Connection, project: Uuid, operation: Uuid, pin: &Pin) -> io::Result<bool> {
    if schema(c)? < 11 {
        return Ok(false);
    }
    let found:Option<(Vec<u8>,Vec<u8>)>=c.query_row(
        "SELECT commit_id,tree_id FROM project_pins WHERE project=?1 AND operation=?2 AND component=?3",
        params![project.to_string(),operation.to_string(),pin.component.to_string()],
        |r|Ok((r.get(0)?,r.get(1)?)),
    ).optional().map_err(sql_error)?;
    match found {
        Some((commit, tree)) => {
            Ok(commit.as_slice() == pin.commit.0 && tree.as_slice() == pin.tree.0)
        }
        None => Ok(false),
    }
}
fn invalid(value: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, value)
}
