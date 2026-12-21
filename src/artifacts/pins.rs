//! Explicit retention roots independent of a Run, cache, or deployment.
//! These operations never delete artifact manifests or payloads.
use super::*;
use crate::refs::BranchName;
use crate::repository::sql_error;
use rusqlite::{Connection, TransactionBehavior, params};

const TABLE: &str = "artifact_retention_pins";
const MAX_PAGE: usize = 500;

#[derive(Debug, Serialize)]
pub struct ArtifactRetentionPin {
    pub name: String,
    pub artifact: String,
}

#[derive(Debug, Serialize)]
pub struct ArtifactRetentionPage {
    pub pins: Vec<ArtifactRetentionPin>,
    pub next_after: Option<String>,
}

impl RunStore {
    /// Check all exact artifact bytes before creating an independent root.
    /// A name can only be dropped by naming the exact current artifact.
    pub fn pin_artifact(&self, name: &BranchName, id: ObjectId) -> io::Result<bool> {
        // Keep verification outside the database write lock. There is no
        // Ravel payload-deletion operation in this store. A future collector
        // must fence verified reads and check these claims before removing bytes.
        let verified = self.verify_artifact(id)?;
        let mut connection = self.connection()?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let raw: String = tx
            .query_row(
                "SELECT manifest FROM artifacts WHERE id=?1",
                [&id.0[..]],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if decode_record(id, &raw)? != verified {
            return Err(invalid("artifact manifest changed before retention pin"));
        }
        let changed = insert(&tx, name, id)?;
        tx.commit().map_err(sql_error)?;
        Ok(changed)
    }

    /// Exact compare-and-remove of the pin only; payloads remain readable.
    pub fn unpin_artifact(&self, name: &BranchName, expected: ObjectId) -> io::Result<()> {
        let mut connection = self.connection()?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if !census::exists(&tx, TABLE)? || lookup(&tx, name)? != Some(expected) {
            return Err(stale(
                "artifact retention pin did not match the exact expected artifact",
            ));
        }
        if tx
            .execute(
                "DELETE FROM artifact_retention_pins WHERE name=?1 AND artifact=?2",
                params![name.as_str(), &expected.0[..]],
            )
            .map_err(sql_error)?
            != 1
        {
            return Err(stale("artifact retention pin changed"));
        }
        tx.commit().map_err(sql_error)
    }

    pub fn artifact_retention_pins(
        &self,
        after: Option<&BranchName>,
        limit: usize,
    ) -> io::Result<ArtifactRetentionPage> {
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(invalid(
                "artifact retention pin page limit must be between 1 and 500",
            ));
        }
        let mut connection = self.connection()?;
        let tx = connection.transaction().map_err(sql_error)?;
        let mut pins = Vec::new();
        if census::exists(&tx, TABLE)? {
            let mut query = tx
                .prepare(
                    "SELECT name, artifact FROM artifact_retention_pins
                 WHERE name>?1 ORDER BY name LIMIT ?2",
                )
                .map_err(sql_error)?;
            let mut rows = query
                .query(params![after.map_or("", BranchName::as_str), limit + 1])
                .map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                let name: String = row.get(0).map_err(sql_error)?;
                name.parse::<BranchName>().map_err(io::Error::other)?;
                let id = artifact_key(row.get(1).map_err(sql_error)?)?;
                pins.push(ArtifactRetentionPin {
                    name,
                    artifact: id.to_string(),
                });
            }
        }
        tx.commit().map_err(sql_error)?;
        let next_after = if pins.len() > limit {
            pins.pop();
            pins.last().map(|pin| pin.name.clone())
        } else {
            None
        };
        Ok(ArtifactRetentionPage { pins, next_after })
    }
}

pub(super) fn require_available(
    db: &Connection,
    name: &BranchName,
    id: ObjectId,
) -> io::Result<()> {
    if matches!(lookup(db, name)?, Some(prior) if prior != id) {
        return Err(stale(
            "artifact retention pin already names another artifact",
        ));
    }
    Ok(())
}

