//! Explicit filesystem- and socket-restricted static Linux tasks.
//! This is not a general hostile-code sandbox or release authority.
use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetStatus,
};
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};
use std::{
    collections::BTreeMap,
    env, fs, io,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

const WORKER: &str = "--ravel-owned-static-policy-worker";

fn error(cause: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("required static task policy unavailable: {cause}"))
}

pub(crate) fn preflight() -> io::Result<()> {
    // Check required kernel rights in the parent without restricting it.
    Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V3))
        .map_err(error)?
        .handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)
        .map_err(error)?
        .create()
        .map(|_| ())
        .map_err(error)
}

fn require_standard_descriptors() -> io::Result<()> {
    let ids = fs::read_dir("/proc/self/fd")
        .map_err(error)?
        .map(|entry| {
            let entry = entry.map_err(error)?;
            entry
                .file_name()
                .to_str()
                .and_then(|text| text.parse::<u32>().ok())
                .ok_or_else(|| error("unexpected descriptor name"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut standard = [false; 3];
    // The enumeration itself is closed now. It must not appear as an
    // inherited descriptor in the actual launch set.
    for fd in ids {
        match fs::symlink_metadata(format!("/proc/self/fd/{fd}")) {
            Ok(_) if fd < 3 => standard[fd as usize] = true,
            Ok(_) => return Err(error("unexpected inherited descriptor")),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(error(err)),
        }
    }
    if !standard.into_iter().all(|present| present) {
        return Err(error("standard owned task streams are not complete"));
    }
    Ok(())
}

pub(crate) fn command(stage: &Path, directory: &Path, argv: &[String]) -> io::Result<Command> {
    let stage = stage.canonicalize()?;
    let directory = directory.canonicalize()?;
    if !directory.starts_with(&stage) {
        return Err(error("task directory is outside its private capture"));
    }
    let program: crate::path::RepoPath = argv
        .first()
        .and_then(|word| word.strip_prefix("./"))
        .ok_or_else(|| error("static tasks must name an explicit ./program in the captured tree"))?
        .parse()
        .map_err(error)?;
    let program = directory.join(program.as_str());
    if !fs::symlink_metadata(&program)?.is_file() || program.canonicalize()? != program {
        return Err(error(
            "static task program must be an ordinary captured file",
        ));
    }
    let mut cmd = Command::new(env::current_exe()?);
    cmd.arg(WORKER)
        .arg(stage)
        .arg(&directory)
        .arg(program)
        .args(&argv[1..])
        .current_dir(directory)
        .env_clear();
    Ok(cmd)
}

pub fn dispatch_worker() {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WORKER)) {
        return;
    }
    let result = (|| {
        let stage: PathBuf = args
            .next()
            .ok_or_else(|| error("workspace missing"))?
            .into();
        let directory: PathBuf = args
            .next()
            .ok_or_else(|| error("working directory missing"))?
            .into();
        let program: PathBuf = args.next().ok_or_else(|| error("program missing"))?.into();
        require_standard_descriptors()?;
        if !stage.is_absolute()
            || stage.canonicalize()? != stage
            || !directory.starts_with(&stage)
            || directory.canonicalize()? != directory
            || !program.starts_with(&directory)
            || !fs::symlink_metadata(&program)?.is_file()
            || program.canonicalize()? != program
        {
            return Err(error(
                "worker paths are not inside the exact private capture",
            ));
        }
        let access = AccessFs::from_all(ABI::V3);
        let status = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(access)
            .map_err(error)?
            .handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)
            .map_err(error)?
            .create()
            .map_err(error)?
            .add_rule(
                PathBeneath::new(PathFd::new(&stage).map_err(error)?, access)
                    .set_compatibility(CompatLevel::HardRequirement),
            )
            .map_err(error)?
            .restrict_self()
            .map_err(error)?;
        if !matches!(status.ruleset, RulesetStatus::FullyEnforced) || !status.no_new_privs {
            return Err(error(
                "required filesystem and TCP restrictions were not fully installed",
            ));
        }
        let rules = BTreeMap::from([
            (libc::SYS_socket, Vec::new()),
            (libc::SYS_socketpair, Vec::new()),
            (libc::SYS_io_uring_setup, Vec::new()),
        ]);
        let program_filter: BpfProgram = SeccompFilter::new(
            rules,
            SeccompAction::Allow,
            SeccompAction::Errno(libc::EPERM as u32),
            env::consts::ARCH.try_into().map_err(error)?,
        )
        .map_err(error)?
        .try_into()
        .map_err(error)?;
        seccompiler::apply_filter(&program_filter).map_err(error)?;
        Err::<(), _>(error(
            Command::new(program)
                .args(args)
                .current_dir(directory)
                .env_clear()
                .exec(),
        ))
    })();
    if let Err(err) = result {
        eprintln!("{err}");
        std::process::exit(126);
    }
}
