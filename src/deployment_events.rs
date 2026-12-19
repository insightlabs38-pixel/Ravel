//! Transactional deployment wake epochs; datagrams are latency hints only.
use crate::{deployment_follow, repository::sql_error, run_store::RunStore};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    io,
    net::{Ipv4Addr, UdpSocket},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const RECONCILE: Duration = Duration::from_secs(10);
const LEASE_SECONDS: u64 = 120;

pub(crate) struct Wake<'a> {
    store: &'a RunStore,
    name: &'a str,
    token: Uuid,
    socket: UdpSocket,
    renewed: Instant,
}

impl<'a> Wake<'a> {
    pub(crate) fn register(store: &'a RunStore, name: &'a str) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let participant = Self {
            store,
            name,
            token: Uuid::new_v4(),
            socket,
            renewed: Instant::now(),
        };
        let mut db = store.connection()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if !has_table(&tx, "deployment_listeners")? {
            deployment_follow::ensure_follow(&tx)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS deployment_epochs(
                    name TEXT PRIMARY KEY REFERENCES deployments(name),
                    epoch INTEGER NOT NULL CHECK(epoch>0)
                ) WITHOUT ROWID, STRICT;
                CREATE TABLE IF NOT EXISTS deployment_listeners(
                    name TEXT PRIMARY KEY REFERENCES deployments(name),
                    token BLOB NOT NULL CHECK(length(token)=16),
                    port INTEGER NOT NULL CHECK(port BETWEEN 1 AND 65535),
                    expires INTEGER NOT NULL
                ) WITHOUT ROWID, STRICT;
                CREATE INDEX IF NOT EXISTS deployment_follows_by_pipeline ON deployment_follows(pipeline);
                CREATE TRIGGER IF NOT EXISTS deployment_desired_event
                  AFTER UPDATE OF desired ON deployments WHEN OLD.desired IS NOT NEW.desired BEGIN
                    INSERT INTO deployment_epochs(name,epoch) VALUES(NEW.name,1)
                    ON CONFLICT(name) DO UPDATE SET epoch=epoch+1;
                END;
                CREATE TRIGGER IF NOT EXISTS deployment_success_event
                  AFTER UPDATE OF state ON runs WHEN NEW.state='succeeded' AND OLD.state!='succeeded' BEGIN
                    INSERT INTO deployment_epochs(name,epoch)
                    SELECT name,1 FROM deployment_follows WHERE pipeline=NEW.pipeline
                    ON CONFLICT(name) DO UPDATE SET epoch=epoch+1;
                END;",
            ).map_err(sql_error)?;
        }
        tx.execute(
            "INSERT INTO deployment_listeners(name,token,port,expires) VALUES(?1,?2,?3,?4)
             ON CONFLICT(name) DO UPDATE SET token=excluded.token,port=excluded.port,expires=excluded.expires",
            params![name, participant.token.as_bytes().as_slice(), participant.socket.local_addr()?.port(), now()? + LEASE_SECONDS],
        ).map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(participant)
    }

    pub(crate) fn epoch(&self, db: &Connection) -> io::Result<i64> {
        Ok(db
            .query_row(
                "SELECT epoch FROM deployment_epochs WHERE name=?1",
                [self.name],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql_error)?
            .unwrap_or(0))
    }

    pub(crate) fn wait(&mut self, db: &Connection, seen: Option<i64>) -> io::Result<()> {
        if self.renewed.elapsed().as_secs() >= LEASE_SECONDS / 3 {
            db.execute(
                "UPDATE deployment_listeners SET expires=?3 WHERE name=?1 AND token=?2",
                params![
                    self.name,
                    self.token.as_bytes().as_slice(),
                    now()? + LEASE_SECONDS
                ],
            )
            .map_err(sql_error)?;
            self.renewed = Instant::now();
        }
        if let Some(seen) = seen {
            // Observe races between reconciliation and sleeping without waiting
            // for fall-back when SQLite already contains a different epoch.
            if self.epoch(db)? != seen {
                return Ok(());
            }
        }
        self.receive(RECONCILE)
    }

    fn receive(&self, timeout: Duration) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        let mut payload = [0; 64];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            self.socket.set_read_timeout(Some(left))?;
            match self.socket.recv_from(&mut payload) {
                Ok((length, sender))
                    if sender.ip().is_loopback() && &payload[..length] == self.token.as_bytes() =>
                {
                    return Ok(());
                }
                Ok(_) => (),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
                Err(error) => return Err(error),
            }
        }
    }

    // Clone only the socket and token; the serving thread may stop while
    // the reconciler owns the original registration and its lease.
    pub(crate) fn stop_notifier(&self) -> io::Result<impl FnOnce() + use<>> {
        let socket = self.socket.try_clone()?;
        let token = self.token;
        Ok(move || {
            if let Ok(address) = socket.local_addr() {
                let _ = socket.send_to(token.as_bytes(), address);
            }
        })
    }
}

