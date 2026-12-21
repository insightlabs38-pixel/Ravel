//! A local supervisor observation, never release or HTTP health evidence.
//! All compatible supervisors hold shared leases independently. Observers
//! serialize their nonblocking exclusive probes on a separate file, so a
//! concurrent status does not look like a live supervisor.
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use std::{
    fs::File,
    io,
    path::Path,
    time::{Duration, Instant},
};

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
    let expected = fs2::lock_contended_error();
    match expected.raw_os_error() {
        Some(code) => err.raw_os_error() == Some(code),
        None => err.kind() == expected.kind(),
    }
}

struct Held(File);

impl Drop for Held {
    fn drop(&mut self) {
        // Explicitly release an orderly shutdown's lock. The kernel remains
        // responsible for releasing locks on a forced process exit.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

fn hold(root: &Path, scope: &str, name: &str) -> io::Result<Held> {
    let dir = directory(root, true)?;
    open(&dir, scope, name, "probe", true)?;
    let file = open(&dir, scope, name, "lease", true)?;
    fs2::FileExt::try_lock_shared(&file)?;
    Ok(Held(file))
}

/// This registration is advisory. A slow observer or unsupported filesystem
/// may prevent the initial probe without blocking activation. Try again at
/// existing reconciliation boundaries, not with a new loop or timer.
pub(super) struct Registration {
    held: Option<Held>,
    last_attempt: Instant,
}

impl Registration {
    const MIN_RETRY_INTERVAL: Duration = Duration::from_secs(1);

    pub(super) fn new(root: &Path, scope: &str, name: &str) -> Self {
        let last_attempt = Instant::now();
        Self {
            held: hold(root, scope, name).ok(),
            last_attempt,
        }
    }

    pub(super) fn reconcile(&mut self, root: &Path, scope: &str, name: &str) {
        self.reconcile_at(root, scope, name, Instant::now());
    }

    fn reconcile_at(&mut self, root: &Path, scope: &str, name: &str, now: Instant) {
        if self.held.is_none()
            && now.saturating_duration_since(self.last_attempt) >= Self::MIN_RETRY_INTERVAL
        {
            self.last_attempt = now;
            self.held = hold(root, scope, name).ok();
        }
    }
}

pub(super) fn observe(root: &Path, scope: &str, name: &str) -> SupervisorPresence {
    fn probe(root: &Path, scope: &str, name: &str) -> io::Result<SupervisorPresence> {
        let dir = directory(root, false)?;
        let probe = open(&dir, scope, name, "probe", false)?;
        fs2::FileExt::try_lock_exclusive(&probe)?;
        let _probe = Held(probe);
        let lease = open(&dir, scope, name, "lease", false)?;
        match fs2::FileExt::try_lock_exclusive(&lease) {
            Ok(()) => {
                let _lease = Held(lease);
                Ok(SupervisorPresence::NotObserved)
            }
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

    fn start_supervisor(root: &Path) -> (ReapChild, std::thread::JoinHandle<()>) {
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
                        let _ = signal.try_send(());
                        // Drain until exit so an orderly return from the
                        // child test harness cannot hit a closed stdout.
                        continue;
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        });
        ready
            .recv_timeout(Duration::from_secs(10))
            .expect("child did not report a held presence lease");
        (process, reader)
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
        let (mut process, reader) = start_supervisor(root);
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
        prove_kernel_release(root);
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

    #[test]
    fn graceful_supervisor_shutdown_releases_its_lease_without_expiry() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (mut process, reader) = start_supervisor(root);
        assert_eq!(
            observe(root, "project", "site"),
            SupervisorPresence::Observed
        );
        drop(process.0.stdin.take());
        let status = process.0.wait().unwrap();
        reader.join().unwrap();
        assert!(status.success(), "{status}");
        prove_kernel_release(root);
        assert_eq!(
            observe(root, "project", "site"),
            SupervisorPresence::NotObserved
        );
    }

    fn prove_kernel_release(root: &Path) {
        let root = root.to_owned();
        let (released, result) = std::sync::mpsc::sync_channel(1);
        let proof = std::thread::spawn(move || {
            let confirm = || -> io::Result<()> {
                let dir = directory(&root, false)?;
                let file = open(&dir, "project", "site", "lease", false)?;
                fs2::FileExt::lock_exclusive(&file)?;
                drop(Held(file));
                Ok(())
            };
            let _ = released.send(confirm());
        });
        // Windows documents delayed lock cleanup on abnormal process exit.
        // A real kernel grant, not a sleep or a count of successful polls,
        // proves that no process retains the independent supervisor locks.
        result
            .recv_timeout(Duration::from_secs(10))
            .expect("kernel never granted the lease after its owners exited")
            .unwrap();
        proof.join().unwrap();
    }

    #[test]
    fn transient_observation_does_not_permanently_hide_a_live_registration() {
        let temp = tempfile::tempdir().unwrap();
        let dir = directory(temp.path(), true).unwrap();
        let probe = open(&dir, "project", "site", "probe", true).unwrap();
        let lease = open(&dir, "project", "site", "lease", true).unwrap();
        fs2::FileExt::try_lock_exclusive(&probe).unwrap();
        fs2::FileExt::try_lock_exclusive(&lease).unwrap();
        let scope = "project";
        let name = "site";
        let mut registration = Registration::new(temp.path(), scope, name);
        assert!(registration.held.is_none());
        assert_eq!(
            observe(temp.path(), scope, name),
            SupervisorPresence::Unknown
        );
        drop(Held(lease));
        drop(Held(probe));
        assert_eq!(
            observe(temp.path(), scope, name),
            SupervisorPresence::NotObserved
        );
        let start = registration.last_attempt;
        registration.reconcile_at(temp.path(), scope, name, start);
        assert!(registration.held.is_none());
        registration.reconcile_at(
            temp.path(),
            scope,
            name,
            start + Registration::MIN_RETRY_INTERVAL,
        );
        assert_eq!(
            observe(temp.path(), scope, name),
            SupervisorPresence::Observed
        );
        assert_eq!(
            observe(temp.path(), "deployment", name),
            SupervisorPresence::Unknown
        );
        drop(registration);
        assert_eq!(
            observe(temp.path(), scope, name),
            SupervisorPresence::NotObserved
        );
    }

    #[test]
    fn nofollow_registration_errors_do_not_override_deployment_authority() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("supervisor-presence"), b"not a directory").unwrap();
        let source = temp.path();
        let mut registration = Registration::new(source, "project", "site");
        assert!(registration.held.is_none());
        assert_eq!(
            observe(source, "project", "site"),
            SupervisorPresence::Unknown
        );
        std::fs::remove_file(source.join("supervisor-presence")).unwrap();
        let after = registration.last_attempt + Registration::MIN_RETRY_INTERVAL;
        registration.reconcile_at(source, "project", "site", after);
        assert_eq!(
            observe(source, "project", "site"),
            SupervisorPresence::Observed
        );
    }
}
