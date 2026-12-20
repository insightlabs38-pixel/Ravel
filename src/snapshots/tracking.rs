//! Local receipt for a verified upstream history, separate from published
//! Project refs, workspace bindings and CI/deployment events.
use super::*;
use serde::Serialize;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TrackingSource {
    pub(crate) remote: Uuid,
    pub(crate) branch: BranchName,
}

pub(crate) struct TrackingExpectation<'a> {
    pub(crate) name: &'a BranchName,
    pub(crate) expected: Option<ObjectId>,
    pub(crate) source: &'a TrackingSource,
}

pub(super) struct TrackingRow {
    pub(super) head: ObjectId,
    pub(super) source: TrackingSource,
}

#[derive(Debug, Serialize)]
pub struct SnapshotTrackingRef {
    pub name: String,
    pub snapshot: String,
    pub remote: Uuid,
    pub branch: String,
}

impl Project {
    pub fn snapshot_tracking_refs(&self) -> io::Result<Vec<SnapshotTrackingRef>> {
        let db = self.connection()?;
        if !has_tracking(&db)? {
            return Ok(Vec::new());
        }
        let mut query = db
            .prepare("SELECT name,id,remote,branch FROM snapshot_tracking ORDER BY name LIMIT 257")
            .map_err(sql_error)?;
        let mut rows = query.query([]).map_err(sql_error)?;
        let mut output = Vec::new();
        while let Some(row) = rows.next().map_err(sql_error)? {
            if output.len() >= MAX_EXCHANGE_REFS {
                return Err(invalid("Project tracking names exceed their limit"));
            }
            let name = row.get::<_, String>(0).map_err(sql_error)?;
            let snapshot = oid(row.get::<_, Vec<u8>>(1).map_err(sql_error)?)?;
            let remote = parse_remote(&row.get::<_, String>(2).map_err(sql_error)?)?;
            let branch = row.get::<_, String>(3).map_err(sql_error)?;
            name.parse::<BranchName>().map_err(io::Error::other)?;
            branch.parse::<BranchName>().map_err(io::Error::other)?;
            output.push(SnapshotTrackingRef {
                name,
                snapshot: snapshot.to_string(),
                remote,
                branch,
            });
        }
        Ok(output)
    }

    /// Validate the receive destination before opening or copying any remote record.
    pub(crate) fn tracking_bindings(
        &self,
        request: &TrackingExpectation<'_>,
    ) -> io::Result<BTreeMap<Uuid, (Uuid, PathBuf)>> {
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        require_expected(&tx, request)?;
        bindings(&tx)
    }

