//! The durable outbox coalesces to the latest exact ref publication.
//! UDP is only a same-host wake hint; a watcher authorizes nothing from it.
use crate::{project::Project, refs::BranchName, repository::sql_error};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    cell::Cell,
    io,
    net::{Ipv4Addr, UdpSocket},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(120);
const RECONCILE: Duration = Duration::from_secs(10);
const MAX_LISTENERS: usize = 128;

pub(crate) fn ensure_outbox(db: &Connection) -> io::Result<()> {
    if exists(db, "project_ref_outbox")? {
        return Ok(());
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_ref_outbox(
            name TEXT PRIMARY KEY REFERENCES snapshot_refs(name) ON DELETE CASCADE,
            epoch INTEGER NOT NULL CHECK(epoch>0),
            previous BLOB CHECK(previous IS NULL OR length(previous)=32),
            target BLOB NOT NULL CHECK(length(target)=32)
        ) WITHOUT ROWID, STRICT;
        CREATE TRIGGER IF NOT EXISTS project_ref_publish_insert AFTER INSERT ON snapshot_refs BEGIN
            INSERT INTO project_ref_outbox(name,epoch,previous,target) VALUES(NEW.name,1,NULL,NEW.id);
        END;
        CREATE TRIGGER IF NOT EXISTS project_ref_publish_update AFTER UPDATE OF id ON snapshot_refs
            WHEN OLD.id != NEW.id BEGIN
            INSERT INTO project_ref_outbox(name,epoch,previous,target) VALUES(NEW.name,1,OLD.id,NEW.id)
            ON CONFLICT(name) DO UPDATE SET epoch=epoch+1,previous=OLD.id,target=NEW.id;
        END;",
    )
    .map_err(sql_error)
}

/// A successful publication is never contingent on a best-effort notification.
pub(crate) fn notify(connection: &Connection, reference: &BranchName) {
    let _ = notify_local(connection, reference);
}

fn notify_local(connection: &Connection, reference: &BranchName) -> io::Result<()> {
    if !exists(connection, "project_ref_listeners")? {
        return Ok(());
    }
    let mut query = connection
        .prepare(
            "SELECT token,port FROM project_ref_listeners WHERE reference=?1 AND expires>?2
             ORDER BY token LIMIT 128",
        )
        .map_err(sql_error)?;
    let mut rows = query
        .query(params![reference.as_str(), now()?])
        .map_err(sql_error)?;
    let Some(row) = rows.next().map_err(sql_error)? else {
        return Ok(());
    };
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_nonblocking(true)?;
    let send = |row: &rusqlite::Row<'_>| -> io::Result<()> {
        let bytes = row.get::<_, Vec<u8>>(0).map_err(sql_error)?;
        let port = row.get::<_, u16>(1).map_err(sql_error)?;
        if bytes.len() != 16 || port == 0 {
            return Ok(());
        }
        let _ = socket.send_to(&bytes, (Ipv4Addr::LOCALHOST, port));
        Ok(())
    };
    send(row)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        send(row)?;
    }
    Ok(())
}

pub struct RefWake<'a> {
    project: &'a Project,
    reference: BranchName,
    token: Uuid,
    socket: UdpSocket,
    refreshed: Cell<u64>,
}

