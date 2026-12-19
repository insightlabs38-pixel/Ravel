//! Local Docker execution policy. Containers reduce ambient privileges; they
//! are not a boundary for hostile images or a promise of hermetic builds.
use crate::pipeline::Task;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

pub(crate) struct Docker {
    binary: PathBuf,
    config: PathBuf,
}

impl Docker {
    pub(crate) fn local(run: &Path) -> io::Result<Self> {
        if !cfg!(target_os = "linux") {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "local Docker execution requires Linux",
            ));
        }
        let binary = ["/usr/bin/docker", "/usr/local/bin/docker"]
            .into_iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Docker is not installed at a supported path",
                )
            })?;
        let config = run.join("docker-config");
        match std::fs::create_dir(&config) {
            Ok(()) => {}
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && std::fs::symlink_metadata(&config)?.is_dir() => {}
            Err(e) => return Err(e),
        }
        Ok(Self { binary, config })
    }

    pub(crate) fn command(&self) -> Command {
        let mut cmd = Command::new(&self.binary);
        cmd.env_clear()
            .arg("--config")
            .arg(&self.config)
            .arg("--host=unix:///var/run/docker.sock");
        cmd
    }

    pub(crate) fn inspect_created(&self, name: &str) -> Command {
        // Exclude image/task environment entirely from the read-back.
        const TEMPLATE: &str = r#"{"id":{{json .Id}},"name":{{json .Name}},"state":{{json .State.Status}},"user":{{json .Config.User}},"image":{{json .Config.Image}},"directory":{{json .Config.WorkingDir}},"entry":{{json .Config.Entrypoint}},"args":{{json .Config.Cmd}},"host":{{json .HostConfig}},"mounts":{{json .Mounts}}}"#;
        let mut cmd = self.command();
        cmd.args(["container", "inspect", "--format", TEMPLATE, name])
            .stdout(std::process::Stdio::piped());
        cmd
    }

    pub(crate) fn create(&self, task: &Task, source: &Path, name: &str) -> io::Result<Command> {
        let mut cmd = self.command();
        let uid = rustix::process::geteuid().as_raw();
        if uid == 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Ravel Docker execution requires a non-root user",
            ));
        }
        cmd.args(create_args(
            task,
            source,
            name,
            uid,
            rustix::process::getegid().as_raw(),
        )?);
        Ok(cmd)
    }
}