    // A final Project transaction pins every exact Snapshot row and advances
    // the tracking ref together. Native retention is append-only across
    // independent databases, with matching deterministic receipts on retry.
    pub(crate) fn install_tracking_history(
        &self,
        request: &TrackingExpectation<'_>,
        history: &[Snapshot],
        manifests: &BTreeMap<ObjectId, ManifestVersion>,
        repositories: &BTreeMap<Uuid, Repository>,
        expected_bindings: &BTreeMap<Uuid, (Uuid, PathBuf)>,
        before_publish: impl FnOnce(),
    ) -> io::Result<()> {
        let head = history
            .last()
            .ok_or_else(|| invalid("empty Project tracking history"))?;
        if request
            .expected
            .is_some_and(|base| !history.iter().any(|snapshot| snapshot.id == base))
        {
            return Err(stale(
                "remote Project history does not extend the tracked Snapshot",
            ));
        }

        // Record native roots before Project visibility, outside its write
        // transaction. The same Snapshot always retries the same receipts.
        let mut retained: BTreeMap<Uuid, Vec<(Uuid, Pin)>> = BTreeMap::new();
        let mut existing: BTreeMap<Uuid, Vec<(Uuid, Pin)>> = BTreeMap::new();
        {
            let mut db = self.connection()?;
            let tx = db.transaction().map_err(sql_error)?;
            require_bindings(&tx, expected_bindings)?;
            require_expected(&tx, request)?;
            for snapshot in history {
                if let Some(old) = read_snapshot(&tx, snapshot.id)? {
                    if old != *snapshot {
                        return Err(invalid("fetched Snapshot differs from the local exact row"));
                    }
                    let operation: String = tx
                        .query_row(
                            "SELECT operation FROM snapshots WHERE id=?1",
                            [&snapshot.id.0[..]],
                            |row| row.get(0),
                        )
                        .map_err(sql_error)?;
                    let operation = uuid(&operation)?;
                    for &pin in &snapshot.pins {
                        existing
                            .entry(pin.repository)
                            .or_default()
                            .push((operation, pin));
                    }
                    continue;
                }
                let op = tracking_operation(self.info().id, snapshot.id);
                for &pin in &snapshot.pins {
                    retained.entry(pin.repository).or_default().push((op, pin));
                }
            }
        }
        for (id, pins) in &existing {
            repositories
                .get(id)
                .ok_or_else(|| invalid("missing existing tracked repository"))?
                .verify_project_pin_rows(self.info().id, pins)?;
        }
        for (id, pins) in &retained {
            repositories
                .get(id)
                .ok_or_else(|| invalid("missing tracked native repository"))?
                .retain_tracking_pins(self.info().id, pins)?;
        }
        before_publish();

        let mut db = self.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        require_bindings(&tx, expected_bindings)?;
        require_expected(&tx, request)?;
        create_schema(&tx)?;
        crate::project_workspace::ensure_schema(&tx)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS snapshot_tracking(
                 name TEXT PRIMARY KEY, id BLOB NOT NULL REFERENCES snapshots(id),
                 remote TEXT NOT NULL, branch TEXT NOT NULL
             ) WITHOUT ROWID, STRICT;
             CREATE TABLE IF NOT EXISTS snapshot_tracking_only(
                 id BLOB PRIMARY KEY REFERENCES snapshots(id)
             ) WITHOUT ROWID, STRICT;
             PRAGMA user_version=5;",
        )
        .map_err(sql_error)?;

        let mut seen = BTreeSet::new();
        let mut registered = BTreeSet::new();
        let mut insert = tx
            .prepare(
                "INSERT INTO snapshots(id,manifest,parent,content,pin_count,operation)
             VALUES(?1,?2,?3,?4,?5,?6)",
            )
            .map_err(sql_error)?;
        let mut pin_insert = tx
            .prepare(
                "INSERT INTO snapshot_pins(snapshot,component,repository,commit_id,tree_id)
             VALUES(?1,?2,?3,?4,?5)",
            )
            .map_err(sql_error)?;
        for snapshot in history {
            let parent = snapshot.parents.first().copied();
            if snapshot.parents.len() > 1
                || parent.is_some_and(|id| !seen.contains(&id))
                || !seen.insert(snapshot.id)
            {
                return Err(invalid("invalid fetched Project ancestry order"));
            }
            if let Some(old) = read_snapshot(&tx, snapshot.id)? {
                if old != *snapshot {
                    return Err(invalid("concurrent Snapshot differs from fetched Snapshot"));
                }
                continue;
            }
            let manifest = manifests
                .get(&snapshot.manifest)
                .ok_or_else(|| invalid("missing fetched Project manifest"))?;
            if registered.insert(manifest.id)
                && crate::project::register_manifest(&tx, &manifest.manifest)? != manifest.id
            {
                return Err(invalid("fetched manifest identity changed"));
            }
            let op = tracking_operation(self.info().id, snapshot.id);
            insert
                .execute(params![
                    &snapshot.id.0[..],
                    &snapshot.manifest.0[..],
                    parent.as_ref().map(|id| &id.0[..]),
                    &snapshot.content.0[..],
                    snapshot.pins.len(),
                    op.to_string(),
                ])
                .map_err(sql_error)?;
            for p in &snapshot.pins {
                pin_insert
                    .execute(params![
                        &snapshot.id.0[..],
                        p.component.to_string(),
                        p.repository.to_string(),
                        &p.commit.0[..],
                        &p.tree.0[..],
                    ])
                    .map_err(sql_error)?;
            }
            tx.execute(
                "INSERT INTO snapshot_tracking_only(id) VALUES(?1)",
                [&snapshot.id.0[..]],
            )
            .map_err(sql_error)?;
            if read_snapshot(&tx, snapshot.id)?.as_ref() != Some(snapshot) {
                return Err(invalid(
                    "stored tracking Snapshot differs from the exact fetch",
                ));
            }
        }
        drop(insert);
        drop(pin_insert);

