//! Authoritative ref capture for an explicitly approved Git reftable.
//! Git is used only to enumerate refs; Gitoxide still reads sealed objects.
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Seek, Write},
    process::{Child, ChildStdout, Stdio},
};

pub(super) fn uses_reftable(repo: &gix::Repository) -> bool {
    repo.config_snapshot()
        .string("extensions.refStorage")
        .as_deref()
        == Some(gix::bstr::BStr::new("reftable"))
}

pub fn import_reftable(
    directory: &Path,
    into: &Path,
    branch: Option<&BranchName>,
    options: GitImportOptions,
) -> io::Result<GitImport> {
    let git = open_local(directory)?;
    import_reftable_with(
        directory,
        git,
        into,
        branch,
        ImportSettings {
            limits: options.limits()?,
            checkout: options.checkout,
            precreated: true,
            partial_bodies: None,
        },
        || Ok(()),
    )
    .map(|result| result.0)
}

pub(super) fn import_reftable_with(
    directory: &Path,
    git: gix::Repository,
    into: &Path,
    branch: Option<&BranchName>,
    settings: ImportSettings<'_>,
    verify_context: impl FnOnce() -> io::Result<()>,
) -> io::Result<(GitImport, SourceRefs)> {
    large_stream::supported_platform()?;
    let limits = settings.limits;
    let admin = git_directory(directory)?;
    let config = check_admin(&admin)?;
    if git.git_dir() != admin || !uses_reftable(&git) {
        return Err(invalid(
            "expected the approved local Git reftable directory",
        ));
    }
    let exe = large_stream::absolute_git_executable()?;
    let algorithm = GitAlgorithm::from_hash(git.object_hash())?;
    let format = scalar(&exe, &admin, &["rev-parse", "--show-ref-format"])?;
    if format != "reftable" {
        return Err(invalid(
            "trusted Git cannot read this reftable reference format",
        ));
    }
    crate::bundle::restore_new(
        into,
        |target| {
            import_resolved(
                git,
                target,
                settings,
                |_| {
                    // The explicit repository and config must be stable before
                    // reading refs, including for the pre-publication reread.
                    if check_admin(&admin)? != config {
                        return Err(changed("reftable configuration changed"));
                    }
                    select_refs(
                        capture_refs(&exe, &admin, algorithm, branch, limits.refs)?,
                        branch,
                    )
                },
                || {
                    if check_admin(&admin)? != config {
                        return Err(changed("reftable configuration changed before publication"));
                    }
                    verify_context()
                },
                || {},
            )
        },
        || {},
    )
}