impl<'a> RefWake<'a> {
    pub(crate) fn open(project: &'a Project, reference: &BranchName) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let signal = Self {
            project,
            reference: reference.clone(),
            token: Uuid::new_v4(),
            socket,
            refreshed: Cell::new(0),
        };
        let mut db = project.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS project_ref_listeners(
                 token BLOB PRIMARY KEY CHECK(length(token)=16), reference TEXT NOT NULL,
                 port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
                 expires INTEGER NOT NULL
             ) WITHOUT ROWID, STRICT;
             CREATE INDEX IF NOT EXISTS project_ref_listener_ref
                ON project_ref_listeners(reference,expires);",
        )
        .map_err(sql_error)?;
        if exists(&tx, "snapshot_refs")? {
            ensure_outbox(&tx)?;
        }
        let time = now()?;
        signal.renew(&tx, time)?;
        tx.commit().map_err(sql_error)?;
        signal.refreshed.set(time);
        Ok(signal)
    }

    fn renew(&self, db: &Connection, time: u64) -> io::Result<()> {
        db.execute(
            "DELETE FROM project_ref_listeners WHERE expires<=?1",
            [time],
        )
        .map_err(sql_error)?;
        let count = db
            .query_row(
                "SELECT count(*) FROM project_ref_listeners WHERE reference=?1 AND token!=?2",
                params![self.reference.as_str(), self.token.as_bytes().as_slice()],
                |row| row.get::<_, usize>(0),
            )
            .map_err(sql_error)?;
        if count >= MAX_LISTENERS {
            return Err(io::Error::other(
                "Project ref watch registrations exceed limit",
            ));
        }
        db.execute(
            "INSERT INTO project_ref_listeners(token,reference,port,expires) VALUES(?1,?2,?3,?4)
             ON CONFLICT(token) DO UPDATE SET expires=excluded.expires",
            params![
                self.token.as_bytes().as_slice(),
                self.reference.as_str(),
                self.socket.local_addr()?.port(),
                time.checked_add(LEASE.as_secs())
                    .ok_or_else(|| io::Error::other("listener lease overflow"))?,
            ],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    pub fn epoch(&self) -> io::Result<u64> {
        let db = self.project.connection()?;
        if !exists(&db, "project_ref_outbox")? {
            return Ok(0);
        }
        Ok(db
            .query_row(
                "SELECT epoch FROM project_ref_outbox WHERE name=?1",
                [self.reference.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?
            .unwrap_or(0))
    }

    /// Reconcile across lost packets or other hosts; ordinary local updates
    /// return immediately, never treating the notification as source evidence.
    pub fn wait_after(&self, seen: u64) -> io::Result<()> {
        let time = now()?;
        if time
            .checked_sub(self.refreshed.get())
            .is_none_or(|age| age >= LEASE.as_secs() / 3)
        {
            let mut db = self.project.connection()?;
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_error)?;
            self.renew(&tx, time)?;
            tx.commit().map_err(sql_error)?;
            self.refreshed.set(time);
        }
        if self.epoch()? == seen {
            self.receive_hint(RECONCILE)?;
        }
        Ok(())
    }

    /// In-process stop notification for an owner of this exact listener.
    pub(crate) fn stop_notifier(&self) -> io::Result<impl FnOnce() + use<>> {
        let port = self.socket.local_addr()?.port();
        let token = self.token;
        Ok(move || {
            if let Ok(socket) = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) {
                let _ = socket.send_to(token.as_bytes(), (Ipv4Addr::LOCALHOST, port));
            }
        })
    }

    fn receive_hint(&self, timeout: Duration) -> io::Result<bool> {
        let until = Instant::now() + timeout;
        let mut buf = [0u8; 64];
        for _ in 0..32 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            self.socket.set_read_timeout(Some(left))?;
            match self.socket.recv_from(&mut buf) {
                Ok((n, from)) if from.ip().is_loopback() && &buf[..n] == self.token.as_bytes() => {
                    return Ok(true);
                }
                Ok(_) => (),
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(false);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => (),
                Err(err) => return Err(err),
            }
        }
        Ok(false)
    }
}

impl Drop for RefWake<'_> {
    fn drop(&mut self) {
        if let Ok(db) = self.project.connection() {
            let _ = db.execute(
                "DELETE FROM project_ref_listeners WHERE token=?1",
                [self.token.as_bytes().as_slice()],
            );
        }
    }
}

fn now() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(io::Error::other)
}

