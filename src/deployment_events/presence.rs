//! A local supervisor observation, never release or HTTP health evidence.
//! All compatible supervisors hold shared leases independently. Observers
//! serialize their nonblocking exclusive probes on a separate file, so a
//! concurrent status does not look like a live supervisor.
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{fs::File, io, path::Path, time::Duration};

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SupervisorPresence {
    Observed,
    NotObserved,
    Unknown,
}

fn directory(root: &Path, create: bool) -> io::Result<Dir> {
    let root = Dir::open_ambient_dir(root, ambient_authority())?;
    if create {
        match root.create_dir("supervisor-presence") {
            Ok(()) => (),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
            Err(err) => return Err(err),
        }
    }
    root.open_dir_nofollow("supervisor-presence")
}

fn open(dir: &Dir, scope: &str, name: &str, lane: &str, create: bool) -> io::Result<File> {
    if !crate::project_manifest::valid_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid supervisor name",
        ));
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(create)
        .follow(FollowSymlinks::No);
    let file = dir.open_with(
        format!("{scope}-{lane}-{}.lock", name.to_ascii_lowercase()),
        &options,
    )?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular presence file",
        ));
    }
    Ok(file.into_std())
}

fn contended(err: &io::Error) -> bool {
    err.kind() == fs2::lock_contended_error().kind()
}

pub(super) fn hold(root: &Path, scope: &str, name: &str) -> io::Result<File> {
    let dir = directory(root, true)?;
    open(&dir, scope, name, "probe", true)?;
    let file = open(&dir, scope, name, "lease", true)?;
    // A read-side probe can hold the lease for just one syscall pair. Bound
    // startup delay even if filesystem advisory locks fail or are not usable.
    for _ in 0..3 {
        match fs2::FileExt::try_lock_shared(&file) {
            Ok(()) => return Ok(file),
            Err(err) if contended(&err) => std::thread::sleep(Duration::from_millis(1)),
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "presence probe busy",
    ))
}

pub(super) fn observe(root: &Path, scope: &str, name: &str) -> SupervisorPresence {
    fn probe(root: &Path, scope: &str, name: &str) -> io::Result<SupervisorPresence> {
        let dir = directory(root, false)?;
        let probe = open(&dir, scope, name, "probe", false)?;
        fs2::FileExt::try_lock_exclusive(&probe)?;
        let lease = open(&dir, scope, name, "lease", false)?;
        match fs2::FileExt::try_lock_exclusive(&lease) {
            Ok(()) => Ok(SupervisorPresence::NotObserved),
            Err(err) if contended(&err) => Ok(SupervisorPresence::Observed),
            Err(err) => Err(err),
        }
    }
    // Absence of compatible registration, a busy concurrent observer, or
    // unavailable local lock semantics are not claims about an old binary.
    probe(root, scope, name).unwrap_or(SupervisorPresence::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        process::{Child, Command, Stdio},
    };

    struct ReapChild(Child);

    impl Drop for ReapChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn presence_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_PRESENCE_PATH") else {
            return;
        };
        let _lease = hold(Path::new(&root), "project", "site").unwrap();
        // The parent can only observe after the lease is acquired. Keep
        // the child alive until its owner closes the pipe or kills it.
        println!("RAVEL_PRESENCE_LEASE_READY");
        std::io::stdout().flush().unwrap();
        let _ = std::io::stdin().read_exact(&mut [0]);
    }

    #[test]
    fn observes_independent_supervisors_and_releases_after_process_exit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert_eq!(
            observe(root, "project", "site"),
            SupervisorPresence::Unknown
        );
        assert!(!root.join("supervisor-presence").exists());
        let mut process = ReapChild(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "deployment_events::presence::tests::presence_cut_child",
                    "--nocapture",
                ])
                .env("RAVEL_TEST_PRESENCE_PATH", root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let output = process.0.stdout.take().unwrap();
        let (signal, ready) = std::sync::mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                match line {
                    Ok(line) if line.contains("RAVEL_PRESENCE_LEASE_READY") => {
                        let _ = signal.send(());
                        return;
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        });
        ready
            .recv_timeout(Duration::from_secs(10))
            .expect("child did not report a held presence lease");
        let child_observed = observe(root, "project", "site");
        let second = hold(root, "project", "site").unwrap();
        process.0.kill().unwrap();
        process.0.wait().unwrap();
        reader.join().unwrap();
        assert_eq!(child_observed, SupervisorPresence::Observed);
        assert_eq!(
            observe(root, "project", "SITE"),
            SupervisorPresence::Observed
        );
        drop(second);
        assert_eq!(
            observe(root, "project", "site"),
            SupervisorPresence::NotObserved
        );
        let dir = directory(root, false).unwrap();
        let other_observer = open(&dir, "project", "site", "probe", false).unwrap();
        fs2::FileExt::try_lock_exclusive(&other_observer).unwrap();
        assert_eq!(
            observe(root, "project", "site"),
            SupervisorPresence::Unknown
        );
    }
}