pub(super) fn insert(db: &Connection, name: &BranchName, id: ObjectId) -> io::Result<bool> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS artifact_retention_pins(
               name TEXT PRIMARY KEY, artifact BLOB NOT NULL REFERENCES artifacts(id),
               CHECK(length(artifact)=32)
             ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)?;
    let changed = db
        .execute(
            "INSERT INTO artifact_retention_pins(name,artifact) VALUES(?1,?2)
             ON CONFLICT(name) DO NOTHING",
            params![name.as_str(), &id.0[..]],
        )
        .map_err(sql_error)?
        == 1;
    if !changed {
        require_available(db, name, id)?;
    }
    Ok(changed)
}

fn lookup(db: &Connection, name: &BranchName) -> io::Result<Option<ObjectId>> {
    db.query_row(
        "SELECT artifact FROM artifact_retention_pins WHERE name=?1",
        [name.as_str()],
        |row| row.get(0),
    )
    .optional()
    .map_err(sql_error)?
    .map(artifact_key)
    .transpose()
}

fn stale(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn verified_named_pins_are_independent_root_claims_and_remove_no_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let meta = temp.path().join(".ravel");
        fs::create_dir(&meta).unwrap();
        let store = RunStore::open(&meta, true).unwrap();
        let ro = RunStore::open_read_only(&meta).unwrap();
        assert!(
            ro.artifact_retention_pins(None, 20)
                .unwrap()
                .pins
                .is_empty()
        );
        let pool = store.writable_artifact_pool().unwrap();
        let payload = b"bytes to preserve";
        let stored = pool
            .put_blob(payload.as_slice(), payload.len() as u64)
            .unwrap();
        let artifact = |path: &str, blob: ObjectId, bytes: u64| {
            let entries = vec![ArtifactEntry {
                path: path.to_owned(),
                bytes,
                mode: Mode::File as u8,
                blob: blob.to_string(),
            }];
            let id = identity(&entries).unwrap();
            (
                id,
                Artifact {
                    id: id.to_string(),
                    entries,
                },
            )
        };
        let (id, a) = artifact("a", stored, payload.len() as u64);
        let (other, b) = artifact("b", stored, payload.len() as u64);
        let (missing, c) = artifact("c", crate::object::blob_id(b"lost"), 4);
        let mut db = store.connection().unwrap();
        let tx = db.transaction().unwrap();
        for (key, manifest) in [(id, &a), (other, &b), (missing, &c)] {
            store_manifest(&tx, key, manifest).unwrap();
        }
        tx.commit().unwrap();
        let alpha = "archive/alpha".parse().unwrap();
        let beta = "archive/beta".parse().unwrap();
        let gamma = "archive/gamma".parse().unwrap();
        assert!(ro.pin_artifact(&alpha, id).is_err());
        assert!(store.pin_artifact(&gamma, missing).is_err());
        assert!(store.pin_artifact(&alpha, id).unwrap());
        assert!(!store.pin_artifact(&alpha, id).unwrap());
        assert!(store.pin_artifact(&alpha, other).is_err());
        assert!(store.pin_artifact(&beta, id).unwrap());
        let page = ro.artifact_retention_pins(None, 1).unwrap();
        assert_eq!(page.pins[0].artifact, id.to_string());
        let after = page.next_after.unwrap().parse().unwrap();
        let next = ro.artifact_retention_pins(Some(&after), 1).unwrap();
        assert_eq!(next.pins[0].name, "archive/beta");
        assert!(next.next_after.is_none());
        let report = ro.artifact_census(false).unwrap();
        let pinned = &report.roles["retention_pin"];
        assert_eq!((pinned.links, pinned.manifests, pinned.payloads), (2, 1, 1));
        assert_eq!(pinned.payload_bytes, payload.len() as u64);
        assert_eq!(report.manifests_without_observed_role, 2);
        assert!(store.unpin_artifact(&alpha, other).is_err());
        assert_eq!(ro.artifact_retention_pins(None, 20).unwrap().pins.len(), 2);
        store.unpin_artifact(&alpha, id).unwrap();
        store.unpin_artifact(&beta, id).unwrap();
        assert_eq!(
            ro.artifact_census(false)
                .unwrap()
                .manifests_without_observed_role,
            3
        );
        assert_eq!(ro.verify_artifact(id).unwrap(), a);
        assert_eq!(ro.verify_artifact(other).unwrap(), b);
    }
}