fn exists(db: &Connection, table: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format::Identity, project::ComponentSpec, repository::Repository};
    use std::{collections::BTreeMap, fs, process::Command};

    fn fixture() -> (tempfile::TempDir, Project) {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        let proj = tmp.path().join("project");
        fs::create_dir(&app).unwrap();
        fs::create_dir(&proj).unwrap();
        let repo = Repository::initialize(&app).unwrap();
        fs::write(app.join("stable"), b"immutable fixture").unwrap();
        repo.stage_files(vec!["stable".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            Identity {
                name: b"Fixture".to_vec(),
                email: b"fixture@example.test".to_vec(),
                seconds: 9268,
                offset_minutes: 0,
            },
            b"ref signal fixture".to_vec(),
        )
        .unwrap();
        let project = Project::initialize(&proj, "wake").unwrap();
        project
            .add_component(
                &repo,
                ComponentSpec {
                    name: "source".into(),
                    mount: "source".into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        (tmp, project)
    }

    #[test]
    fn exact_ref_events_wake_only_their_registered_local_watchers() {
        let (_temp, project) = fixture();
        let main = "main".parse().unwrap();
        let unrelated = "other".parse().unwrap();
        let left = RefWake::open(&project, &main).unwrap();
        let other = RefWake::open(&project, &unrelated).unwrap();
        assert_eq!(left.epoch().unwrap(), 0);
        let intent = project
            .prepare_snapshot(&main, None, &BTreeMap::new())
            .unwrap();
        assert_eq!(left.epoch().unwrap(), 0);
        let first = project.resume_snapshot(intent.operation).unwrap();
        assert_eq!(left.epoch().unwrap(), 1);
        assert!(left.receive_hint(Duration::from_secs(2)).unwrap());
        assert_eq!(other.epoch().unwrap(), 0);
        assert!(!other.receive_hint(Duration::from_millis(30)).unwrap());

        project
            .fork_snapshot(
                &unrelated,
                &crate::snapshots::SnapshotSelector::Id(first.id),
            )
            .unwrap();
        assert!(other.receive_hint(Duration::from_secs(2)).unwrap());
        assert_eq!(other.epoch().unwrap(), 1);
        assert!(!left.receive_hint(Duration::from_millis(30)).unwrap());

        let forged = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        forged
            .send_to(b"not-a-live-event", left.socket.local_addr().unwrap())
            .unwrap();
        assert!(!left.receive_hint(Duration::from_millis(30)).unwrap());
        assert_eq!(left.epoch().unwrap(), 1);
    }

    #[test]
    fn durable_ref_epoch_recovers_an_abrupt_exit_before_notifying() {
        for (boundary, committed) in [("before-publication", false), ("after-publication", true)] {
            let (_temp, project) = fixture();
            let main = "main".parse().unwrap();
            let wake = RefWake::open(&project, &main).unwrap();
            let intent = project
                .prepare_snapshot(&main, None, &BTreeMap::new())
                .unwrap();
            let epoch = wake.epoch().unwrap();
            let cut = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "snapshots::tests::snapshot_cut_child"])
                .env("RAVEL_TEST_SNAPSHOT_ROOT", &project.info().root)
                .env(
                    "RAVEL_TEST_SNAPSHOT_OPERATION",
                    intent.operation.to_string(),
                )
                .env("RAVEL_TEST_SNAPSHOT_CUT", boundary)
                .env("RAVEL_TEST_SNAPSHOT_POS", "0")
                .status()
                .unwrap();
            assert_eq!(cut.code(), Some(72));
            assert_eq!(wake.epoch().unwrap(), epoch + u64::from(committed));
            assert!(!wake.receive_hint(Duration::from_millis(30)).unwrap());
            assert_eq!(
                project.snapshot_ref(&main).unwrap(),
                committed.then_some(intent.snapshot.id)
            );
            if committed {
                // This returns without the ten-second reconciliation timeout.
                let start = Instant::now();
                wake.wait_after(epoch).unwrap();
                assert!(start.elapsed() < Duration::from_secs(2));
                project.resume_snapshot(intent.operation).unwrap();
                assert_eq!(wake.epoch().unwrap(), epoch + 1);
            }
        }
    }
}
