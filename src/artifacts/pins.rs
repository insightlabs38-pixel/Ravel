//! Explicit retention roots independent of a Run, cache, or deployment.
//! These operations never delete artifact manifests or payloads.
use super::*;
use crate::refs::BranchName;
use crate::repository::sql_error;
use rusqlite::{Connection, TransactionBehavior, params};
use std::collections::BTreeMap;

const TABLE: &str = "artifact_retention_pins";
const MAX_PAGE: usize = 500;
const SET_METADATA: usize = 128 << 20;
const SET_OUTPUTS: usize = 262_144;

pub struct ArtifactPinChange {
    pub name: BranchName,
    pub expected: Option<ObjectId>,
    pub artifact: Option<ObjectId>,
}

#[derive(Debug, Serialize)]
pub struct ArtifactPinChangeReceipt {
    pub name: String,
    pub previous: Option<String>,
    pub artifact: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ArtifactPinSetReceipt {
    pub changes: Vec<ArtifactPinChangeReceipt>,
    pub verified_artifacts: usize,
    pub verified_distinct_payloads: usize,
    pub verified_logical_bytes: u64,
}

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

    /// Publish a whole set of exact name changes as one Runtime transaction.
    /// No Run, deployment, artifact bytes or source references are modified.
    pub fn apply_artifact_pin_set(
        &self,
        changes: &[ArtifactPinChange],
    ) -> io::Result<ArtifactPinSetReceipt> {
        let mut ordered = BTreeMap::new();
        for change in changes {
            if change.expected.is_none() && change.artifact.is_none() {
                return Err(invalid("a pin set change must name an old or new artifact"));
            }
            if ordered.insert(change.name.as_str(), change).is_some() {
                return Err(invalid("duplicate artifact pin name in one change set"));
            }
        }
        if ordered.is_empty() {
            return Err(invalid("artifact pin set is empty"));
        }
        let mut db = self.connection()?;
        let mut manifests = BTreeMap::new();
        let mut bodies = BTreeMap::<ObjectId, u64>::new();
        let mut remaining = self.artifact_byte_budget;
        {
            let tx = db.transaction().map_err(sql_error)?;
            check_pin_set(&tx, ordered.values().copied())?;
            let mut metadata = SET_METADATA;
            let mut outputs = SET_OUTPUTS;
            for &change in ordered.values() {
                let Some(id) = change.artifact else {
                    continue;
                };
                let std::collections::btree_map::Entry::Vacant(slot) = manifests.entry(id) else {
                    continue;
                };
                let text = exact_artifact_manifest(&tx, id)?;
                metadata = metadata.checked_sub(text.len()).ok_or_else(|| {
                    invalid("artifact pin set exceeds its manifest metadata budget")
                })?;
                let artifact = decode_record(id, &text)?;
                outputs = outputs
                    .checked_sub(artifact.entries.len())
                    .ok_or_else(|| invalid("artifact pin set exceeds its output count budget"))?;
                for entry in &artifact.entries {
                    remaining = remaining.checked_sub(entry.bytes).ok_or_else(|| {
                        invalid("artifact pin set exceeds its total logical byte budget")
                    })?;
                    let blob = entry.blob.parse().map_err(io::Error::other)?;
                    if bodies
                        .insert(blob, entry.bytes)
                        .is_some_and(|known| known != entry.bytes)
                    {
                        return Err(invalid("artifact pin set disagrees about a Blob's length"));
                    }
                }
                slot.insert(text);
            }
            tx.commit().map_err(sql_error)?;
        }
        if !bodies.is_empty() {
            let pool = self.output_artifact_pool()?;
            for (&id, &bytes) in &bodies {
                pool.copy_blob_sized(id, bytes, io::sink())?;
            }
        }
        // There is no payload-deletion operation. Recheck both named roots
        // and captured records under the write transaction, without rehashing
        // immutable bytes while other Runtime writers are blocked.
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        check_pin_set(&tx, ordered.values().copied())?;
        for (&id, captured) in &manifests {
            if exact_artifact_manifest(&tx, id)? != *captured {
                return Err(stale(
                    "artifact manifest changed before pin set publication",
                ));
            }
        }
        ensure_pin_table(&tx)?;
        let mut receipt = Vec::new();
        for &change in ordered.values() {
            match change.artifact {
                Some(id) => {
                    tx.execute(
                        "INSERT INTO artifact_retention_pins(name,artifact) VALUES(?1,?2)
                         ON CONFLICT(name) DO UPDATE SET artifact=excluded.artifact",
                        params![change.name.as_str(), &id.0[..]],
                    )
                    .map_err(sql_error)?;
                }
                None => {
                    tx.execute(
                        "DELETE FROM artifact_retention_pins WHERE name=?1",
                        [change.name.as_str()],
                    )
                    .map_err(sql_error)?;
                }
            }
            receipt.push(ArtifactPinChangeReceipt {
                name: change.name.as_str().to_owned(),
                previous: change.expected.map(|id| id.to_string()),
                artifact: change.artifact.map(|id| id.to_string()),
            });
            crate::bundle::restore_cut("artifact-pin-set-after-write");
        }
        tx.commit().map_err(sql_error)?;
        crate::bundle::restore_cut("artifact-pin-set-after-commit");
        Ok(ArtifactPinSetReceipt {
            changes: receipt,
            verified_artifacts: manifests.len(),
            verified_distinct_payloads: bodies.len(),
            verified_logical_bytes: self.artifact_byte_budget - remaining,
        })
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
    ensure_pin_table(db)?;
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

fn ensure_pin_table(db: &Connection) -> io::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS artifact_retention_pins(
               name TEXT PRIMARY KEY, artifact BLOB NOT NULL REFERENCES artifacts(id),
               CHECK(length(artifact)=32)
             ) WITHOUT ROWID, STRICT;",
    )
    .map_err(sql_error)
}

