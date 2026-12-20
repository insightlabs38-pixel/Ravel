//! Repository retention for prepared and published Project Snapshots.
//! No Project operation needs to move a repository branch.
use crate::{
    format::Kind,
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
        object_budget: usize,
    ) -> io::Result<()> {
        if self.info().id != pin.repository || load_commit(self, pin.commit)?.root != pin.tree {
            return Err(invalid(
                "Project pin does not match repository or immutable tree",
            ));
        }
        crate::verify::walk_with_object_budget(
            self,
            vec![(Kind::Commit, pin.commit)],
            object_budget,
            true,
        )?;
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
        self.retain_import_pins(project, pins, false)
    }

    pub(crate) fn retain_tracking_pins(
        &self,
        project: Uuid,
        pins: &[(Uuid, Pin)],
    ) -> io::Result<()> {
        self.retain_import_pins(project, pins, true)
    }

    fn retain_import_pins(
        &self,
        project: Uuid,
        pins: &[(Uuid, Pin)],
        retry: bool,
    ) -> io::Result<()> {
        let mut roots = std::collections::BTreeMap::new();
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure_pin_schema(&tx)?;
        let mut insert = tx
            .prepare(if retry {
                "INSERT INTO project_pins VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING"
            } else {
                "INSERT INTO project_pins VALUES(?1,?2,?3,?4,?5)"
            })
            .map_err(sql_error)?;
        let project_arg = project.to_string();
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
            let inserted = insert
                .execute(params![
                    project_arg,
                    operation.to_string(),
                    pin.component.to_string(),
                    &pin.commit.0[..],
                    &pin.tree.0[..]
                ])
                .map_err(sql_error)?;
            if inserted == 0 && !matches_pin(&tx, project, *operation, pin)? {
                return Err(invalid(
                    "a different immutable Project tracking pin already exists",
                ));
            }
        }
        drop(insert);
        tx.commit().map_err(sql_error)
    }

    pub(crate) fn verify_project_pin_rows(
        &self,
        project: Uuid,
        pins: &[(Uuid, Pin)],
    ) -> io::Result<()> {
        self.verify_pin_rows_impl::<true>(project, pins)
    }

    fn verify_pin_rows_impl<const BORROWED: bool>(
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
        let mut operation_text = Uuid::encode_buffer();
        let mut component_text = Uuid::encode_buffer();
        for (operation, pin) in pins {
            if self.info().id != pin.repository {
                return Err(invalid(
                    "Project pin retention belongs to a different repository",
                ));
            }
            let observed = if BORROWED {
                use rusqlite::types::ValueRef;
                let operation: &str = operation.hyphenated().encode_lower(&mut operation_text);
                let component: &str = pin.component.hyphenated().encode_lower(&mut component_text);
                receipt.query_row([project.as_str(), operation, component], |r| {
                    Ok(matches!(r.get_ref(0)?, ValueRef::Blob(bytes) if bytes == pin.commit.0)
                        && matches!(r.get_ref(1)?, ValueRef::Blob(bytes) if bytes == pin.tree.0))
                }).optional().map_err(sql_error)? == Some(true)
            } else {
                let found: Option<(Vec<u8>, Vec<u8>)> = receipt
                    .query_row(
                        params![project, operation.to_string(), pin.component.to_string()],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .map_err(sql_error)?;
                found.is_some_and(|(commit, tree)| {
                    commit.as_slice() == pin.commit.0 && tree.as_slice() == pin.tree.0
                })
            };
            if !observed {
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

// Pending rows use a namespace that no published (UUID-typed) operation can
// occupy. Existing versions already include all project_pins as retained
// roots, so older checkpoint readers cannot silently omit a prepared pin.
impl Repository {
    pub(crate) fn hold_pending_project_pin(
        &self,
        project: Uuid,
        operation: Uuid,
        pin: &Pin,
    ) -> io::Result<()> {
        if self.info().id != pin.repository || load_commit(self, pin.commit)?.root != pin.tree {
            return Err(invalid(
                "pending Project pin differs from its exact repository and tree",
            ));
        }
        let mut c = database(&self.info().root.join(".ravel"), false)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        ensure_pin_schema(&tx)?;
        let project = project.to_string();
        let operation = format!("pending:{operation}");
        let component = pin.component.to_string();
        tx.execute(
            "INSERT INTO project_pins VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
            params![
                project,
                operation,
                component,
                &pin.commit.0[..],
                &pin.tree.0[..]
            ],
        )
        .map_err(sql_error)?;
        let matches = tx.query_row(
            "SELECT commit_id=?4 AND tree_id=?5 FROM project_pins WHERE project=?1 AND operation=?2 AND component=?3",
            params![project, operation, component, &pin.commit.0[..], &pin.tree.0[..]],
            |row| row.get::<_, bool>(0),
        ).map_err(sql_error)?;
        if !matches {
            return Err(invalid("a different pending Project pin already exists"));
        }
        tx.commit().map_err(sql_error)
    }

    pub(crate) fn release_pending_project_pins(
        &self,
        project: Uuid,
        operation: Uuid,
    ) -> io::Result<()> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        if schema(&c)? >= 11 {
            c.execute(
                "DELETE FROM project_pins WHERE project=?1 AND operation=?2",
                params![project.to_string(), format!("pending:{operation}")],
            )
            .map_err(sql_error)?;
        }
        Ok(())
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

#[cfg(test)]
mod borrowed_receipt_tests {
    use super::*;
    use crate::format::Identity;
    use std::{fs, hint::black_box, path::Path, time::Instant};

    fn fixture(root: &Path, count: usize) -> (Repository, Uuid, Vec<(Uuid, Pin)>) {
        let repo = Repository::initialize(root).unwrap();
        fs::write(root.join("file"), b"immutable").unwrap();
        repo.stage_files(vec!["file".parse().unwrap()]).unwrap();
        let commit = repo
            .commit_staged(
                &"main".parse().unwrap(),
                Identity {
                    name: b"Fixture".to_vec(),
                    email: b"fixture@example.test".to_vec(),
                    seconds: 1,
                    offset_minutes: 0,
                },
                b"pin root".to_vec(),
            )
            .unwrap();
        let pin = Pin {
            component: Uuid::new_v4(),
            repository: repo.info().id,
            commit,
            tree: load_commit(&repo, commit).unwrap().root,
        };
        let project = Uuid::new_v4();
        let rows: Vec<_> = (1..=count)
            .map(|n| (Uuid::from_u128(n as u128), pin))
            .collect();
        repo.retain_exchange_pins(project, &rows).unwrap();
        (repo, project, rows)
    }

    #[test]
    fn borrowed_receipt_bytes_preserve_exact_matching_and_damage_refusal() {
        let t = tempfile::tempdir().unwrap();
        let (repo, project, rows) = fixture(t.path(), 8);
        repo.verify_pin_rows_impl::<false>(project, &rows).unwrap();
        repo.verify_project_pin_rows(project, &rows).unwrap();
        let db = database(&repo.info().root.join(".ravel"), false).unwrap();
        for query in [
            "UPDATE project_pins SET tree_id=zeroblob(32) WHERE operation=?1",
            "DELETE FROM project_pins WHERE operation=?1",
        ] {
            db.execute(query, [rows[2].0.to_string()]).unwrap();
            let old = repo
                .verify_pin_rows_impl::<false>(project, &rows)
                .unwrap_err();
            let current = repo.verify_project_pin_rows(project, &rows).unwrap_err();
            assert_eq!(old.kind(), current.kind());
            assert_eq!(old.to_string(), current.to_string());
        }
    }

    #[test]
    #[ignore = "warm SQLite project retention check A/B"]
    fn project_pin_receipt_comparison() {
        for count in [128, 32_768] {
            let t = tempfile::tempdir().unwrap();
            let (repo, project, rows) = fixture(t.path(), count);
            for round in 0..8 {
                let measure = |stock| {
                    let repeats = if count < 1024 { 50 } else { 1 };
                    let now = Instant::now();
                    for _ in 0..repeats {
                        black_box(if stock {
                            repo.verify_pin_rows_impl::<false>(project, &rows)
                        } else {
                            repo.verify_project_pin_rows(project, &rows)
                        })
                        .unwrap();
                    }
                    now.elapsed().as_micros() / repeats
                };
                let (a, b) = if round % 2 == 0 {
                    (measure(true), measure(false))
                } else {
                    let b = measure(false);
                    (measure(true), b)
                };
                println!("{count},{round},{a},{b}");
            }
        }
    }
}
