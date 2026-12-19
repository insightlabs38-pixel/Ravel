//! Local Compose development lifecycle. This is separate from deployment
//! generations and never executes a user-supplied Compose document.
use crate::{dev_spec::DevSpec, oci::Docker, project_manifest::valid_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    os::{
        fd::AsFd,
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

const CAP: usize = 512 << 10;
const READY_WAIT: &str = "15";

pub struct DevEnv {
    root: PathBuf,
    _lock: File,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Starting,
    Active,
    Stopped,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    project: Uuid,
    identity: String,
    spec: DevSpec,
    phase: Phase,
}

#[derive(Serialize)]
pub struct DevStatus {
    pub project: Uuid,
    pub identity: String,
    pub desired: String,
    pub services: Vec<Value>,
}
impl DevEnv {
    pub fn open(metadata: &Path, name: &str, create: bool) -> io::Result<Self> {
        if !valid_name(name) {
            return Err(invalid("invalid development environment name"));
        }
        let folder = metadata.join("dev");
        let root = folder.join(name);
        for path in [&folder, &root] {
            if create {
                match fs::create_dir(path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
            }
            if !fs::symlink_metadata(path)?.is_dir() {
                return Err(invalid(
                    "development environment metadata must be a directory",
                ));
            }
        }
        let file = root.join("owner.lock");
        match fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => {
                return Err(invalid(
                    "development environment lock is not an ordinary file",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => {}
            Err(e) => return Err(e),
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(file)?;
        fs2::FileExt::try_lock_exclusive(&lock)?;
        Ok(Self { root, _lock: lock })
    }

    pub fn up(&self, spec: &DevSpec) -> io::Result<DevStatus> {
        let identity = spec.identity()?.to_string();
        let mut state = match self.optional_state()? {
            Some(old) if old.identity == identity => old,
            Some(old) if old.phase == Phase::Stopped => State {
                identity,
                spec: spec.clone(),
                ..old
            },
            Some(_) => {
                return Err(invalid(
                    "development configuration changed; stop the existing environment before replacing it",
                ));
            }
            None => State {
                project: Uuid::new_v4(),
                identity,
                spec: spec.clone(),
                phase: Phase::Stopped,
            },
        };
        let docker = Docker::local(&self.root)?;
        let uid = rustix::process::geteuid().as_raw();
        let gid = rustix::process::getegid().as_raw();
        let compose = state.spec.compose_document(uid, gid)?;
        let previously_active = state.phase == Phase::Active;
        if !previously_active {
            state.phase = Phase::Starting;
            self.persist(&state)?;
        }
        self.write("compose.json", &compose)?;
        self.write("empty.env", b"")?;
        let args = [
            "up",
            "--detach",
            "--no-build",
            "--pull",
            "never",
            "--no-recreate",
            "--wait",
            "--wait-timeout",
            READY_WAIT,
        ];
        let ready = self
            .run(&docker, &state, &args, Duration::from_secs(30))
            .and_then(|_| self.confirm_loopback(&docker, &state));
        if let Err(e) = ready {
            if !previously_active
                && self
                    .run(
                        &docker,
                        &state,
                        &["down", "--remove-orphans"],
                        Duration::from_secs(20),
                    )
                    .is_ok()
            {
                state.phase = Phase::Stopped;
                self.persist(&state)?;
            }
            return Err(e);
        }
        state.phase = Phase::Active;
        self.persist(&state)?;
        self.status_with(&docker, &state)
    }

    pub fn down(&self) -> io::Result<()> {
        let mut state = self.state()?;
        if state.phase == Phase::Stopped {
            return Ok(());
        }
        let docker = Docker::local(&self.root)?;
        // A crash may have recorded the initial intent before the generated
        // files were published. The known isolated Compose name is recoverable
        // from the validated intent, without reading arbitrary Compose files.
        if state.phase == Phase::Starting {
            let compose = state.spec.compose_document(
                rustix::process::geteuid().as_raw(),
                rustix::process::getegid().as_raw(),
            )?;
            self.write("compose.json", &compose)?;
            self.write("empty.env", b"")?;
        } else {
            self.check_document(&state)?;
        }
        if let Ok(logs) = self.run(
            &docker,
            &state,
            &["logs", "--no-color", "--tail", "50"],
            Duration::from_secs(10),
        ) {
            self.write("last.log", &logs)?;
        }
        self.run(
            &docker,
            &state,
            &["down", "--remove-orphans"],
            Duration::from_secs(20),
        )?;
        state.phase = Phase::Stopped;
        self.persist(&state)
    }

    pub fn status(&self) -> io::Result<DevStatus> {
        let state = self.state()?;
        if state.phase == Phase::Stopped {
            return Ok(summary(&state, Vec::new()));
        }
        self.check_document(&state)?;
        self.status_with(&Docker::local(&self.root)?, &state)
    }

    pub fn logs(&self, service: Option<&str>) -> io::Result<Vec<u8>> {
        let state = self.state()?;
        if let Some(name) = service {
            require_service(&state, name)?;
        }
        if state.phase == Phase::Stopped {
            if service.is_some() {
                return Err(invalid(
                    "only the combined last log is available after shutdown",
                ));
            }
            return crate::io::read_bounded(File::open(self.root.join("last.log"))?, CAP as u64);
        }
        self.check_document(&state)?;
        let mut args = vec!["logs", "--no-color", "--tail", "50"];
        if let Some(name) = service {
            args.push(name);
        }
        self.run(
            &Docker::local(&self.root)?,
            &state,
            &args,
            Duration::from_secs(10),
        )
    }

    pub fn port(&self, service: &str, target: u16) -> io::Result<String> {
        let state = self.state()?;
        require_service(&state, service)?;
        if state.phase != Phase::Active
            || !state.spec.services[service]
                .ports
                .iter()
                .any(|p| p.target == target)
        {
            return Err(invalid(
                "development service has no active published target port",
            ));
        }
        self.check_document(&state)?;
        self.port_with(&Docker::local(&self.root)?, &state, service, target)
            .map(|port| port.to_string())
    }

    fn port_with(
        &self,
        docker: &Docker,
        state: &State,
        service: &str,
        target: u16,
    ) -> io::Result<std::net::SocketAddr> {
        let target = target.to_string();
        let bytes = self.run(
            docker,
            state,
            &["port", service, &target],
            Duration::from_secs(10),
        )?;
        let address: std::net::SocketAddr = std::str::from_utf8(&bytes)
            .map_err(io::Error::other)?
            .trim()
            .parse()
            .map_err(io::Error::other)?;
        if !address.ip().is_loopback() || address.port() == 0 {
            return Err(invalid("Docker reported a non-loopback development port"));
        }
        Ok(address)
    }

    fn confirm_loopback(&self, docker: &Docker, state: &State) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(4);
        for (name, service) in &state.spec.services {
            for port in &service.ports {
                let addr = self.port_with(docker, state, name, port.target)?;
                loop {
                    match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
                        Ok(_) => break,
                        Err(_) if Instant::now() < deadline => {
                            thread::sleep(Duration::from_millis(40))
                        }
                        Err(error) => {
                            return Err(io::Error::new(
                                error.kind(),
                                format!(
                                    "development service {name} is internally started but its published port {addr} is unreachable: {error}"
                                ),
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn restart(&self, service: &str) -> io::Result<DevStatus> {
        let state = self.state()?;
        require_service(&state, service)?;
        if state.phase != Phase::Active {
            return Err(invalid("development environment is not active"));
        }
        self.check_document(&state)?;
        let docker = Docker::local(&self.root)?;
        self.run(
            &docker,
            &state,
            &["restart", service],
            Duration::from_secs(15),
        )?;
        self.run(
            &docker,
            &state,
            &[
                "up",
                "--detach",
                "--no-build",
                "--pull",
                "never",
                "--no-recreate",
                "--wait",
                "--wait-timeout",
                READY_WAIT,
            ],
            Duration::from_secs(30),
        )?;
        self.confirm_loopback(&docker, &state)?;
        self.status_with(&docker, &state)
    }

    pub fn shell(self, service: &str, argv: &[String]) -> io::Result<()> {
        let state = self.state()?;
        require_service(&state, service)?;
        if state.phase != Phase::Active {
            return Err(invalid("development environment is not active"));
        }
        self.check_document(&state)?;
        let docker = Docker::local(&self.root)?;
        let mut command = self.command(&docker, &state);
        command.arg("exec");
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            command.arg("-T");
        }
        command.arg(service);
        if argv.is_empty() {
            command.arg("/bin/sh");
        } else {
            command.args(argv);
        }
        drop(self);
        if !command.status()?.success() {
            return Err(io::Error::other(
                "development service shell exited unsuccessfully",
            ));
        }
        Ok(())
    }

    fn status_with(&self, docker: &Docker, state: &State) -> io::Result<DevStatus> {
        let bytes = self.run(
            docker,
            state,
            &["ps", "--all", "--format", "json"],
            Duration::from_secs(10),
        )?;
        // Compose versions have emitted both a JSON array and NDJSON.
        let services = if bytes.iter().all(u8::is_ascii_whitespace) {
            Vec::new()
        } else if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
            serde_json::from_slice(&bytes).map_err(io::Error::other)?
        } else {
            std::str::from_utf8(&bytes)
                .map_err(io::Error::other)?
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(serde_json::from_str)
                .collect::<Result<Vec<_>, _>>()
                .map_err(io::Error::other)?
        };
        Ok(summary(state, services))
    }

    fn command(&self, docker: &Docker, state: &State) -> Command {
        let mut cmd = docker.command();
        cmd.current_dir(&self.root)
            .args(["compose", "--project-name"])
            .arg(format!("ravel-{}", state.project.simple()))
            .arg("--project-directory")
            .arg(&self.root)
            .arg("--env-file")
            .arg(self.root.join("empty.env"))
            .arg("--file")
            .arg(self.root.join("compose.json"));
        cmd
    }

    fn run(
        &self,
        docker: &Docker,
        state: &State,
        args: &[&str],
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let mut command = self.command(docker, state);
        command.args(args);
        let (status, stdout, stderr) = capture(&mut command, timeout)?;
        if status.success() {
            Ok(stdout)
        } else {
            let what = args.first().copied().unwrap_or("command");
            let message = String::from_utf8_lossy(&stderr);
            let brief: String = message.trim().chars().take(512).collect();
            Err(io::Error::other(format!(
                "Docker Compose {what} failed: {brief}"
            )))
        }
    }

    fn state(&self) -> io::Result<State> {
        self.optional_state()?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "development environment is not configured",
            )
        })
    }
    fn optional_state(&self) -> io::Result<Option<State>> {
        let path = self.root.join("state.json");
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() => {
                return Err(invalid("development state is not an ordinary file"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
        let data = crate::io::read_bounded(File::open(path)?, CAP as u64)?;
        let state: State = serde_json::from_slice(&data).map_err(io::Error::other)?;
        if state.project.is_nil() || state.spec.identity()?.to_string() != state.identity {
            return Err(invalid(
                "development configuration identity differs from durable state",
            ));
        }
        Ok(Some(state))
    }
    fn check_document(&self, state: &State) -> io::Result<()> {
        let path = self.root.join("compose.json");
        let env = self.root.join("empty.env");
        if !fs::symlink_metadata(&path)?.is_file()
            || !fs::symlink_metadata(&env)?.is_file()
            || fs::metadata(&env)?.len() != 0
        {
            return Err(invalid(
                "development Compose definition was not published by Ravel",
            ));
        }
        let actual = crate::io::read_bounded(File::open(path)?, CAP as u64)?;
        let expected = state.spec.compose_document(
            rustix::process::geteuid().as_raw(),
            rustix::process::getegid().as_raw(),
        )?;
        if actual != expected {
            return Err(invalid(
                "development Compose definition differs from verified state",
            ));
        }
        Ok(())
    }
    fn persist(&self, state: &State) -> io::Result<()> {
        self.write(
            "state.json",
            &serde_json::to_vec(state).map_err(io::Error::other)?,
        )
    }
    fn write(&self, file: &str, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > CAP {
            return Err(invalid("development metadata exceeds its limit"));
        }
        let mut tmp = NamedTempFile::new_in(&self.root)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.root.join(file)).map_err(|e| e.error)?;
        File::open(&self.root)?.sync_all()
    }
}

fn summary(state: &State, services: Vec<Value>) -> DevStatus {
    let desired = match state.phase {
        Phase::Starting => "starting",
        Phase::Active => "active",
        Phase::Stopped => "stopped",
    };
    DevStatus {
        project: state.project,
        identity: state.identity.clone(),
        desired: desired.into(),
        services,
    }
}
fn require_service(state: &State, name: &str) -> io::Result<()> {
    if !state.spec.services.contains_key(name) {
        return Err(invalid("unknown development service"));
    }
    Ok(())
}

pub(crate) fn capture(
    cmd: &mut Command,
    timeout: Duration,
) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let mut child = Process(Some(child));
    let running = child
        .0
        .as_mut()
        .ok_or_else(|| io::Error::other("missing development provider process"))?;
    let mut stdout = running
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing provider stdout"))?;
    let mut stderr = running
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing provider stderr"))?;
    nonblocking(&stdout)?;
    nonblocking(&stderr)?;
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut err = Vec::new();
    loop {
        drain(&mut stdout, &mut out)?;
        drain(&mut stderr, &mut err)?;
        if let Some(status) = running.try_wait()? {
            child.0.take();
            drain(&mut stdout, &mut out)?;
            drain(&mut stderr, &mut err)?;
            return Ok((status, out, err));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "development provider command timed out",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}
fn drain(from: &mut impl Read, into: &mut Vec<u8>) -> io::Result<()> {
    let mut buffer = [0; 8192];
    for _ in 0..16 {
        match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) if into.len() + n <= CAP => into.extend_from_slice(&buffer[..n]),
            Ok(_) => return Err(invalid("development provider output exceeded its limit")),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn nonblocking(fd: &impl AsFd) -> io::Result<()> {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}
struct Process(Option<Child>);
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, s)
}