        if request.expected.is_none() {
            let count = tx
                .query_row("SELECT count(*) FROM snapshot_tracking", [], |r| {
                    r.get::<_, usize>(0)
                })
                .map_err(sql_error)?;
            if count >= MAX_EXCHANGE_REFS {
                return Err(invalid("Project tracking ref count exceeds limit"));
            }
        }
        tx.execute(
            "INSERT INTO snapshot_tracking(name,id,remote,branch) VALUES(?1,?2,?3,?4)
             ON CONFLICT(name) DO UPDATE SET id=excluded.id",
            params![
                request.name.as_str(),
                &head.id.0[..],
                request.source.remote.to_string(),
                request.source.branch.as_str()
            ],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }
}

fn require_bindings(db: &Connection, expected: &BTreeMap<Uuid, (Uuid, PathBuf)>) -> io::Result<()> {
    if &bindings(db)? != expected {
        return Err(stale("Project component bindings changed during fetch"));
    }
    Ok(())
}

fn require_expected(db: &Connection, request: &TrackingExpectation<'_>) -> io::Result<()> {
    let current = read_tracking(db, request.name)?;
    if current.as_ref().map(|row| row.head) != request.expected {
        return Err(stale(
            "local tracking Snapshot does not match its exact expectation",
        ));
    }
    if current
        .as_ref()
        .is_some_and(|row| &row.source != request.source)
    {
        return Err(stale(
            "tracking name already belongs to a different remote or branch",
        ));
    }
    Ok(())
}

pub(super) fn has_tracking_only(db: &Connection) -> io::Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='snapshot_tracking_only' AND type='table')",
                 [], |r| r.get(0)).map_err(sql_error)
}

pub(super) fn tracking_only(db: &Connection, id: ObjectId) -> io::Result<bool> {
    if !has_tracking_only(db)? {
        return Ok(false);
    }
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM snapshot_tracking_only WHERE id=?1)",
        [&id.0[..]],
        |r| r.get(0),
    )
    .map_err(sql_error)
}

fn has_tracking(db: &Connection) -> io::Result<bool> {
    db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='snapshot_tracking' AND type='table')",
                 [], |r| r.get(0)).map_err(sql_error)
}

fn parse_remote(value: &str) -> io::Result<Uuid> {
    let id = Uuid::parse_str(value).map_err(io::Error::other)?;
    if id.is_nil() {
        return Err(invalid("tracking remote identity is nil"));
    }
    Ok(id)
}

pub(super) fn read_tracking(db: &Connection, name: &BranchName) -> io::Result<Option<TrackingRow>> {
    if !has_tracking(db)? {
        return Ok(None);
    }
    db.query_row(
        "SELECT id,remote,branch FROM snapshot_tracking WHERE name=?1",
        [name.as_str()],
        |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        },
    )
    .optional()
    .map_err(sql_error)?
    .map(|(head, remote, branch)| {
        Ok(TrackingRow {
            head: oid(head)?,
            source: TrackingSource {
                remote: parse_remote(&remote)?,
                branch: branch.parse().map_err(io::Error::other)?,
            },
        })
    })
    .transpose()
}

fn tracking_operation(project: Uuid, id: ObjectId) -> Uuid {
    let mut h = blake3::Hasher::new_derive_key("ravel project tracking retention v1");
    h.update(project.as_bytes());
    h.update(&id.0);
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&h.finalize().as_bytes()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80; // custom version, not a random local operation
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}
