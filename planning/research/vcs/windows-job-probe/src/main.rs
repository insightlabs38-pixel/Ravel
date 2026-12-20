#[cfg(windows)]
mod windows {
    use fs2::FileExt;
    use process_wrap::tokio::{JobObject, KillOnDrop, TokioCommandWrap};
    use std::{
        env, fs, io,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    use tokio::{process::Command as TokioCommand, runtime::Builder, time::timeout};

    fn until(mut predicate: impl FnMut() -> bool) -> io::Result<()> {
        let limit = Instant::now() + Duration::from_secs(4);
        while Instant::now() < limit {
            if predicate() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "process ownership evidence did not arrive",
        ))
    }

    fn holder(scratch: &Path) -> io::Result<()> {
        let file = fs::File::create(scratch.join("held"))?;
        FileExt::lock_exclusive(&file)?;
        fs::write(
            scratch.join("ready"),
            b"grandchild acquired exclusive handle",
        )?;
        // A failed qualification never leaves a permanent sleeping fixture.
        thread::sleep(Duration::from_secs(12));
        Ok(())
    }

    fn worker(binary: &Path, scratch: &Path) -> io::Result<()> {
        let mut grandchild = Command::new(binary)
            .arg("holder")
            .arg(scratch)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if grandchild.wait()?.success() {
            Ok(())
        } else {
            Err(io::Error::other("holder exited unsuccessfully"))
        }
    }

    fn spawn_owned(
        binary: &Path,
        scratch: &Path,
    ) -> io::Result<Box<dyn process_wrap::tokio::TokioChildWrapper>> {
        let mut command = TokioCommand::new(binary);
        command
            .arg("worker")
            .arg(scratch)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut group = TokioCommandWrap::from(command);
        group.wrap(KillOnDrop);
        group.wrap(JobObject);
        group.spawn()
    }

    fn wait_ready(scratch: &Path) -> io::Result<fs::File> {
        until(|| scratch.join("ready").is_file())?;
        let handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(scratch.join("held"))?;
        match FileExt::try_lock_exclusive(&handle) {
            Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                Ok(handle)
            }
            Err(error) => Err(error),
            Ok(()) => Err(io::Error::other(
                "grandchild never held the expected file handle",
            )),
        }
    }

    fn cut_owner(binary: &Path, scratch: &Path) -> io::Result<()> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async {
            let _owned = spawn_owned(binary, scratch)?;
            let _parent_side = wait_ready(scratch)?;
            // Deliberately no Rust destructors: only the operating system may
            // close the remaining Job handle and terminate the descendant.
            std::process::exit(87);
        })
    }

    fn cases(binary: &Path) -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let cancel = scratch.path().join("cancel");
        fs::create_dir(&cancel)?;
        let runtime = Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async {
            let mut child = spawn_owned(binary, &cancel)?;
            let handle = wait_ready(&cancel)?;
            child.start_kill()?;
            let status = timeout(Duration::from_secs(4), Box::into_pin(child.wait()))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "owned process did not terminate")
                })??;
            if status.success() {
                return Err(io::Error::other(
                    "terminated job incorrectly reported normal exit",
                ));
            }
            until(|| FileExt::try_lock_exclusive(&handle).is_ok())?;
            Ok::<(), io::Error>(())
        })?;
        let crash = scratch.path().join("crash");
        fs::create_dir(&crash)?;
        let status = Command::new(binary).arg("cut").arg(&crash).status()?;
        if status.code() != Some(87) || !crash.join("ready").is_file() {
            return Err(io::Error::other(format!(
                "crash fixture never reached owner cut: {status}"
            )));
        }
        let handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(crash.join("held"))?;
        until(|| FileExt::try_lock_exclusive(&handle).is_ok())?;
        println!(
            "Native Windows owned process tree: explicit cancellation and owner process exit released the live descendant."
        );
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
            Some("cut") => cut_owner(&program, &scratch),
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
