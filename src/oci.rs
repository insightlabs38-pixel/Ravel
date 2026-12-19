//! Local Docker execution policy. Containers reduce ambient privileges; they
//! are not a boundary for hostile images or a promise of hermetic builds.
use crate::pipeline::Task;
use std::{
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