pub(super) fn migrate_fresh_export(bare: &Path, expected: &SourceRefs) -> io::Result<()> {
    let exe = large_stream::absolute_git_executable()?;
    let status = large_stream::local_git(&exe, bare)
        .args(["refs", "migrate", "--ref-format=reftable", "--no-reflog"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(invalid(
            "trusted Git could not publish the private reftable layout",
        ));
    }
    check_admin(bare)?;
    if scalar(&exe, bare, &["rev-parse", "--show-ref-format"])? != "reftable"
        || capture_refs(
            &exe,
            bare,
            expected.algorithm,
            None,
            expected.branch.len() + expected.tag.len(),
        )? != *expected
    {
        return Err(invalid(
            "reftable export did not preserve the exact Git refs",
        ));
    }
    Ok(())
}

fn check_admin(admin: &Path) -> io::Result<Vec<u8>> {
    if !fs::symlink_metadata(admin)?.is_dir() {
        return Err(invalid("reftable administrative directory is not ordinary"));
    }
    match fs::symlink_metadata(admin.join("config.worktree")) {
        Ok(_) => return Err(invalid("reftable worktree configuration is unsupported")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    check_git_nodes(admin.join("reftable"), false)?;
    if !admin.join("reftable").is_dir() {
        return Err(invalid("approved Git repository has no reftable directory"));
    }
    let config = crate::io::read_bounded(
        crate::io::open_regular_nofollow(&admin.join("config"))?,
        1 << 20,
    )?;
    let parsed = gix::config::File::from_bytes_no_includes(
        &config,
        gix::config::file::Metadata::default(),
        Default::default(),
    )
    .map_err(git_err)?;
    if parsed.sections_by_name("include").is_some()
        || parsed.sections_by_name("includeIf").is_some()
    {
        return Err(invalid(
            "reftable import does not open Git configuration includes",
        ));
    }
    if parsed.raw_value("extensions.refStorage").ok().as_deref()
        != Some(gix::bstr::BStr::new("reftable"))
    {
        return Err(invalid(
            "approved Git repository is not configured for reftable",
        ));
    }
    drop(parsed);
    Ok(config)
}

fn changed(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, message)
}

struct Capture {
    child: Child,
    pipe: BufReader<ChildStdout>,
}

impl Capture {
    fn open(exe: &Path, dir: &Path, args: &[&str]) -> io::Result<Self> {
        Self::open_with_input(exe, dir, args, Stdio::null())
    }

    fn open_with_input(exe: &Path, dir: &Path, args: &[&str], input: Stdio) -> io::Result<Self> {
        let mut child = large_stream::local_git(exe, dir)
            .args(args)
            .stdin(input)
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| invalid("missing Git reference stream"))?;
        Ok(Self {
            child,
            pipe: BufReader::new(stdout),
        })
    }

    fn finish(&mut self) -> io::Result<()> {
        let status = self.child.wait()?;
        if status.success() {
            Ok(())
        } else {
            Err(invalid(
                "trusted Git could not read the selected local refs",
            ))
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

const MAX_RECORD_BYTES: u64 = 16 << 10;

fn scalar(exe: &Path, dir: &Path, args: &[&str]) -> io::Result<String> {
    let mut capture = Capture::open(exe, dir, args)?;
    let mut raw = Vec::new();
    (&mut capture.pipe)
        .take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_RECORD_BYTES {
        return Err(invalid("Git reference metadata exceeds its parsing budget"));
    }
    capture.finish()?;
    let raw = raw
        .strip_suffix(b"\n")
        .ok_or_else(|| invalid("missing Git reference metadata"))?;
    if raw.contains(&b'\n') || raw.contains(&0) {
        return Err(invalid("unexpected multiline Git reference metadata"));
    }
    utf8(raw.strip_suffix(b"\r").unwrap_or(raw)).map(ToOwned::to_owned)
}

fn attached(exe: &Path, dir: &Path) -> io::Result<BranchName> {
    scalar(
        exe,
        dir,
        &["symbolic-ref", "--no-recurse", "--quiet", "HEAD"],
    )?
    .strip_prefix("refs/heads/")
    .ok_or_else(|| invalid("reftable Git HEAD must select a local branch"))?
    .parse()
    .map_err(io::Error::other)
}

fn capture_refs(
    exe: &Path,
    dir: &Path,
    algorithm: GitAlgorithm,
    selected: Option<&BranchName>,
    budget: usize,
) -> io::Result<SourceRefs> {
    let head = selected.cloned().map_or_else(|| attached(exe, dir), Ok)?;
    let limit = format!("--count={}", budget + 1);
    let capture = Capture::open(
        exe,
        dir,
        &[
            "for-each-ref",
            &limit,
            "--format=%(refname)%00%(objectname)%00%(symref)",
        ],
    )?;
    let result = stream_refs(capture, algorithm, head, budget)?;
    if selected.is_none() {
        if attached(exe, dir)? != result.head {
            return Err(changed("reftable HEAD moved during capture"));
        }
        if !result.branch.contains_key(result.head.as_str()) {
            return Err(invalid("attached reftable HEAD is not a retained branch"));
        }
    }
    Ok(result)
}

pub(super) struct SelectedRefs {
    admin: PathBuf,
    config: Vec<u8>,
    directory_identity: same_file::Handle,
    exe: PathBuf,
}

impl SelectedRefs {
    pub(super) fn open(directory: &Path, git: &gix::Repository) -> io::Result<Self> {
        let admin = git_directory(directory)?;
        if git.git_dir() != admin {
            return Err(invalid(
                "expected an ordinary reftable administrative directory",
            ));
        }
        let config = check_admin(&admin)?;
        let directory_identity = same_file::Handle::from_path(&admin)?;
        let exe = large_stream::absolute_git_executable()?;
        Ok(Self {
            admin,
            config,
            directory_identity,
            exe,
        })
    }

    fn check_linked_context(
        &self,
        linked: &linked::LinkedControl,
        worktree: &Path,
    ) -> io::Result<()> {
        if !linked.uses_reftable()
            || !linked
                .administrative
                .starts_with(self.admin.join("worktrees"))
        {
            return Err(invalid(
                "linked ref is not in the approved reftable registry",
            ));
        }
        self.check_context()?;
        linked.recheck(worktree, &self.admin)
    }

    pub(super) fn linked_branch(
        &self,
        linked: &linked::LinkedControl,
        worktree: &Path,
    ) -> io::Result<BranchName> {
        self.check_linked_context(linked, worktree)?;
        // The physical HEAD is a discovery stub; only the trusted Git
        // executable reads this worktree's authoritative logical ref.
        let current = attached(&self.exe, &linked.administrative)?;
        self.check_linked_context(linked, worktree)?;
        Ok(current)
    }

    pub(super) fn require_linked_head(
        &self,
        linked: &linked::LinkedControl,
        worktree: &Path,
        branch: &BranchName,
    ) -> io::Result<()> {
        if &self.linked_branch(linked, worktree)? != branch {
            return Err(changed(
                "the linked Git reftable HEAD differs from the selected branch",
            ));
        }
        Ok(())
    }

    pub(super) fn require_linked_detached(
        &self,
        linked: &linked::LinkedControl,
        worktree: &Path,
        expected: GitId,
    ) -> io::Result<()> {
        let detached = || {
            let status = large_stream::local_git(&self.exe, &linked.administrative)
                .args(["symbolic-ref", "--no-recurse", "--quiet", "HEAD"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?;
            match status.code() {
                Some(1) => Ok(()), // Git reserves 1 for a nonsymbolic ref.
                Some(0) => Err(changed(
                    "the linked reftable worktree is attached, not detached",
                )),
                _ => Err(invalid(
                    "trusted Git could not classify the linked reftable HEAD",
                )),
            }
        };
        self.check_linked_context(linked, worktree)?;
        detached()?;
        let current = scalar(
            &self.exe,
            &linked.administrative,
            &["rev-parse", "--verify", "HEAD"],
        )?;
        detached()?;
        let mut replacement = Capture::open(
            &self.exe,
            &self.admin,
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                "refs/replace",
            ],
        )?;
        let mut record = Vec::new();
        (&mut replacement.pipe)
            .take(MAX_RECORD_BYTES + 1)
            .read_to_end(&mut record)?;
        if !record.is_empty() {
            return Err(invalid(
                "Git replacement refs are unavailable for exact reftable import",
            ));
        }
        replacement.finish()?;
        self.check_linked_context(linked, worktree)?;
        if current != expected.to_string() {
            return Err(changed(
                "linked reftable worktree is not detached at the exact requested Commit",
            ));
        }
        Ok(())
    }

    pub(super) fn observe(
        &self,
        algorithm: GitAlgorithm,
        head: &BranchName,
        branches: &BTreeSet<&str>,
        tags: &BTreeSet<&str>,
    ) -> io::Result<SourceRefs> {
        self.check_context()?;
        // A temporary file bounds our input by the already validated names,
        // avoids Windows command-line limits, and cannot deadlock on two pipes.
        let mut patterns = tempfile::tempfile()?;
        for (namespace, names) in [("heads", branches), ("tags", tags)] {
            for name in names {
                // Git's unadorned patterns also match descendants. A
                // one-byte character class anchors the complete glob. Branch
                // and tag names were parsed and are nonempty portable ASCII.
                let (prefix, last) = name.split_at(name.len() - 1);
                writeln!(patterns, "refs/{namespace}/{prefix}[{last}]")?;
            }
        }
        writeln!(patterns, "refs/replace")?;
        patterns.rewind()?;
        let limit = format!("--count={}", MAX_REFS + 1);
        let capture = Capture::open_with_input(
            &self.exe,
            &self.admin,
            &[
                "for-each-ref",
                "--stdin",
                &limit,
                "--format=%(refname)%00%(objectname)%00%(symref)",
            ],
            Stdio::from(patterns),
        )?;
        let result = stream_refs(capture, algorithm, head.clone(), MAX_REFS)?;
        self.check_context()?;
        if result
            .branch
            .keys()
            .any(|name| !branches.contains(name.as_str()))
            || result.tag.keys().any(|name| !tags.contains(name.as_str()))
            || result.ignored != 0
        {
            return Err(invalid("Git returned an unrequested ref for exact capture"));
        }
        Ok(result)
    }

    pub(super) fn branch_tip(
        &self,
        algorithm: GitAlgorithm,
        branch: &BranchName,
    ) -> io::Result<Option<GitId>> {
        let result = self.observe(
            algorithm,
            branch,
            &BTreeSet::from([branch.as_str()]),
            &BTreeSet::new(),
        )?;
        Ok(result.branch.get(branch.as_str()).copied())
    }

    pub(super) fn require_no_ref_hooks(&self) -> io::Result<()> {
        self.check_context()?;
        let config = gix::config::File::from_bytes_no_includes(
            &self.config,
            gix::config::file::Metadata::default(),
            Default::default(),
        )
        .map_err(git_err)?;
        if config.raw_value("core.hooksPath").is_ok() {
            return Err(invalid(
                "outbound reftable bridge does not bypass a configured hooks path",
            ));
        }
        let hooks = self.admin.join("hooks");
        match fs::symlink_metadata(&hooks) {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Err(invalid("Git hook directory is not ordinary")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        match fs::symlink_metadata(hooks.join("reference-transaction")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
            Ok(_) => Err(invalid(
                "outbound reftable bridge does not bypass a reference transaction hook",
            )),
        }
    }

    /// Prepare the Git-native reftable transaction before checking branch
    /// type again under its writer lock. An object-only CAS can replace a
    /// symbolic ref with the same resolved ID; it is not sufficient here.
    pub(super) fn update_checked_branch(
        &self,
        algorithm: GitAlgorithm,
        branch: &BranchName,
        previous: Option<GitId>,
        next: GitId,
    ) -> io::Result<()> {
        self.require_no_ref_hooks()?;
        let label = format!("refs/heads/{}", branch.as_str());
        let edit = match previous {
            Some(prior) => format!("update {label} {next} {prior}"),
            None => format!("create {label} {next}"),
        };
        let mut child = large_stream::local_git(&self.exe, &self.admin)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsync=reference",
                "-c",
                "core.fsyncMethod=fsync",
                "update-ref",
                "--stdin",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child
            .stdin
            .take()
            .expect("Git update transaction stdin piped");
        let mut output = BufReader::new(
            child
                .stdout
                .take()
                .expect("Git update transaction stdout piped"),
        );
        let expect_ack = |out: &mut BufReader<ChildStdout>, expected: &str| -> io::Result<()> {
            let mut line = String::new();
            out.take(64).read_line(&mut line)?;
            if line.trim_end() != expected {
                return Err(changed(
                    "Git did not acknowledge its exact reftable transaction",
                ));
            }
            Ok(())
        };
        let prepared = (|| {
            input.write_all(b"start\n")?;
            expect_ack(&mut output, "start: ok")?;
            writeln!(input, "option no-deref\n{edit}\nprepare")?;
            expect_ack(&mut output, "prepare: ok")?;
            self.require_no_ref_hooks()?;
            if self.branch_tip(algorithm, branch)? != previous {
                return Err(changed(
                    "Git reftable branch changed before exact publication",
                ));
            }
            Ok::<(), io::Error>(())
        })();
        if let Err(error) = prepared {
            let _ = input.write_all(b"abort\n");
            drop(input);
            drop(output);
            let _ = child.wait();
            return Err(error);
        }
        let committed = input
            .write_all(b"commit\n")
            .and_then(|()| expect_ack(&mut output, "commit: ok"));
        drop(input);
        drop(output);
        let status = child.wait()?;
        if committed.is_err() || !status.success() {
            return Err(changed(
                "Git reftable commit outcome is unconfirmed; check the exact branch",
            ));
        }
        if self.branch_tip(algorithm, branch)? != Some(next) {
            return Err(changed(
                "Git reftable commit completed but its branch no longer matches",
            ));
        }
        Ok(())
    }

    fn check_context(&self) -> io::Result<()> {
        if same_file::Handle::from_path(&self.admin)? != self.directory_identity
            || check_admin(&self.admin)? != self.config
        {
            return Err(changed(
                "reftable administrative directory or configuration changed",
            ));
        }
        Ok(())
    }
}

fn stream_refs(
    mut capture: Capture,
    algorithm: GitAlgorithm,
    head: BranchName,
    budget: usize,
) -> io::Result<SourceRefs> {
    let mut result = SourceRefs {
        algorithm,
        head,
        branch: BTreeMap::new(),
        tag: BTreeMap::new(),
        ignored: 0,
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut capture.pipe)
            .take(MAX_RECORD_BYTES + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() as u64 > MAX_RECORD_BYTES
            || result.branch.len() + result.tag.len() + result.ignored >= budget
        {
            return Err(invalid(
                "Git reftable exceeds the reference count or parsing budget",
            ));
        }
        let record = line
            .strip_suffix(b"\n")
            .ok_or_else(|| invalid("truncated Git reftable record"))?;
        let mut fields = record
            .strip_suffix(b"\r")
            .unwrap_or(record)
            .split(|byte| *byte == 0);
        let (Some(name), Some(object), Some(symref), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(invalid("invalid Git reftable record"));
        };
        let name = utf8(name)?;
        let (name, map) = if let Some(name) = name.strip_prefix("refs/heads/") {
            name.parse::<BranchName>().map_err(io::Error::other)?;
            (name, &mut result.branch)
        } else if let Some(name) = name.strip_prefix("refs/tags/") {
            name.parse::<TagName>().map_err(io::Error::other)?;
            (name, &mut result.tag)
        } else if name.starts_with("refs/replace/") {
            return Err(invalid("Git history replacement refs are unsupported"));
        } else {
            result.ignored += 1;
            continue;
        };
        let id = GitId::from_hex(object).map_err(git_err)?;
        if !symref.is_empty()
            || id.is_null()
            || id.to_string().as_bytes() != object
            || GitAlgorithm::from_hash(id.kind())? != algorithm
            || map.insert(name.to_owned(), id).is_some()
        {
            return Err(invalid("symbolic, duplicate or invalid Git reftable ref"));
        }
    }
    capture.finish()?;
    Ok(result)
}

#[cfg(all(test, unix))]
mod transaction_tests {
    use super::*;
    use std::process::Command;

    #[test]
    #[ignore = "requires local Git with reftable support"]
    fn prepared_reftable_transaction_aborts_if_the_branch_is_symbolic() {
        let root = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let command = Command::new("git")
                .current_dir(root.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.test",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(command.status.success(), "{args:?}: {command:?}");
            String::from_utf8(command.stdout).unwrap().trim().to_owned()
        };
        git(&[
            "init",
            "--ref-format=reftable",
            "--object-format=sha256",
            "--initial-branch=main",
        ]);
        git(&["commit", "--allow-empty", "-m", "first"]);
        let prior = git(&["rev-parse", "HEAD"]);
        git(&["commit", "--allow-empty", "-m", "second"]);
        let next = git(&["rev-parse", "HEAD"]);
        git(&["update-ref", "refs/heads/direct", &prior]);
        git(&["symbolic-ref", "refs/heads/alias", "refs/heads/direct"]);
        let repository = open_local(root.path()).unwrap();
        let observer = SelectedRefs::open(root.path(), &repository).unwrap();
        let algorithm = GitAlgorithm::from_hash(repository.object_hash()).unwrap();
        let before = GitId::from_hex(prior.as_bytes()).unwrap();
        let after = GitId::from_hex(next.as_bytes()).unwrap();
        assert!(
            observer
                .update_checked_branch(algorithm, &"alias".parse().unwrap(), Some(before), after)
                .is_err()
        );
        assert_eq!(
            git(&["symbolic-ref", "refs/heads/alias"]),
            "refs/heads/direct"
        );
        assert_eq!(git(&["rev-parse", "refs/heads/direct"]), prior);
        observer
            .update_checked_branch(algorithm, &"direct".parse().unwrap(), Some(before), after)
            .unwrap();
        assert_eq!(git(&["rev-parse", "refs/heads/direct"]), next);
    }
}