#[derive(Deserialize)]
struct CreatedPolicy {
    id: String,
    name: String,
    state: String,
    user: String,
    image: String,
    directory: String,
    entry: Vec<String>,
    args: Option<Vec<String>>,
    host: HostPolicy,
    mounts: Vec<MountPolicy>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostPolicy {
    network_mode: String,
    readonly_rootfs: bool,
    privileged: bool,
    cap_add: Option<Vec<String>>,
    cap_drop: Vec<String>,
    security_opt: Vec<String>,
    memory: u64,
    memory_swap: u64,
    nano_cpus: u64,
    pids_limit: u64,
    pid_mode: String,
    ipc_mode: String,
    devices: Option<Vec<serde_json::Value>>,
    device_requests: Option<Vec<serde_json::Value>>,
    tmpfs: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MountPolicy {
    #[serde(rename = "Type")]
    kind: String,
    source: String,
    destination: String,
    propagation: String,
    #[serde(rename = "RW")]
    read_write: bool,
}

pub(crate) fn verify_created(
    bytes: &[u8],
    task: &Task,
    source: &Path,
    name: &str,
) -> io::Result<String> {
    verify_policy(
        bytes,
        task,
        source,
        name,
        (
            rustix::process::geteuid().as_raw(),
            rustix::process::getegid().as_raw(),
        ),
    )
}

fn verify_policy(
    bytes: &[u8],
    task: &Task,
    source: &Path,
    name: &str,
    (uid, gid): (u32, u32),
) -> io::Result<String> {
    let policy: CreatedPolicy = serde_json::from_slice(bytes)
        .map_err(|_| invalid_policy("Docker returned an incomplete or invalid launch receipt"))?;
    let directory = task
        .directory
        .as_ref()
        .map_or_else(|| "/workspace".to_owned(), |p| format!("/workspace/{p}"));
    if policy.id.len() != 64
        || !policy
            .id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || policy.name != format!("/{name}")
        || policy.state != "created"
        || uid == 0
        || policy.user != format!("{uid}:{gid}")
        || Some(policy.image.as_str()) != task.image.as_deref()
        || policy.directory != directory
        || policy.entry.as_slice() != task.argv.get(..1).unwrap_or_default()
        || policy.args.as_deref().unwrap_or_default() != task.argv.get(1..).unwrap_or_default()
    {
        return Err(invalid_policy(
            "Docker task identity, user or command did not match the pinned launch",
        ));
    }
    let h = policy.host;
    if h.network_mode != "none"
        || !h.readonly_rootfs
        || h.privileged
        || h.cap_add.is_some_and(|caps| !caps.is_empty())
        || h.cap_drop != ["ALL"]
        || h.security_opt.len() != 1
        || !matches!(
            h.security_opt[0].as_str(),
            "no-new-privileges" | "no-new-privileges=true" | "no-new-privileges:true"
        )
        || h.memory != 512 << 20
        || h.memory_swap != 512 << 20
        || h.nano_cpus != 1_000_000_000
        || h.pids_limit != 128
        || !h.pid_mode.is_empty()
        || !matches!(h.ipc_mode.as_str(), "" | "private" | "shareable" | "none")
        || h.devices.is_some_and(|d| !d.is_empty())
        || h.device_requests.is_some_and(|d| !d.is_empty())
    {
        return Err(invalid_policy(
            "Docker task isolation or resource controls did not match",
        ));
    }
    let tmpfs = h
        .tmpfs
        .get("/tmp")
        .map(|flags| flags.split(',').collect::<BTreeSet<_>>());
    if h.tmpfs.len() != 1
        || tmpfs
            != Some(BTreeSet::from([
                "rw",
                "nosuid",
                "nodev",
                "size=32m",
                "mode=1777",
            ]))
    {
        return Err(invalid_policy(
            "Docker task temporary storage did not match",
        ));
    }
    let mut workspace = false;
    let mut temporary = false;
    for mount in policy.mounts {
        match (mount.kind.as_str(), mount.destination.as_str()) {
            ("bind", "/workspace")
                if !workspace
                    && mount.read_write
                    && mount.propagation == "rprivate"
                    && Path::new(&mount.source) == source =>
            {
                workspace = true
            }
            // Daemons may also expose the separately configured tmpfs in Mounts.
            ("tmpfs", "/tmp") if !temporary && mount.source.is_empty() && mount.read_write => {
                temporary = true
            }
            _ => return Err(invalid_policy("Docker task mounted an unexpected location")),
        }
    }
    if !workspace {
        return Err(invalid_policy(
            "Docker task did not mount its own private checkout",
        ));
    }
    Ok(policy.id)
}

fn invalid_policy(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

pub(crate) fn name(id: Uuid, index: usize) -> String {
    format!("ravel-{}-{index}", id.simple())
}

fn create_args(
    task: &Task,
    source: &Path,
    name: &str,
    uid: u32,
    gid: u32,
) -> io::Result<Vec<String>> {
    let image = task
        .image
        .as_deref()
        .ok_or_else(|| io::Error::other("OCI task has no image"))?;
    let source = source
        .to_str()
        .filter(|p| p.starts_with('/') && !p.contains([',', '"', '\n', '\r']))
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "unsupported Docker bind path")
        })?;
    let directory = match &task.directory {
        Some(dir) => format!("/workspace/{dir}"),
        None => "/workspace".into(),
    };
    let mut args: Vec<String> = [
        "container",
        "create",
        "--pull=never",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges=true",
        "--memory=512m",
        "--memory-swap=512m",
        "--cpus=1",
        "--pids-limit=128",
        "--tmpfs=/tmp:rw,nosuid,nodev,size=32m,mode=1777",
        "--log-driver=local",
        "--log-opt=max-size=1m",
        "--log-opt=max-file=2",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    args.extend([
        format!("--name={name}"),
        format!("--user={uid}:{gid}"),
        format!("--mount=type=bind,src={source},dst=/workspace,bind-propagation=rprivate"),
        format!("--workdir={directory}"),
        format!("--entrypoint={}", task.argv[0]),
    ]);
    args.extend(
        task.environment
            .iter()
            .map(|(k, v)| format!("--env={k}={v}")),
    );
    args.push(image.to_owned());
    args.extend(task.argv[1..].iter().cloned());
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::Pipeline;
    #[test]
    fn prelaunch_receipt_requires_every_pinned_isolation_control() {
        use serde_json::json;
        let image = format!("fixture/tool@sha256:{}", "b".repeat(64));
        let task = Pipeline::parse(&format!(
            "schema=1\nname='policy'\n[[tasks]]\nname='one'\nimage='{image}'\nargv=['/bin/sh','-c','echo x | cat']\ndirectory='dir'\n",
        )).unwrap().tasks.pop().unwrap();
        let id = "d".repeat(64);
        let base = json!({
            "id": id, "name": "/owned", "state":"created",
            "user": "1001:1002", "image": image, "directory":"/workspace/dir",
            "entry":["/bin/sh"], "args":["-c","echo x | cat"],
            "host":{
                "NetworkMode":"none", "ReadonlyRootfs":true, "Privileged":false,
                "CapAdd":null, "CapDrop":["ALL"], "SecurityOpt":["no-new-privileges=true"],
                "Memory":536870912, "MemorySwap":536870912, "NanoCpus":1000000000,
                "PidsLimit":128, "PidMode":"", "IpcMode":"private", "Devices":[],
                "DeviceRequests":null, "Tmpfs":{"/tmp":"mode=1777,rw,nosuid,nodev,size=32m"}
            },
            "mounts":[{"Type":"bind","Source":"/tmp/checkout","Destination":"/workspace","Propagation":"rprivate","RW":true}]
        });
        let verify = |value: &serde_json::Value| {
            verify_policy(
                &serde_json::to_vec(value).unwrap(),
                &task,
                Path::new("/tmp/checkout"),
                "owned",
                (1001, 1002),
            )
        };
        assert_eq!(verify(&base).unwrap(), id);
        for (path, value) in [
            ("/id", json!("wrong")),
            ("/state", json!("running")),
            ("/name", json!("/foreign")),
            ("/user", json!("0:0")),
            ("/args/1", json!("other")),
            ("/host/NetworkMode", json!("bridge")),
            ("/host/ReadonlyRootfs", json!(false)),
            ("/host/Privileged", json!(true)),
            ("/host/CapDrop", json!([])),
            ("/host/MemorySwap", json!(0)),
            ("/host/PidsLimit", json!(0)),
            ("/host/IpcMode", json!("host")),
            ("/host/Tmpfs", json!({})),
            (
                "/host/SecurityOpt",
                json!(["no-new-privileges=true", "seccomp=unconfined"]),
            ),
            ("/mounts/0/Source", json!("/tmp/other-checkout")),
        ] {
            let mut altered = base.clone();
            *altered.pointer_mut(path).unwrap() = value;
            assert!(verify(&altered).is_err(), "{path}");
        }
        let mut added = base;
        added["mounts"].as_array_mut().unwrap().push(json!({
            "Type":"volume","Source":"/tmp/unexpected","Destination":"/other","Propagation":"","RW":true
        }));
        assert!(verify(&added).is_err());
    }

    #[test]
    fn command_policy_limits_authority_and_preserves_literal_arguments() {
        let img = format!("fixture/image@sha256:{}", "d".repeat(64));
        let p = Pipeline::parse(&format!(
            "schema=1\nname='oci'\n[[tasks]]\nname='a'\nimage='{img}'\nargv=['/bin/sh','-c','echo literal']\ndirectory='src'\n[tasks.environment]\nLABEL='two words=one value'\n"
        )).unwrap();
        let args = create_args(
            &p.tasks[0],
            Path::new("/tmp/with space"),
            "owned",
            1000,
            1001,
        )
        .unwrap();
        for flag in [
            "--network=none",
            "--read-only",
            "--pull=never",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges=true",
            "--user=1000:1001",
            "--mount=type=bind,src=/tmp/with space,dst=/workspace,bind-propagation=rprivate",
            "--workdir=/workspace/src",
            "--env=LABEL=two words=one value",
        ] {
            assert!(args.contains(&flag.to_owned()), "{flag}");
        }
        assert_eq!(
            args[args.len() - 3..],
            [img, "-c".into(), "echo literal".into()]
        );
        assert!(create_args(&p.tasks[0], Path::new("/tmp/a,b"), "owned", 1000, 1001).is_err());
    }
}
