use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, RulesetStatus,
};
use std::{
    env,
    error::Error,
    fs, io,
    net::{Ipv4Addr, TcpListener, TcpStream},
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

fn exercise(path: &Path, port: Option<u16>) -> Result<()> {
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
    Ok(())
}

fn restrict_and_launch(path: &Path, port: Option<u16>) -> Result<()> {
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
    let child = Command::new(helper)
        .arg("--exercise-owned-fixture")
        .arg(path)
        .args(port.map(|port| port.to_string()))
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
        return run_parent(false);
    };
    if role == "--tcp-fixture" && arguments.next().is_none() {
        return run_parent(true);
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
    if arguments.next().is_some() {
        return Err("unexpected probe argument".into());
    }
    if role == "--exercise-owned-fixture" {
        return exercise(Path::new(&path), port);
    }
    if role == "--restrict-owned-fixture" {
        return restrict_and_launch(Path::new(&path), port);
    }
    Err("unexpected probe role".into())
}

fn run_parent(require_tcp: bool) -> Result<()> {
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
    let supervisor = Command::new(program)
        .arg("--restrict-owned-fixture")
        .arg(path)
        .args(port.map(|port| port.to_string()))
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
    if require_tcp {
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
