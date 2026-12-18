//! Explicitly trusted Unix execution. This is not a sandbox: these commands
//! have the user's host privileges and network access.
use crate::{
    path::RepoPath,
    pipeline::{PipelinePlan, Task},
    restore::open_parent,
    run_store::{RunReceipt, RunStore},
};
use cap_std::{ambient_authority, fs::Dir};
use rusqlite::{TransactionBehavior, params};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const LOG_CAP: usize = 1 << 20;

impl RunStore {
    pub fn run_trusted_host(
        &self,
        plan: &PipelinePlan,
        materialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<RunReceipt> {
        let id = self.record(plan)?;
        let run = self.root().join(id.to_string());
        fs::create_dir(&run)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(run.join("owner.lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock)?;
        let captured = run.join("source");
        let c = self.connection()?;
        c.execute(
            "UPDATE runs SET state='running' WHERE id=?1 AND state='planned'",
            [id.to_string()],
        )
        .map_err(crate::repository::sql_error)?;
        if let Err(error) = materialize(&captured) {
            finish(self, id, "failed", Some("source materialization failed"))?;
            return Err(io::Error::new(error.kind(), format!("Run {id}: {error}")));
        }
        let def = self.definition(id)?;
        let base = Dir::open_ambient_dir(&captured, ambient_authority())?;
        let mut passed = BTreeSet::new();
        let mut failed_any = false;
        for (i, task_name) in plan.order.iter().enumerate() {
            if self.cancellation_requested(id)? {
                finish(self, id, "cancelled", Some("cancelled by request"))?;
                return self.receipt(id);
            }
            let task = def
                .tasks
                .iter()
                .find(|t| &t.name == task_name)
                .ok_or_else(|| io::Error::other("task absent from frozen pipeline"))?;
            if !task.needs.iter().all(|n| passed.contains(n)) {
                attempt(
                    &c,
                    id,
                    task_name,
                    "queued",
                    "blocked",
                    None,
                    Some("dependency did not succeed"),
                )?;
                failed_any = true;
                continue;
            }
            attempt(&c, id, task_name, "queued", "running", None, None)?;
            let result = execute(task, &base, &captured, &run, i, || {
                self.cancellation_requested(id)
            });
            match result {
                Ok((true, code, None)) => match self.capture_outputs(id, task, &captured) {
                    Ok(Some(_)) => {
                        passed.insert(task_name.clone());
                    }
                    Ok(None) => {
                        passed.insert(task_name.clone());
                        attempt(&c, id, task_name, "running", "succeeded", code, None)?;
                    }
                    Err(error) => {
                        failed_any = true;
                        attempt(
                            &c,
                            id,
                            task_name,
                            "running",
                            "failed",
                            code,
                            Some(&error.to_string()),
                        )?;
                    }
                },
                Ok((_, code, Some(why))) if why == "cancelled by request" => {
                    attempt(&c, id, task_name, "running", "cancelled", code, Some(&why))?;
                    finish(self, id, "cancelled", Some(&why))?;
                    return self.receipt(id);
                }
                Ok((_, code, why)) => {
                    failed_any = true;
                    attempt(&c, id, task_name, "running", "failed", code, why.as_deref())?;
                }
                Err(error) => {
                    failed_any = true;
                    attempt(
                        &c,
                        id,
                        task_name,
                        "running",
                        "failed",
                        None,
                        Some(&error.to_string()),
                    )?;
                }
            }
        }
        finish(
            self,
            id,
            if failed_any { "failed" } else { "succeeded" },
            None,
        )?;
        fs2::FileExt::unlock(&lock)?;
        self.receipt(id)
    }

    pub fn recover_interrupted(&self, id: Uuid) -> io::Result<RunReceipt> {
        let current = self.receipt(id)?;
        if current.state != "running" {
            return Ok(current);
        }
        let p = self.root().join(id.to_string()).join("owner.lock");
        let lock = fs::OpenOptions::new().read(true).write(true).open(p)?;
        fs2::FileExt::try_lock_exclusive(&lock)?;
        if self.receipt(id)?.state == "running" {
            finish(
                self,
                id,
                "interrupted",
                Some("runner exited before writing its terminal receipt"),
            )?;
        }
        fs2::FileExt::unlock(&lock)?;
        self.receipt(id)
    }
}

fn attempt(
    c: &rusqlite::Connection,
    id: Uuid,
    task: &str,
    prior: &str,
    state: &str,
    code: Option<i32>,
    reason: Option<&str>,
) -> io::Result<()> {
    if c.execute("UPDATE attempts SET state=?1,exit_code=?2,reason=?3 WHERE run=?4 AND task=?5 AND attempt=1 AND state=?6",
        params![state,code,reason,id.to_string(),task,prior]).map_err(crate::repository::sql_error)?!=1{
        return Err(io::Error::other("Run attempt state changed"));
    }
    Ok(())
}
fn finish(store: &RunStore, id: Uuid, state: &str, reason: Option<&str>) -> io::Result<()> {
    let mut c = store.connection()?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(crate::repository::sql_error)?;
    let task_state = match state {
        "interrupted" => "interrupted",
        "cancelled" => "cancelled",
        _ => "blocked",
    };
    tx.execute(
        "UPDATE attempts SET state=?1,reason=?2 WHERE run=?3 AND state IN ('queued','running')",
        params![task_state, reason, id.to_string()],
    )
    .map_err(crate::repository::sql_error)?;
    if tx
        .execute(
            "UPDATE runs SET state=?1 WHERE id=?2 AND state='running'",
            params![state, id.to_string()],
        )
        .map_err(crate::repository::sql_error)?
        != 1
    {
        return Err(io::Error::other("Run terminal state changed"));
    }
    tx.commit().map_err(crate::repository::sql_error)
}

fn execute(
    task: &Task,
    root: &Dir,
    source: &Path,
    run: &Path,
    index: usize,
    cancelled: impl Fn() -> io::Result<bool>,
) -> io::Result<(bool, Option<i32>, Option<String>)> {
    let directory = match &task.directory {
        Some(path) => {
            let _ = open_parent(root.try_clone()?, path)?;
            source.join(path)
        }
        None => source.to_owned(),
    };
    let mut out = File::create_new(run.join(format!("{index}.stdout")))?;
    let mut err = File::create_new(run.join(format!("{index}.stderr")))?;
    let mut command = Command::new(&task.argv[0]);
    command
        .args(&task.argv[1..])
        .current_dir(&directory)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .envs(&task.environment)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut guard = ChildGuard(Some(command.spawn()?));
    let child = guard
        .0
        .as_mut()
        .ok_or_else(|| io::Error::other("missing running child"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing stderr"))?;
    nonblocking(&stdout)?;
    nonblocking(&stderr)?;
    let mut captured_out = 0;
    let mut captured_err = 0;
    let start = Instant::now();
    let mut next_check = Instant::now();
    let (status, termination) = loop {
        drain(&mut stdout, &mut out, &mut captured_out)?;
        drain(&mut stderr, &mut err, &mut captured_err)?;
        if let Some(status) = child.try_wait()? {
            break (status, None);
        }
        if start.elapsed() >= Duration::from_secs(u64::from(task.timeout_seconds)) {
            stop(child);
            break (child.wait()?, Some("task deadline exceeded"));
        }
        if Instant::now() >= next_check {
            if cancelled()? {
                stop(child);
                break (child.wait()?, Some("cancelled by request"));
            }
            next_check = Instant::now() + Duration::from_millis(50);
        }
        thread::sleep(Duration::from_millis(10));
    };
    guard.0.take();
    drain(&mut stdout, &mut out, &mut captured_out)?;
    drain(&mut stderr, &mut err, &mut captured_err)?;
    out.sync_all()?;
    err.sync_all()?;
    if let Some(reason) = termination {
        return Ok((false, status.code(), Some(reason.into())));
    }
    if !status.success() {
        return Ok((false, status.code(), Some("command failed".into())));
    }
    for expected in &task.outputs {
        let _: RepoPath = expected.parse().map_err(io::Error::other)?;
        let (parent, leaf) = expected.rsplit_once('/').unwrap_or(("", expected));
        let cap = Dir::open_ambient_dir(&directory, ambient_authority())?;
        let at = if parent.is_empty() {
            cap
        } else {
            open_parent(cap, parent)?
        };
        if !at.symlink_metadata(leaf).is_ok_and(|m| m.is_file()) {
            return Ok((
                false,
                status.code(),
                Some(format!("missing or nonregular declared output {expected}")),
            ));
        }
    }
    Ok((true, status.code(), None))
}
fn nonblocking(fd: &impl AsFd) -> io::Result<()> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}
fn drain(reader: &mut impl Read, writer: &mut File, total: &mut usize) -> io::Result<()> {
    let mut buffer = [0u8; 16 * 1024];
    for _ in 0..32 {
        let n = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let allowed = n.min(LOG_CAP.saturating_sub(*total));
        if allowed != 0 {
            writer.write_all(&buffer[..allowed])?;
        }
        if *total <= LOG_CAP && allowed < n {
            writer.write_all(b"\n[Ravel truncated this stream]\n")?;
        }
        *total = total.saturating_add(n);
    }
    Ok(())
}
struct ChildGuard(Option<std::process::Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            stop(child);
            let _ = child.wait();
        }
    }
}
fn stop(child: &mut std::process::Child) {
    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
}