fn check_pin_set<'a>(
    db: &Connection,
    changes: impl Iterator<Item = &'a ArtifactPinChange>,
) -> io::Result<()> {
    let pins_exist = census::exists(db, TABLE)?;
    for change in changes {
        let current = if pins_exist {
            lookup(db, &change.name)?
        } else {
            None
        };
        if current != change.expected {
            return Err(stale("artifact pin set expected a different current name"));
        }
    }
    Ok(())
}

fn exact_artifact_manifest(db: &Connection, id: ObjectId) -> io::Result<String> {
    if !schema(db)? {
        return Err(missing());
    }
    let text = db
        .query_row(
            "SELECT CASE WHEN length(CAST(manifest AS BLOB))<=?2 THEN manifest END
             FROM artifacts WHERE id=?1",
            params![&id.0[..], ARTIFACT_MANIFEST_BYTES],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(sql_error)?
        .ok_or_else(missing)?;
    text.ok_or_else(|| invalid("artifact manifest exceeds byte budget"))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn two_artifacts(store: &RunStore) -> (ObjectId, ObjectId) {
        let pool = store.writable_artifact_pool().unwrap();
        let mut db = store.connection().unwrap();
        let tx = db.transaction().unwrap();
        let add = |path: &str| {
            let bytes = b"verified shared version body";
            let blob = pool.put_blob(bytes.as_slice(), bytes.len() as u64).unwrap();
            let entries = vec![ArtifactEntry {
                path: path.to_owned(),
                bytes: bytes.len() as u64,
                mode: Mode::File as u8,
                blob: blob.to_string(),
            }];
            let id = identity(&entries).unwrap();
            store_manifest(
                &tx,
                id,
                &Artifact {
                    id: id.to_string(),
                    entries,
                },
            )
            .unwrap();
            id
        };
        let ids = (add("app"), add("codec"));
        tx.commit().unwrap();
        ids
    }

    fn change(
        name: &str,
        expected: Option<ObjectId>,
        artifact: Option<ObjectId>,
    ) -> ArtifactPinChange {
        ArtifactPinChange {
            name: name.parse().unwrap(),
            expected,
            artifact,
        }
    }

    fn read_pin_pair(store: &RunStore, a: ObjectId, b: ObjectId) {
        let pins = store.artifact_retention_pins(None, 20).unwrap().pins;
        assert_eq!(pins.len(), 2);
        assert_eq!(
            (&*pins[0].name, &*pins[0].artifact),
            ("archive/app", a.to_string().as_str())
        );
        assert_eq!(
            (&*pins[1].name, &*pins[1].artifact),
            ("archive/codec", b.to_string().as_str())
        );
    }

    #[test]
    fn pin_set_validates_all_expected_roots_and_payloads_before_updating() {
        let temp = tempfile::tempdir().unwrap();
        let meta = temp.path().join(".ravel");
        fs::create_dir(&meta).unwrap();
        let store = RunStore::open(&meta, true).unwrap();
        let (a, b) = two_artifacts(&store);
        let initial = [
            change("archive/app", None, Some(a)),
            change("archive/codec", None, Some(b)),
        ];
        let swapped = [
            change("archive/app", Some(a), Some(b)),
            change("archive/codec", Some(b), Some(a)),
        ];
        let bytes = (2 * b"verified shared version body".len()) as u64;
        let tight = RunStore::open(&meta, false)
            .unwrap()
            .with_artifact_byte_budget(Some(bytes - 1));
        assert!(
            tight
                .apply_artifact_pin_set(&initial)
                .unwrap_err()
                .to_string()
                .contains("total logical byte budget")
        );
        assert!(
            store
                .artifact_retention_pins(None, 20)
                .unwrap()
                .pins
                .is_empty()
        );
        let receipt = store.apply_artifact_pin_set(&initial).unwrap();
        assert_eq!(receipt.verified_artifacts, 2);
        assert_eq!(receipt.verified_distinct_payloads, 1);
        assert_eq!(receipt.verified_logical_bytes, bytes);
        assert!(store.apply_artifact_pin_set(&initial).is_err());
        let stale = [
            change("archive/app", Some(a), None),
            change("archive/codec", Some(a), Some(b)),
        ];
        assert!(store.apply_artifact_pin_set(&stale).is_err());
        read_pin_pair(&store, a, b);
        let receipt = store.apply_artifact_pin_set(&swapped).unwrap();
        assert_eq!(receipt.changes[0].previous, Some(a.to_string()));
        read_pin_pair(&store, b, a);
        assert!(
            store
                .apply_artifact_pin_set(&[
                    change("archive/app", Some(b), None),
                    change("archive/app", Some(b), None)
                ])
                .is_err()
        );
        let mixed = [
            change("archive/app", Some(b), None),
            change("archive/new", None, Some(b)),
        ];
        store.apply_artifact_pin_set(&mixed).unwrap();
        let pins = store.artifact_retention_pins(None, 20).unwrap().pins;
        assert_eq!(
            (&*pins[0].name, &*pins[1].name),
            ("archive/codec", "archive/new")
        );
        assert_eq!(pins[1].artifact, b.to_string());
        store.verify_artifact(a).unwrap();
        store.verify_artifact(b).unwrap();
    }

    #[test]
    fn overlapping_pin_set_writers_publish_only_one_coherent_generation() {
        let temp = tempfile::tempdir().unwrap();
        let meta = temp.path().join(".ravel");
        fs::create_dir(&meta).unwrap();
        let store = RunStore::open(&meta, true).unwrap();
        let (a, b) = two_artifacts(&store);
        store
            .apply_artifact_pin_set(&[
                change("archive/app", None, Some(a)),
                change("archive/codec", None, Some(b)),
            ])
            .unwrap();
        let barrier = std::sync::Barrier::new(2);
        let (x, y) = std::thread::scope(|scope| {
            let writer = |target: ObjectId| {
                let local = RunStore::open(&meta, false).unwrap();
                let plan = [
                    change("archive/app", Some(a), Some(target)),
                    change("archive/codec", Some(b), Some(target)),
                ];
                barrier.wait();
                local.apply_artifact_pin_set(&plan)
            };
            let left = scope.spawn(move || writer(a));
            let right = scope.spawn(move || writer(b));
            (left.join().unwrap(), right.join().unwrap())
        });
        assert_ne!(x.is_ok(), y.is_ok());
        let winner = if x.is_ok() { a } else { b };
        assert_eq!(
            x.err().or_else(|| y.err()).unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        read_pin_pair(&store, winner, winner);
    }

    #[test]
    #[ignore = "subprocess-only SQLite interruption fixture"]
    fn pin_set_cut_child() {
        let meta = std::env::var_os("RAVEL_PIN_SET_TEST_ROOT").unwrap();
        let store = RunStore::open(Path::new(&meta), false).unwrap();
        let read = |key| std::env::var(key).unwrap().parse::<ObjectId>().unwrap();
        let (a, b) = (read("RAVEL_TEST_OLD_A"), read("RAVEL_TEST_OLD_B"));
        store
            .apply_artifact_pin_set(&[
                change("archive/app", Some(a), Some(b)),
                change("archive/codec", Some(b), Some(a)),
            ])
            .unwrap();
    }

    #[test]
    fn pin_set_recovers_before_and_after_sqlite_commit_without_mixed_names() {
        let temp = tempfile::tempdir().unwrap();
        let meta = temp.path().join(".ravel");
        fs::create_dir(&meta).unwrap();
        let store = RunStore::open(&meta, true).unwrap();
        let (a, b) = two_artifacts(&store);
        store
            .apply_artifact_pin_set(&[
                change("archive/app", None, Some(a)),
                change("archive/codec", None, Some(b)),
            ])
            .unwrap();
        for (cut, expected) in [
            ("artifact-pin-set-after-write", (a, b)),
            ("artifact-pin-set-after-commit", (b, a)),
        ] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "artifacts::pins::tests::pin_set_cut_child",
                    "--ignored",
                ])
                .env("RAVEL_TEST_BUNDLE_CUT", cut)
                .env("RAVEL_PIN_SET_TEST_ROOT", &meta)
                .env("RAVEL_TEST_OLD_A", a.to_string())
                .env("RAVEL_TEST_OLD_B", b.to_string())
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(81));
            read_pin_pair(
                &RunStore::open_read_only(&meta).unwrap(),
                expected.0,
                expected.1,
            );
        }
    }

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
