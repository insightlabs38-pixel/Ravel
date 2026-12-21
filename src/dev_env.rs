//! Local Compose development lifecycle. This is separate from deployment
//! generations and never executes a user-supplied Compose document.
use crate::{
    dev_spec::{DevComputeBudget, DevComputePlan, DevSource, DevSpec, PinnedDevDefinition},
    oci::Docker,
    project_manifest::valid_name,
};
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

mod input_stage;
use input_stage::InputStage;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<DevSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inputs: Option<InputStage>,
}

const LOG_MAGIC: &[u8; 8] = b"RVDLOG1\n";
const LOG_HEADER: usize = LOG_MAGIC.len() + 16;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogAttempt {
    project: Uuid,
    identity: String,
    id: Uuid,
}

impl LogAttempt {
    fn belongs_to(&self, state: &State) -> bool {
        self.project == state.project && self.identity == state.identity && !self.id.is_nil()
    }
}

#[derive(Serialize)]
pub struct DevStatus {
    pub project: Uuid,
    pub identity: String,
    pub desired: String,
    pub services: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<DevSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracked_source_bytes: Option<u64>,
    pub resource_plan: DevComputePlan,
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
        Ok(Self {
            root: root.canonicalize()?,
            _lock: lock,
        })
    }

    pub fn up(&self, spec: &DevSpec) -> io::Result<DevStatus> {
        self.up_with_resource_budget(spec, None)
    }

    pub fn up_with_resource_budget(
        &self,
        spec: &DevSpec,
        resources: Option<DevComputeBudget>,
    ) -> io::Result<DevStatus> {
        self.up_from(spec, None, None, resources)
    }

    pub fn up_pinned(&self, plan: &PinnedDevDefinition) -> io::Result<DevStatus> {
        self.up_pinned_with_source_budget(plan, None)
    }

    pub fn up_pinned_with_source_budget(
        &self,
        plan: &PinnedDevDefinition,
        budget: Option<u64>,
    ) -> io::Result<DevStatus> {
        self.up_pinned_with_budgets(plan, budget, None)
    }

    pub fn up_pinned_with_budgets(
        &self,
        plan: &PinnedDevDefinition,
        source_bytes: Option<u64>,
        resources: Option<DevComputeBudget>,
    ) -> io::Result<DevStatus> {
        self.up_from(plan.definition(), Some(plan), source_bytes, resources)
    }

    fn up_from(
        &self,
        spec: &DevSpec,
        plan: Option<&PinnedDevDefinition>,
        budget: Option<u64>,
        resources: Option<DevComputeBudget>,
    ) -> io::Result<DevStatus> {
        spec.admit_compute(resources)?;
        let pinned_inputs = match (spec.requires_tracked_inputs(), plan) {
            (true, Some(plan)) => Some(plan),
            (true, None) => {
                return Err(invalid(
                    "tracked development inputs require an immutable source pin",
                ));
            }
            (false, _) if budget.is_some() => {
                return Err(invalid(
                    "a source budget requires tracked development inputs",
                ));
            }
            _ => None,
        };
        let source = plan.map(|p| p.source().clone());
        let mut state = start_state(self.optional_state()?, spec, source)?;
        let docker = Docker::local(&self.root)?;
        let budget = budget.unwrap_or(crate::artifacts::DEFAULT_ARTIFACT_BYTES);
        if let Some(plan) = pinned_inputs {
            if let Some(inputs) = &state.inputs {
                inputs.check(&self.root, &state.spec, budget)?;
            } else {
                state.inputs = Some(InputStage::prepare(&self.root, plan, budget)?);
            }
        }
        let compose = self.compose_state(&state)?;
        let previously_active = state.phase == Phase::Active;
        let attempt = if previously_active {
            None
        } else {
            // A stopped environment starts a new attempt even when its
            // configuration is byte-identical. A durable Starting intent
            // resumes the same attempt after interruption.
            let attempt = self.ensure_log_attempt(&state, state.phase == Phase::Stopped)?;
            state.phase = Phase::Starting;
            self.persist(&state)?;
            Some(attempt)
        };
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
            if let Some(attempt) = &attempt {
                // Read bounded diagnostics while the failed services still
                // exist. Logging never substitutes for startup or cleanup.
                let _ = self.capture_attempt_log(&docker, &state, attempt);
                if self
                    .run(
                        &docker,
                        &state,
                        &["down", "--remove-orphans"],
                        Duration::from_secs(20),
                    )
                    .is_ok()
                {
                    self.stop_state(&mut state)?;
                }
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
            let compose = self.compose_state(&state)?;
            self.write("compose.json", &compose)?;
            self.write("empty.env", b"")?;
        } else {
            self.check_document(&state)?;
        }
        if let Ok(attempt) = self.ensure_log_attempt(&state, false) {
            let _ = self.capture_attempt_log(&docker, &state, &attempt);
        }
        self.run(
            &docker,
            &state,
            &["down", "--remove-orphans"],
            Duration::from_secs(20),
        )?;
        self.stop_state(&mut state)
    }

    fn stop_state(&self, state: &mut State) -> io::Result<()> {
        state.phase = Phase::Stopped;
        let old = state.inputs.take();
        self.persist(state)?;
        // Only remove a generation owned by this environment and still
        // matching its frozen proof. Foreign or changed bytes stay intact.
        if let Some(old) = old {
            let _ = old.remove_verified(&self.root, &state.spec);
        }
        Ok(())
    }

    pub fn status(&self) -> io::Result<DevStatus> {
        let state = self.state()?;
        if state.phase == Phase::Stopped {
            return summary(&state, Vec::new());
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
            return self.stopped_log(&state);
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

    fn recorded_log_attempt(&self) -> io::Result<Option<LogAttempt>> {
        let file = match crate::io::open_regular_nofollow(&self.root.join("log-attempt.json")) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let row = crate::io::read_bounded(file, 512)?;
        serde_json::from_slice::<LogAttempt>(&row)
            .map(Some)
            .map_err(io::Error::other)
    }

    fn ensure_log_attempt(&self, state: &State, new: bool) -> io::Result<LogAttempt> {
        if !new {
            if let Some(current) = self
                .recorded_log_attempt()?
                .filter(|row| row.belongs_to(state))
            {
                return Ok(current);
            }
        }
        let attempt = LogAttempt {
            project: state.project,
            identity: state.identity.clone(),
            id: Uuid::new_v4(),
        };
        self.write(
            "log-attempt.json",
            &serde_json::to_vec(&attempt).map_err(io::Error::other)?,
        )?;
        Ok(attempt)
    }

    fn capture_attempt_log(
        &self,
        docker: &Docker,
        state: &State,
        attempt: &LogAttempt,
    ) -> io::Result<()> {
        if !attempt.belongs_to(state) {
            return Err(invalid(
                "development log attempt is for a different environment",
            ));
        }
        let logs = self.run(
            docker,
            state,
            &["logs", "--no-color", "--tail", "50"],
            Duration::from_secs(10),
        )?;
        self.write("last-capture.log", &framed_log(attempt.id, &logs))?;
        // Retain the previous plain-file interface for older readers.
        let _ = self.write("last.log", &logs);
        Ok(())
    }

    fn stopped_log(&self, state: &State) -> io::Result<Vec<u8>> {
        let Some(attempt) = self.recorded_log_attempt()? else {
            let legacy = crate::io::open_regular_nofollow(&self.root.join("last.log"))?;
            return crate::io::read_bounded(legacy, CAP as u64);
        };
        if !attempt.belongs_to(state) {
            return Err(invalid(
                "no saved logs match the current development attempt",
            ));
        }
        let file = match crate::io::open_regular_nofollow(&self.root.join("last-capture.log")) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(invalid(
                    "no saved logs match the current development attempt",
                ));
            }
            Err(e) => return Err(e),
        };
        let bytes = crate::io::read_bounded(file, CAP as u64)?;
        checked_log_frame(attempt.id, &bytes).map(<[u8]>::to_vec)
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
        if let Some(inputs) = &state.inputs {
            inputs.check(&self.root, &state.spec, inputs.logical_bytes())?;
        }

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
        summary(state, services)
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
        if state.inputs.is_some()
            && (!state.spec.requires_tracked_inputs() || state.source.is_none())
            || state.phase != Phase::Stopped
                && state.spec.requires_tracked_inputs()
                && state.inputs.is_none()
        {
            return Err(invalid(
                "development input state does not match its immutable source",
            ));
        }
        Ok(Some(state))
    }

    fn compose_state(&self, state: &State) -> io::Result<Vec<u8>> {
        let mounts = state
            .inputs
            .as_ref()
            .map(|inputs| inputs.mounts(&self.root, &state.spec))
            .transpose()?
            .unwrap_or_default();
        state.spec.compose_with_inputs(
            rustix::process::geteuid().as_raw(),
            rustix::process::getegid().as_raw(),
            &mounts,
        )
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
        let expected = self.compose_state(state)?;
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

fn start_state(
    prior: Option<State>,
    spec: &DevSpec,
    source: Option<DevSource>,
) -> io::Result<State> {
    let identity = spec.identity()?.to_string();
    Ok(match prior {
        Some(old) if old.identity == identity && old.source == source => old,
        Some(old) if old.phase == Phase::Stopped => State {
            identity,
            spec: spec.clone(),
            source,
            inputs: None,
            ..old
        },
        Some(_) => {
            return Err(invalid(
                "development configuration or source changed; stop the existing environment before replacing it",
            ));
        }
        None => State {
            project: Uuid::new_v4(),
            identity,
            spec: spec.clone(),
            phase: Phase::Stopped,
            source,
            inputs: None,
        },
    })
}

fn framed_log(attempt: Uuid, bytes: &[u8]) -> Vec<u8> {
    let tail = &bytes[bytes.len().saturating_sub(CAP - LOG_HEADER)..];
    let mut framed = Vec::with_capacity(LOG_HEADER + tail.len());
    framed.extend_from_slice(LOG_MAGIC);
    framed.extend_from_slice(attempt.as_bytes());
    framed.extend_from_slice(tail);
    framed
}

fn checked_log_frame(attempt: Uuid, bytes: &[u8]) -> io::Result<&[u8]> {
    if bytes.len() < LOG_HEADER
        || bytes.len() > CAP
        || !bytes.starts_with(LOG_MAGIC)
        || &bytes[LOG_MAGIC.len()..LOG_HEADER] != attempt.as_bytes()
    {
        return Err(invalid(
            "no saved logs match the current development attempt",
        ));
    }
    Ok(&bytes[LOG_HEADER..])
}

fn summary(state: &State, services: Vec<Value>) -> io::Result<DevStatus> {
    let desired = match state.phase {
        Phase::Starting => "starting",
        Phase::Active => "active",
        Phase::Stopped => "stopped",
    };
    Ok(DevStatus {
        project: state.project,
        identity: state.identity.clone(),
        desired: desired.into(),
        services,
        source: state.source.clone(),
        tracked_source_bytes: state.inputs.as_ref().map(InputStage::logical_bytes),
        resource_plan: state.spec.compute_plan()?,
    })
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

#[cfg(test)]
mod log_attempt_tests {
    use super::*;

    #[test]
    fn exact_definition_source_guards_active_and_resuming_configurations() {
        let folder = tempfile::tempdir().unwrap();
        let spec = DevSpec::parse(&format!(
            "schema=1\n[services.app]\nimage='busybox@sha256:{}'\nargv=['/bin/true']\n",
            "a".repeat(64),
        ))
        .unwrap();
        let repo = Uuid::new_v4();
        let origin = |n| DevSource::Repository {
            repository: repo,
            commit: crate::object::ObjectId([n; 32]).to_string(),
            config: crate::object::ObjectId([3; 32]).to_string(),
            path: "definition.toml".into(),
        };
        let active = Some(origin(1));
        let different = Some(origin(2));
        let env = DevEnv::open(folder.path(), "pinned", true).unwrap();
        let mut state = start_state(None, &spec, active.clone()).unwrap();
        let id = state.project;
        state.phase = Phase::Starting;
        env.persist(&state).unwrap();
        for attempt in [None, different.clone()] {
            assert!(start_state(env.optional_state().unwrap(), &spec, attempt).is_err());
        }
        assert_eq!(
            start_state(env.optional_state().unwrap(), &spec, active.clone())
                .unwrap()
                .phase,
            Phase::Starting
        );
        state.phase = Phase::Active;
        env.persist(&state).unwrap();
        assert!(start_state(env.optional_state().unwrap(), &spec, different.clone()).is_err());
        state.phase = Phase::Stopped;
        env.persist(&state).unwrap();
        let next = start_state(env.optional_state().unwrap(), &spec, different.clone()).unwrap();
        assert_eq!(next.project, id);
        assert_eq!(next.identity, state.identity);
        assert_eq!(next.source, different);
        assert!(env.state().unwrap().source == active);
        let legacy = start_state(None, &spec, None).unwrap();
        env.persist(&legacy).unwrap();
        assert!(
            !serde_json::to_value(legacy)
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("source")
        );
        assert!(env.state().unwrap().source.is_none());
    }

    #[test]
    fn stopped_log_never_returns_a_different_attempts_saved_output() {
        let folder = tempfile::tempdir().unwrap();
        let env = DevEnv::open(folder.path(), "fixture", true).unwrap();
        let spec = DevSpec::parse(&format!(
            "schema=1\n[services.app]\nimage='busybox@sha256:{}'\nargv=['/bin/true']\n",
            "a".repeat(64),
        ))
        .unwrap();
        let state = State {
            project: Uuid::new_v4(),
            identity: spec.identity().unwrap().to_string(),
            spec,
            phase: Phase::Stopped,
            source: None,
            inputs: None,
        };
        env.write("last.log", b"legacy output").unwrap();
        assert_eq!(env.stopped_log(&state).unwrap(), b"legacy output");
        let first = env.ensure_log_attempt(&state, true).unwrap();
        assert_eq!(env.ensure_log_attempt(&state, false).unwrap().id, first.id);
        env.write("last-capture.log", &framed_log(first.id, b"first attempt"))
            .unwrap();
        assert_eq!(env.stopped_log(&state).unwrap(), b"first attempt");
        let second = env.ensure_log_attempt(&state, true).unwrap();
        assert_ne!(second.id, first.id);
        assert!(env.stopped_log(&state).is_err());
        env.write(
            "last-capture.log",
            &framed_log(second.id, b"second attempt"),
        )
        .unwrap();
        assert_eq!(env.stopped_log(&state).unwrap(), b"second attempt");
        assert_eq!(env.ensure_log_attempt(&state, false).unwrap().id, second.id);
    }

    #[test]
    fn log_marker_cut_child() {
        let Some(root) = std::env::var_os("RAVEL_TEST_DEV_LOG_CUT_ROOT") else {
            return;
        };
        let persist = std::env::var_os("RAVEL_TEST_DEV_LOG_CUT_INTENT").is_some();
        let env = DevEnv::open(Path::new(&root), "fixture", false).unwrap();
        let mut state = env.state().unwrap();
        env.ensure_log_attempt(&state, true).unwrap();
        if persist {
            state.phase = Phase::Starting;
            env.persist(&state).unwrap();
        }
        std::process::exit(if persist { 87 } else { 86 });
    }

    #[test]
    fn interrupted_log_attempt_never_labels_old_capture_as_new() {
        use std::process::Command;
        let spec = DevSpec::parse(&format!(
            "schema=1\n[services.app]\nimage='busybox@sha256:{}'\nargv=['/bin/true']\n",
            "a".repeat(64),
        ))
        .unwrap();
        for persist in [false, true] {
            let folder = tempfile::tempdir().unwrap();
            let env = DevEnv::open(folder.path(), "fixture", true).unwrap();
            let old = State {
                project: Uuid::new_v4(),
                identity: spec.identity().unwrap().to_string(),
                spec: spec.clone(),
                phase: Phase::Stopped,
                source: None,
                inputs: None,
            };
            let original = env.ensure_log_attempt(&old, true).unwrap();
            env.write("last-capture.log", &framed_log(original.id, b"old capture"))
                .unwrap();
            env.persist(&old).unwrap();
            drop(env);
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "dev_env::log_attempt_tests::log_marker_cut_child",
                ])
                .env("RAVEL_TEST_DEV_LOG_CUT_ROOT", folder.path())
                .env_remove("RAVEL_TEST_DEV_LOG_CUT_INTENT");
            if persist {
                child.env("RAVEL_TEST_DEV_LOG_CUT_INTENT", "1");
            }
            let result = child.output().unwrap();
            assert_eq!(
                result.status.code(),
                Some(if persist { 87 } else { 86 }),
                "{result:?}"
            );

            let recovered = DevEnv::open(folder.path(), "fixture", false).unwrap();
            let observed = recovered.state().unwrap();
            let epoch = recovered.recorded_log_attempt().unwrap().unwrap();
            assert_ne!(epoch.id, original.id);
            assert!(epoch.belongs_to(&observed));
            assert_eq!(
                observed.phase,
                if persist {
                    Phase::Starting
                } else {
                    Phase::Stopped
                }
            );
            assert!(recovered.stopped_log(&observed).is_err());
            if persist {
                assert_eq!(
                    recovered.ensure_log_attempt(&observed, false).unwrap().id,
                    epoch.id
                );
            }
        }
    }

    #[test]
    fn captured_log_is_bounded_and_retains_the_tail() {
        let attempt = Uuid::new_v4();
        let mut original = vec![7; CAP];
        original[CAP - 3..].copy_from_slice(b"end");
        let capture = framed_log(attempt, &original);
        assert_eq!(capture.len(), CAP);
        assert_eq!(
            checked_log_frame(attempt, &capture).unwrap(),
            &original[LOG_HEADER..]
        );
        assert!(checked_log_frame(Uuid::new_v4(), &capture).is_err());
        assert!(checked_log_frame(attempt, &capture[..LOG_HEADER - 1]).is_err());
    }
}
