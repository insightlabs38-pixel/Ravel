#[cfg(windows)]
mod windows {
    use fs2::FileExt;
    use std::{
        env, fs,
        io::{self, Read, Write},
        os::windows::io::AsRawHandle,
        path::{Path, PathBuf},
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    use win32job::{ExtendedLimitInfo, Job};

    fn until(label: &str, mut predicate: impl FnMut() -> io::Result<bool>) -> io::Result<()> {
        let limit = Instant::now() + Duration::from_secs(5);
        while Instant::now() < limit {
            if predicate()? {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(io::Error::new(io::ErrorKind::TimedOut, label))
    }

    fn holder(scratch: &Path) -> io::Result<()> {
        let file = fs::File::create(scratch.join("held"))?;
        FileExt::lock_exclusive(&file)?;
        fs::write(scratch.join("ready"), b"grandchild holds the lock")?;
        // Exceeds every qualification window. An unsuccessful probe still
        // cannot leave an indefinitely sleeping test fixture.
        let timeout = Instant::now() + Duration::from_secs(24);
        while !scratch.join("allow-normal-end").is_file() && Instant::now() < timeout {
            thread::sleep(Duration::from_millis(10));
        }
        fs::write(
            scratch.join("normal-end"),
            b"holder completed without cancellation",
        )
    }

    fn worker(binary: &Path, scratch: &Path) -> io::Result<()> {
        let mut gate = [0];
        if io::stdin().read(&mut gate)? == 0 {
            fs::write(scratch.join("gate-closed"), b"no work was authorized")?;
            return Ok(());
        }
        if gate != *b"R" {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid gate"));
        }
        if Command::new(binary)
            .arg("holder")
            .arg(scratch)
            .stdin(Stdio::null())
            .status()?
            .success()
        {
            Ok(())
        } else {
            Err(io::Error::other("holder exited unsuccessfully"))
        }
    }

    fn gated(binary: &Path, scratch: &Path) -> io::Result<Child> {
        Command::new(binary)
            .arg("worker")
            .arg(scratch)
            .stdin(Stdio::piped())
            .spawn()
    }

    fn spawn_owned(binary: &Path, scratch: &Path) -> io::Result<(Job, Child)> {
        let mut limits = ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();
        let job = Job::create_with_limit_info(&limits).map_err(io::Error::other)?;
        let mut child = gated(binary, scratch)?;
        let mut gate = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("owned child gate was not created"))?;
        if let Err(error) = job.assign_process(child.as_raw_handle() as isize) {
            // No task was allowed to start. The internally launched child
            // reads EOF and exits; wait only for that exact owned handle.
            drop(gate);
            let _ = child.wait();
            return Err(io::Error::other(error));
        }
        gate.write_all(b"R")?;
        Ok((job, child))
    }

    fn wait_ready(scratch: &Path) -> io::Result<fs::File> {
        until("owned descendant never announced readiness", || {
            Ok(scratch.join("ready").is_file())
        })?;
        let handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(scratch.join("held"))?;
        match FileExt::try_lock_exclusive(&handle) {
            Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                Ok(handle)
            }
            Err(error) => Err(error),
            Ok(()) => Err(io::Error::other("descendant did not own the lock")),
        }
    }

    fn released(label: &str, handle: &fs::File) -> io::Result<()> {
        until(label, || match FileExt::try_lock_exclusive(handle) {
            Ok(()) => Ok(true),
            Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                Ok(false)
            }
            Err(error) => Err(error),
        })
    }

    fn cut_owner(binary: &Path, scratch: &Path, before_assignment: bool) -> io::Result<()> {
        if before_assignment {
            let _unassigned = gated(binary, scratch)?;
            // The OS closes the only write side. No user task was released.
            std::process::exit(86);
        }
        let (_job, _child) = spawn_owned(binary, scratch)?;
        let _confirmed = wait_ready(scratch)?;
        // No Rust destructors. The OS must end the entire assigned tree.
        std::process::exit(87);
    }