impl Drop for Wake<'_> {
    fn drop(&mut self) {
        if let Ok(db) = self.store.connection() {
            let _ = db.execute(
                "DELETE FROM deployment_listeners WHERE name=?1 AND token=?2",
                params![self.name, self.token.as_bytes().as_slice()],
            );
        }
    }
}

pub(crate) fn desired_committed(db: &Connection, name: &str) {
    let _ = notify(
        db,
        "SELECT token,port FROM deployment_listeners WHERE name=?1 AND expires>?2",
        name,
    );
}

#[cfg(unix)]
pub(crate) fn run_committed(db: &Connection, run: Uuid) {
    let _ = notify(
        db,
        "SELECT token,port FROM deployment_listeners JOIN deployment_follows USING(name)
         WHERE pipeline=(SELECT pipeline FROM runs WHERE id=?1 AND impact IS NULL) AND expires>?2",
        &run.to_string(),
    );
}

fn notify(db: &Connection, sql: &str, key: &str) -> io::Result<()> {
    if !has_table(db, "deployment_listeners")? {
        return Ok(());
    }
    let mut statement = db.prepare(sql).map_err(sql_error)?;
    let mut rows = statement.query(params![key, now()?]).map_err(sql_error)?;
    let Some(first) = rows.next().map_err(sql_error)? else {
        return Ok(());
    };
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_nonblocking(true)?;
    let send = |row: &rusqlite::Row<'_>| -> io::Result<()> {
        let token: Vec<u8> = row.get(0).map_err(sql_error)?;
        let port: u16 = row.get(1).map_err(sql_error)?;
        if token.len() == 16 && port != 0 {
            let _ = socket.send_to(&token, (Ipv4Addr::LOCALHOST, port));
        }
        Ok(())
    };
    send(first)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        send(row)?;
    }
    Ok(())
}

fn has_table(db: &Connection, name: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn now() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::StaticSite;
    use std::process::Command;

    #[test]
    fn epoch_is_durable_at_success_without_a_notification_and_rolls_back_uncommitted() {
        for committed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let store = RunStore::open(root.path(), true).unwrap();
            let listener = StaticSite::listen((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
            store
                .create_deployment("demo", listener.local_addr().unwrap().port())
                .unwrap();
            store
                .follow_deployment("demo", crate::object::ObjectId([7; 32]), "page")
                .unwrap();
            let mut wake = Wake::register(&store, "demo").unwrap();
            let db = store.connection().unwrap();
            let zero = [0_u8; 32];
            db.execute("INSERT INTO runs(id,history,content,pipeline,config,definition,state) VALUES('manual',?1,?1,?2,?1,'{}','running')",
                params![&zero[..], &[7_u8;32][..]]).unwrap();
            assert_eq!(wake.epoch(&db).unwrap(), 0);
            let cut = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "deployment_events::tests::event_cut_child"])
                .env("RAVEL_RUNTIME_EVENT_CHILD", root.path())
                .env(
                    "RAVEL_RUNTIME_EVENT_COMMIT",
                    if committed { "yes" } else { "no" },
                )
                .status()
                .unwrap();
            assert_eq!(cut.code(), Some(76));
            assert_eq!(wake.epoch(&db).unwrap(), i64::from(committed));
            if committed {
                let started = Instant::now();
                wake.wait(&db, Some(0)).unwrap();
                assert!(started.elapsed() < Duration::from_secs(2));
            }

            assert_eq!(
                db.query_row("SELECT state FROM runs WHERE id='manual'", [], |row| row
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
                if committed { "succeeded" } else { "running" }
            );
        }
    }

    #[test]
    fn event_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_RUNTIME_EVENT_CHILD") else {
            return;
        };
        let store = RunStore::open(std::path::Path::new(&root), false).unwrap();
        let mut db = store.connection().unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        tx.execute("UPDATE runs SET state='succeeded' WHERE id='manual'", [])
            .unwrap();
        if std::env::var("RAVEL_RUNTIME_EVENT_COMMIT").unwrap() == "yes" {
            tx.commit().unwrap();
        }
        std::process::exit(76);
    }
}
