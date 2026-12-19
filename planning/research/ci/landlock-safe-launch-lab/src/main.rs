use landlock::{
    ABI, Access, AccessFs, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus,
};
use std::{env, error::Error, fs, io, path::Path, process::Command};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn assert_denied<T>(what: &str, result: io::Result<T>) -> Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(()),
        Err(e) => Err(format!("unexpected refusal for {what}: {e}").into()),
        Ok(_) => Err(format!("policy unexpectedly admitted {what}").into()),
    }
}

fn exercise(path: &Path) -> Result<()> {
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
    Ok(())
}

fn restrict_and_launch(path: &Path) -> Result<()> {
    // This lab owns both fixture subtrees and only launches its own static executable.
    let stage = path.join("allowed");
    let helper = stage.join("worker");
    let access = AccessFs::from_all(ABI::V3);
    let status = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(access)?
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
    if let Some(role) = arguments.next() {
        let path = arguments.next().ok_or("missing owned fixture path")?;
        if arguments.next().is_some() {
            return Err("unexpected probe argument".into());
        }
        if role == "--exercise-owned-fixture" {
            return exercise(Path::new(&path));
        }
        if role == "--restrict-owned-fixture" {
            return restrict_and_launch(Path::new(&path));
        }
        return Err("unexpected probe role".into());
    }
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
    let supervisor = Command::new(program)
        .arg("--restrict-owned-fixture")
        .arg(path)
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
    println!("Strict safe-Rust filesystem policy persisted across a child launch.");
    Ok(())
}

fn main() {
    if let Err(problem) = run() {
        eprintln!("{problem}");
        std::process::exit(1);
    }
}