    fn cases(binary: &Path) -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let early = scratch.path().join("early");
        fs::create_dir(&early)?;
        let before = Command::new(binary).arg("early-cut").arg(&early).status()?;
        if before.code() != Some(86) {
            return Err(io::Error::other("owner did not reach pre-assignment cut"));
        }
        until("unassigned helper did not observe owner EOF", || {
            Ok(early.join("gate-closed").is_file())
        })?;
        if early.join("held").exists() {
            return Err(io::Error::other("a task ran before its gate was released"));
        }
        println!("Owner cut before assignment: no task started.");

        let normal = scratch.path().join("normal");
        fs::create_dir(&normal)?;
        let (job, mut child) = spawn_owned(binary, &normal)?;
        let handle = wait_ready(&normal)?;
        let accounting = || {
            job.query_basic_and_io_accounting_info()
                .map_err(io::Error::other)
        };
        if accounting()?.active_processes < 2 {
            return Err(io::Error::other(
                "the assigned job did not count both live processes",
            ));
        }
        fs::write(normal.join("allow-normal-end"), b"complete permitted")?;
        until("finished child did not report success", || {
            match child.try_wait()? {
                None => Ok(false),
                Some(status) if status.success() => Ok(true),
                Some(_) => Err(io::Error::other("normal child did not succeed")),
            }
        })?;
        until("the Job never became quiescent", || {
            Ok(accounting()?.active_processes == 0)
        })?;
        released("normal completion did not release descendant", &handle)?;
        if !normal.join("normal-end").is_file() {
            return Err(io::Error::other("normal holder did not write completion"));
        }
        println!("Normal completion verified zero active processes and a released lock.");

        let cancel = scratch.path().join("cancel");
        fs::create_dir(&cancel)?;
        let (job, mut child) = spawn_owned(binary, &cancel)?;
        let handle = wait_ready(&cancel)?;
        if child.try_wait()?.is_some() {
            return Err(io::Error::other("direct child exited before cancellation"));
        }
        drop(job);
        released("explicit cancellation did not release descendant", &handle)?;
        // Kill-on-close is an OS lifecycle operation, not a child verdict.
        until("explicit cancellation did not terminate child", || {
            Ok(child.try_wait()?.is_some())
        })?;
        if cancel.join("normal-end").exists() {
            return Err(io::Error::other("descendant completed before cancellation"));
        }
        println!("Explicit cancel released the live descendant and direct child.");

        let crash = scratch.path().join("crash");
        fs::create_dir(&crash)?;
        let cut = Command::new(binary).arg("cut").arg(&crash).status()?;
        if cut.code() != Some(87) || !crash.join("ready").is_file() {
            return Err(io::Error::other(format!(
                "owner did not reach crash cut: {cut}"
            )));
        }
        let handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(crash.join("held"))?;
        released("abrupt owner exit did not release descendant", &handle)?;
        if crash.join("normal-end").exists() {
            return Err(io::Error::other(
                "descendant completed before the owner cut",
            ));
        }
        println!("Owner cut after assignment released the live descendant.");
        Ok(())
    }

    pub fn main() -> io::Result<()> {
        let program = env::current_exe()?;
        let mut args = env::args_os().skip(1);
        let Some(which) = args.next() else {
            return cases(&program);
        };
        let scratch = args
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("missing owned fixture path"))?;
        match which.to_str() {
            Some("holder") => holder(&scratch),
            Some("worker") => worker(&program, &scratch),
            Some("early-cut") => cut_owner(&program, &scratch, true),
            Some("cut") => cut_owner(&program, &scratch, false),
            _ => Err(io::Error::other("unknown fixture mode")),
        }
    }
}

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    windows::main()
}

#[cfg(not(windows))]
fn main() {
    println!("This isolated ownership qualification requires native Windows.");
}
