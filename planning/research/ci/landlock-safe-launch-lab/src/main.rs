use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetStatus,
};
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
    SeccompRule,
};
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fs, io,
    net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket},
    os::unix::net::UnixStream,
    path::Path,
    process::Command,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn assert_denied<T>(what: &str, result: io::Result<T>) -> Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(()),
        Err(e) => Err(format!("unexpected refusal for {what}: {e}").into()),
        Ok(_) => Err(format!("policy unexpectedly admitted {what}").into()),
    }
}

fn exercise(path: &Path, port: Option<u16>, deny_inet: bool) -> Result<()> {
    let ok = path.join("allowed");
    let other = path.join("other");
    if env::var_os("RAVEL_PROBE_UNRELATED_ENV").is_some() {
        return Err("unrelated environment reached the exercise child".into());
    }
    if fs::read(ok.join("source"))? != b"allowed fixture" {
        return Err("verified allowed file differs".into());
    }
    fs::write(ok.join("new"), b"allowed output")?;
    assert_denied("a neighboring read", fs::read(other.join("source")))?;
    assert_denied(
        "a neighboring write",
        fs::write(other.join("new"), b"denied fixture"),
    )?;
    if let Some(port) = port {
        assert_denied(
            "a bind on owned loopback",
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)),
        )?;
        assert_denied(
            "a connection to the parent's live loopback listener",
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)),
        )?;
    }
    if deny_inet {
        verify_inet_socket_filter()?;
    }
    Ok(())
}

fn positive_loopback_controls() -> Result<()> {
    // These are local capability checks, not probe targets outside this process.
    let sockets = (
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?,
        UdpSocket::bind((Ipv6Addr::LOCALHOST, 0))?,
        TcpListener::bind((Ipv6Addr::LOCALHOST, 0))?,
    );
    drop(sockets);
    Ok(())
}

fn verify_inet_socket_filter() -> Result<()> {
    fn require_filtered<T>(what: &str, result: io::Result<T>) -> Result<()> {
        match result {
            Err(error) if error.raw_os_error() == Some(libc::EPERM) => Ok(()),
            Err(error) => {
                Err(format!("unexpected socket policy result for {what}: {error}").into())
            }
            Ok(_) => Err(format!("filter admitted {what}").into()),
        }
    }
    require_filtered(
        "a new IPv4 datagram socket",
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)),
    )?;
    require_filtered(
        "a new IPv6 datagram socket",
        UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)),
    )?;
    require_filtered(
        "a new IPv6 stream socket",
        TcpListener::bind((Ipv6Addr::LOCALHOST, 0)),
    )?;
    // Preserve the exact local IPC this fixture needs.
    let (a, b) = UnixStream::pair()?;
    drop((a, b));
    Ok(())
}

fn require_inet_socket_filter() -> Result<()> {
    let socket_family = |family| {
        SeccompRule::new(vec![SeccompCondition::new(
            0,
            SeccompCmpArgLen::Dword,
            SeccompCmpOp::Eq,
            family,
        )?])
    };
    let rules = BTreeMap::from([(
        libc::SYS_socket,
        vec![
            socket_family(libc::AF_INET as u64)?,
            socket_family(libc::AF_INET6 as u64)?,
        ],
    )]);
    let program: BpfProgram = SeccompFilter::new(
        rules,
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        env::consts::ARCH.try_into()?,
    )?
    .try_into()?;
    // The dedicated supervisor has not created any other threads. The
    // additional filter is inherited by the exact fixture child.
    seccompiler::apply_filter(&program)?;
    Ok(())
}

fn require_standard_descriptors(descriptors: impl IntoIterator<Item = u32>) -> io::Result<()> {
    let mut standard = [false; 3];
    for descriptor in descriptors {
        let Some(open) = standard.get_mut(descriptor as usize) else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unexpected inherited descriptor in trusted fixture launcher",
            ));
        };
        *open = true;
    }
    if standard.into_iter().all(|open| open) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "missing standard descriptor",
        ))
    }
}

