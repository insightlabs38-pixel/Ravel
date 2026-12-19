use clap::Subcommand;
use ravel::{
    selector::Revision,
    signing::{self, DetachedSignature, Statement, SubjectKind},
    snapshots::SnapshotSelector,
};
use serde_json::json;
use std::{
    io::{self, Write},
    path::PathBuf,
};

#[derive(Subcommand)]
pub(super) enum SignatureCommand {
    /// Create a fresh owner-only seed and independently shareable public key.
    Keygen {
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        public: PathBuf,
    },
    /// Export the public key from an existing private seed.
    Public {
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    SignCommit {
        #[arg(default_value = "@")]
        revision: Revision,
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    VerifyCommit {
        revision: Revision,
        #[arg(long)]
        public: PathBuf,
        #[arg(long)]
        signature: PathBuf,
    },
    /// Sign the exact tag name and its verified native target.
    SignTag {
        name: ravel::tags::TagName,
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    /// Verify a detached signature for the exact tag, not another alias.
    VerifyTag {
        name: ravel::tags::TagName,
        #[arg(long)]
        public: PathBuf,
        #[arg(long)]
        signature: PathBuf,
    },
    SignSnapshot {
        snapshot: SnapshotSelector,
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    SignOutput {
        #[arg(long)]
        run: uuid::Uuid,
        #[arg(long)]
        task: String,
        #[arg(long)]
        project: bool,
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    VerifyOutput {
        #[arg(long)]
        run: uuid::Uuid,
        #[arg(long)]
        task: String,
        #[arg(long)]
        project: bool,
        #[arg(long)]
        public: PathBuf,
        #[arg(long)]
        signature: PathBuf,
    },
    /// Sign an exact retained deployment generation and its verified producer.
    SignDeployment {
        name: String,
        #[arg(long)]
        generation: uuid::Uuid,
        #[arg(long)]
        project: bool,
        /// Select a standalone Docker-backed service instead of a static or coherent rollout.
        #[arg(long)]
        backend: bool,
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    /// Verify exact historical deployment provenance, not current health.
    VerifyDeployment {
        name: String,
        #[arg(long)]
        generation: uuid::Uuid,
        #[arg(long)]
        project: bool,
        /// Select a standalone Docker-backed service instead of a static or coherent rollout.
        #[arg(long)]
        backend: bool,
        #[arg(long)]
        public: PathBuf,
        #[arg(long)]
        signature: PathBuf,
    },
    /// Sign the exact Project release plan, not a deployment or submission.
    SignRelease {
        spec: PathBuf,
        #[arg(long)]
        snapshot: SnapshotSelector,
        #[arg(long)]
        run: uuid::Uuid,
        #[arg(long)]
        private: PathBuf,
        #[arg(long)]
        into: PathBuf,
    },
    /// Reconstruct and verify a detached signature for the exact Project release plan.
    VerifyRelease {
        spec: PathBuf,
        #[arg(long)]
        snapshot: SnapshotSelector,
        #[arg(long)]
        run: uuid::Uuid,
        #[arg(long)]
        public: PathBuf,
        #[arg(long)]
        signature: PathBuf,
    },
    VerifySnapshot {
        snapshot: SnapshotSelector,
        #[arg(long)]
        public: PathBuf,
        #[arg(long)]
        signature: PathBuf,
    },
}

pub(super) fn run(cli: &crate::Cli, command: &SignatureCommand) -> io::Result<()> {
    let result = match command {
        SignatureCommand::Keygen { private, public } => {
            json!({"schema":1,"public_key_id":signing::generate(private,public)?})
        }
        SignatureCommand::Public { private, into } => {
            json!({"schema":1,"public_key_id":signing::export_public(private,into)?})
        }
        SignatureCommand::SignCommit {
            revision,
            private,
            into,
        } => {
            let subject = commit(cli, revision)?;
            let key = signing::read_private(private)?;
            let signed = signing::sign(&key, subject)?;
            signed.write(into)?;
            json!({"schema":1,"statement":signed.statement,"public_key_id":signed.public_key_id})
        }
        SignatureCommand::VerifyCommit {
            revision,
            public,
            signature,
        } => {
            let subject = commit(cli, revision)?;
            let key = signing::read_public(public)?;
            DetachedSignature::read(signature)?.verify(&subject, &key)?;
            json!({"schema":1,"verified":true,"statement":subject,"public_key_id":signing::fingerprint(&key)})
        }
        SignatureCommand::SignTag {
            name,
            private,
            into,
        } => {
            let (subject, evidence) = crate::repository_at(cli)?.tag_statement(name)?;
            let signed = signing::sign(&signing::read_private(private)?, subject)?;
            signed.write(into)?;
            json!({"schema":1,"statement":signed.statement,"evidence":evidence,"public_key_id":signed.public_key_id})
        }
        SignatureCommand::VerifyTag {
            name,
            public,
            signature,
        } => {
            let (subject, evidence) = crate::repository_at(cli)?.tag_statement(name)?;
            let key = signing::read_public(public)?;
            DetachedSignature::read(signature)?.verify(&subject, &key)?;
            json!({"schema":1,"verified":true,"statement":subject,"evidence":evidence,"public_key_id":signing::fingerprint(&key)})
        }
        SignatureCommand::SignSnapshot {
            snapshot,
            private,
            into,
        } => {
            let subject = project_snapshot(cli, snapshot)?;
            let signed = signing::sign(&signing::read_private(private)?, subject)?;
            signed.write(into)?;
            json!({"schema":1,"statement":signed.statement,"public_key_id":signed.public_key_id})
        }
        SignatureCommand::SignOutput {
            run,
            task,
            project,
            private,
            into,
        } => {
            let (subject, evidence) = output(cli, *project, *run, task)?;
            let signed = signing::sign(&signing::read_private(private)?, subject)?;
            signed.write(into)?;
            json!({"schema":1,"statement":signed.statement,"evidence":evidence,"public_key_id":signed.public_key_id})
        }
        SignatureCommand::VerifyOutput {
            run,
            task,
            project,
            public,
            signature,
        } => {
            let (subject, evidence) = output(cli, *project, *run, task)?;
            let key = signing::read_public(public)?;
            DetachedSignature::read(signature)?.verify(&subject, &key)?;
            json!({"schema":1,"verified":true,"statement":subject,"evidence":evidence,"public_key_id":signing::fingerprint(&key)})
        }
        SignatureCommand::SignDeployment {
            name,
            generation,
            project,
            backend,
            private,
            into,
        } => {
            let (subject, evidence) = deployment(cli, *project, *backend, name, *generation)?;
            let signed = signing::sign(&signing::read_private(private)?, subject)?;
            signed.write(into)?;
            json!({"schema":1,"statement":signed.statement,"evidence":evidence,"public_key_id":signed.public_key_id})
        }
        SignatureCommand::VerifyDeployment {
            name,
            generation,
            project,
            backend,
            public,
            signature,
        } => {
            let (subject, evidence) = deployment(cli, *project, *backend, name, *generation)?;
            let key = signing::read_public(public)?;
            DetachedSignature::read(signature)?.verify(&subject, &key)?;
            json!({"schema":1,"verified":true,"statement":subject,"evidence":evidence,"public_key_id":signing::fingerprint(&key)})
        }
        SignatureCommand::SignRelease {
            spec,
            snapshot,
            run,
            private,
            into,
        } => {
            let (subject, plan) = release(cli, spec, snapshot, *run)?;
            let signed = signing::sign(&signing::read_private(private)?, subject)?;
            signed.write(into)?;
            json!({"schema":1,"statement":signed.statement,"plan":plan.id,"public_key_id":signed.public_key_id})
        }
        SignatureCommand::VerifyRelease {
            spec,
            snapshot,
            run,
            public,
            signature,
        } => {
            let (subject, plan) = release(cli, spec, snapshot, *run)?;
            let key = signing::read_public(public)?;
            DetachedSignature::read(signature)?.verify(&subject, &key)?;
            json!({"schema":1,"verified":true,"statement":subject,"plan":plan.id,"public_key_id":signing::fingerprint(&key)})
        }
        SignatureCommand::VerifySnapshot {
            snapshot,
            public,
            signature,
        } => {
            let subject = project_snapshot(cli, snapshot)?;
            let key = signing::read_public(public)?;
            DetachedSignature::read(signature)?.verify(&subject, &key)?;
            json!({"schema":1,"verified":true,"statement":subject,"public_key_id":signing::fingerprint(&key)})
        }
    };
    let mut out = io::stdout().lock();
    if cli.json {
        writeln!(out, "{result}")
    } else {
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&result).map_err(io::Error::other)?
        )
    }
}
fn commit(cli: &crate::Cli, revision: &Revision) -> io::Result<Statement> {
    let repo = crate::repository_at(cli)?;
    let picked = repo.inspect_revision(revision)?;
    Ok(Statement::new(
        SubjectKind::Commit,
        repo.info().id,
        picked.id,
    ))
}
fn project_snapshot(cli: &crate::Cli, selector: &SnapshotSelector) -> io::Result<Statement> {
    let at = cli
        .at
        .clone()
        .map(Ok)
        .unwrap_or_else(std::env::current_dir)?;
    let project = crate::cli_project::project_at(&at)?;
    let picked = project.resolve_snapshot(selector)?;
    Ok(Statement::new(
        SubjectKind::ProjectSnapshot,
        project.info().id,
        picked.id,
    ))
}

fn output(
    cli: &crate::Cli,
    is_project: bool,
    run: uuid::Uuid,
    task: &str,
) -> io::Result<(Statement, signing::RunOutputEvidence)> {
    use crate::cli_pipeline::Source;
    let source = Source::context(cli, is_project)?;
    let scope = match &source {
        Source::Native(repo) => repo.info().id,
        Source::Project(project) => project.info().id,
    };
    ravel::run_store::RunStore::open(&source.metadata(), false)?.output_statement(scope, run, task)
}

fn deployment(
    cli: &crate::Cli,
    is_project: bool,
    backend: bool,
    name: &str,
    generation: uuid::Uuid,
) -> io::Result<(Statement, signing::DeploymentEvidence)> {
    use crate::cli_pipeline::Source;
    let context = Source::context(cli, is_project)?;
    if backend {
        #[cfg(feature = "backend")]
        {
            let scope = match &context {
                Source::Native(repo) => repo.info().id,
                Source::Project(project) => project.info().id,
            };
            return ravel::run_store::RunStore::open(&context.metadata(), false)?
                .backend_statement(scope, name, generation);
        }
        #[cfg(not(feature = "backend"))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this build does not support backend evidence",
        ));
    }
    match context {
        Source::Native(repo) => {
            ravel::run_store::RunStore::open(&repo.info().root.join(".ravel"), false)?
                .deployment_statement(repo.info().id, name, generation)
        }
        Source::Project(project) => project.rollout_statement(name, generation),
    }
}

fn release(
    cli: &crate::Cli,
    spec_path: &std::path::Path,
    snapshot: &SnapshotSelector,
    run: uuid::Uuid,
) -> io::Result<(Statement, ravel::project_release::ReleasePlan)> {
    let at = cli
        .at
        .clone()
        .map(Ok)
        .unwrap_or_else(std::env::current_dir)?;
    let project = crate::cli_project::project_at(&at)?;
    let bytes = ravel::io::read_bounded(std::fs::File::open(spec_path)?, 64 << 10)?;
    let source = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let spec = ravel::project_release::ReleaseSpec::parse(source)?;
    project.release_statement(snapshot, run, &spec)
}