fn check_trusted_descriptor_table() -> io::Result<()> {
    // The dedicated Rust supervisor is single-threaded at this point.
    // Enumerate names first so the listing's own descriptor is dropped
    // before checking which entries are still present.
    let directory = Path::new("/proc/self/fd");
    let mut names = Vec::new();
    for entry in fs::read_dir(directory)? {
        if names.len() == 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "descriptor table exceeds fixture bound",
            ));
        }
        let name = entry?.file_name();
        let descriptor = name
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected descriptor table entry",
                )
            })?;
        names.push(descriptor);
    }
    let mut present = Vec::with_capacity(names.len());
    for descriptor in names {
        match fs::symlink_metadata(directory.join(descriptor.to_string())) {
            Ok(metadata) if metadata.file_type().is_symlink() => present.push(descriptor),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unrecognized descriptor table entry",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    require_standard_descriptors(present)
}

#[cfg(test)]
mod descriptor_tests {
    use super::*;
    #[test]
    fn the_launcher_requires_only_and_all_standard_descriptors() {
        assert!(require_standard_descriptors([1, 2, 0]).is_ok());
        for incompatible in [vec![0, 1, 2, 3], vec![0, 1, 2, 123], vec![0, 2], vec![]] {
            assert_eq!(
                require_standard_descriptors(incompatible)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }
}

fn restrict_and_launch(path: &Path, port: Option<u16>, deny_inet: bool) -> Result<()> {
    check_trusted_descriptor_table()?;
    // This lab owns both fixture subtrees and only launches its own static executable.
    let stage = path.join("allowed");
    let helper = stage.join("worker");
    if !fs::symlink_metadata(&helper)?.is_file()
        || fs::read(&helper)? != fs::read(env::current_exe()?)?
    {
        return Err("fixture worker is not the exact ordinary supervisor binary".into());
    }
    let access = AccessFs::from_all(ABI::V3);
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(access)?;
    if port.is_some() {
        rules = rules.handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)?;
    }
    let status = rules
        .create()?
        .add_rule(
            PathBeneath::new(PathFd::new(&stage)?, access)
                .set_compatibility(CompatLevel::HardRequirement),
        )?
        .restrict_self()?;
    if !matches!(status.ruleset, RulesetStatus::FullyEnforced) || !status.no_new_privs {
        return Err(
            "strict filesystem policy was not completely installed; refusing to launch".into(),
        );
    }
    if deny_inet {
        require_inet_socket_filter()?;
    }
    let child = Command::new(helper)
        .arg("--exercise-owned-fixture")
        .arg(path)
        .args(port.map(|port| port.to_string()))
        .args(deny_inet.then_some("no-new-inet"))
        .current_dir(stage)
        .env_clear()
        .status()?;
    if !child.success() {
        return Err(format!("restricted worker failed: {child}").into());
    }
    Ok(())
}

fn run() -> Result<()> {
    let mut arguments = env::args_os().skip(1);
    let Some(role) = arguments.next() else {
        return run_parent(false, false);
    };
    if role == "--descriptor-table-fixture" && arguments.next().is_none() {
        check_trusted_descriptor_table()?;
        println!("Trusted fixture descriptor table contained standard streams only.");
        return Ok(());
    }
    if role == "--socket-filter-fixture" && arguments.next().is_none() {
        positive_loopback_controls()?;
        require_inet_socket_filter()?;
        verify_inet_socket_filter()?;
        println!("Socket filter isolated check: IPv4/IPv6 denied and local IPC allowed.");
        return Ok(());
    }
    if role == "--tcp-fixture" || role == "--inet-socket-fixture" {
        if arguments.next().is_some() {
            return Err("unexpected policy fixture argument".into());
        }
        return run_parent(true, role == "--inet-socket-fixture");
    }
    let path = arguments.next().ok_or("missing owned fixture path")?;
    let port = arguments
        .next()
        .map(|value| -> Result<u16> {
            let parsed = value
                .to_str()
                .ok_or("non-UTF8 fixture port")?
                .parse::<u16>()?;
            if parsed == 0 {
                return Err("expected the parent's live listener port".into());
            }
            Ok(parsed)
        })
        .transpose()?;
    let deny_inet = match arguments.next() {
        None => false,
        Some(mode) if mode == "no-new-inet" && port.is_some() => true,
        _ => return Err("unexpected probe argument".into()),
    };
    if arguments.next().is_some() {
        return Err("unexpected probe argument".into());
    }
    if role == "--exercise-owned-fixture" {
        return exercise(Path::new(&path), port, deny_inet);
    }
    if role == "--restrict-owned-fixture" {
        return restrict_and_launch(Path::new(&path), port, deny_inet);
    }
    Err("unexpected probe role".into())
}

fn run_parent(require_tcp: bool, deny_inet: bool) -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let path = temporary.path();
    let allowed = path.join("allowed");
    let other = path.join("other");
    fs::create_dir(&allowed)?;
    fs::create_dir(&other)?;
    fs::write(allowed.join("source"), b"allowed fixture")?;
    fs::write(other.join("source"), b"separate fixture")?;
    let program = env::current_exe()?;
    fs::copy(&program, allowed.join("worker"))?;
    // Before entering the policy, prove an owned loopback listener is
    // reachable. Keep it alive while the restricted worker tests denial.
    let listener = if require_tcp {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let outgoing = TcpStream::connect(listener.local_addr()?)?;
        let (accepted, _) = listener.accept()?;
        drop((outgoing, accepted));
        Some(listener)
    } else {
        None
    };
    let port = listener
        .as_ref()
        .map(TcpListener::local_addr)
        .transpose()?
        .map(|a| a.port());
    if deny_inet {
        positive_loopback_controls()?;
    }
    let supervisor = Command::new(program)
        .arg("--restrict-owned-fixture")
        .arg(path)
        .args(port.map(|port| port.to_string()))
        .args(deny_inet.then_some("no-new-inet"))
        .stdin(std::process::Stdio::null())
        .env("RAVEL_PROBE_UNRELATED_ENV", "test marker")
        .status()?;
    if !supervisor.success() {
        return Err(format!("filesystem supervisor refused or failed: {supervisor}").into());
    }
    if fs::read(allowed.join("new"))? != b"allowed output"
        || fs::read(other.join("source"))? != b"separate fixture"
        || other.join("new").exists()
    {
        return Err("unexpected filesystem evidence".into());
    }
    drop(listener);
    if deny_inet {
        println!(
            "Strict filesystem and new IPv4/IPv6 socket restrictions survived child launch; local IPC control passed."
        );
    } else if require_tcp {
        println!(
            "Required filesystem, TCP bind and TCP connect restrictions survived child launch."
        );
    } else {
        println!("Strict safe-Rust filesystem policy persisted across a child launch.");
    }
    Ok(())
}

fn main() {
    if let Err(problem) = run() {
        eprintln!("{problem}");
        std::process::exit(1);
    }
}
