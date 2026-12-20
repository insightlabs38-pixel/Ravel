//! Detached signatures over exact typed Ravel statements.
//! Signing and strict verification use the established ed25519-dalek API.
use crate::{
    io::{publish_new, read_bounded},
    object::ObjectId,
};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    path::Path,
};
use uuid::Uuid;
#[cfg(unix)]
use zeroize::Zeroizing;

mod output_capsule;
mod trust;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use output_capsule::restore_output_capsule;
#[cfg(unix)]
pub(crate) use output_capsule::{ActionDonors, CapsuleEvidence};
pub use output_capsule::{CapsuleTrust, OutputCapsule, OutputSelection, verify_output_capsule};
pub use trust::TrustPolicy;

const DOMAIN: &[u8] = b"RAVEL\0DETACHED-STATEMENT\0ED25519\0v1\0";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    Commit,
    RepositoryTag,
    ProjectSnapshot,
    RunOutput,
    IsolatedCacheAction,
    ProjectRelease,
    DeploymentGeneration,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Statement {
    pub schema: u8,
    pub kind: SubjectKind,
    pub scope: Uuid,
    pub object: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetachedSignature {
    pub statement: Statement,
    pub public_key_id: String,
    pub signature: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunOutputEvidence {
    pub run: Uuid,
    pub task: String,
    pub attempt: u32,
    pub history: String,
    pub content: String,
    pub pipeline: String,
    pub config: String,
    pub full_coverage: bool,
    pub artifact: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_of: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projected_inputs: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TagEvidence {
    pub name: String,
    pub id: String,
    pub target: String,
    pub annotated: bool,
}

impl crate::repository::Repository {
    pub fn tag_statement(
        &self,
        name: &crate::tags::TagName,
    ) -> io::Result<(Statement, TagEvidence)> {
        let db = crate::repository::database(&self.info().root.join(".ravel"), false)?;
        let tag = crate::tags::read_tag(self, &db, name)?;
        self.verify_commit_closure(tag.commit_target()?)?;
        let evidence = TagEvidence {
            name: tag.name.as_str().to_owned(),
            id: tag.id.to_string(),
            target: tag.target.to_string(),
            annotated: tag.annotation.is_some(),
        };
        let mut hash = blake3::Hasher::new();
        hash.update(b"RAVEL\0EXACT-REPOSITORY-TAG\0v1\0");
        hash.update(&serde_json::to_vec(&evidence).map_err(io::Error::other)?);
        Ok((
            Statement::new(
                SubjectKind::RepositoryTag,
                self.info().id,
                ObjectId(*hash.finalize().as_bytes()),
            ),
            evidence,
        ))
    }
}

/// Exact deployment history, not a statement about current traffic or health.
#[derive(Debug, Serialize)]
#[serde(tag = "profile", rename_all = "snake_case")]
pub enum DeploymentEvidence {
    Static {
        deployment: String,
        port: u16,
        generation: Uuid,
        previous: Option<Uuid>,
        output: RunOutputEvidence,
    },
    #[cfg(feature = "backend")]
    Backend {
        backend: Uuid,
        name: String,
        port: u16,
        generation: Uuid,
        runtime: String,
        output: RunOutputEvidence,
    },
    Project {
        rollout: String,
        port: u16,
        backend: bool,
        generation: Uuid,
        previous: Option<Uuid>,
        release: String,
        evidence: crate::project_release::ReleaseEvidence,
    },
}

impl DeploymentEvidence {
    fn statement(&self, scope: Uuid) -> io::Result<Statement> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"RAVEL\0EXACT-DEPLOYMENT-GENERATION\0v1\0");
        hash.update(&serde_json::to_vec(self).map_err(io::Error::other)?);
        Ok(Statement::new(
            SubjectKind::DeploymentGeneration,
            scope,
            ObjectId(*hash.finalize().as_bytes()),
        ))
    }
}

/// Proof that a locally reconstructed release was signed by the caller's chosen key.
pub struct VerifiedRelease(pub(crate) crate::project_release::ReleasePlan);

impl crate::project::Project {
    pub fn rollout_statement(
        &self,
        name: &str,
        id: Uuid,
    ) -> io::Result<(Statement, DeploymentEvidence)> {
        let (rollout, selected, release) = self.rollout_generation_evidence(name, id)?;
        let expected_snapshot = release.snapshot.parse().map_err(io::Error::other)?;
        let spec = release.reconstruct_spec()?;
        let verified = self.release_plan_with_payload_budget(
            &crate::snapshots::SnapshotSelector::Id(expected_snapshot),
            release.run,
            &spec,
            rollout.spool_budget,
        )?;
        if verified.id != selected.release || release.identity()? != selected.release {
            return Err(invalid(
                "Project deployment generation disagrees with verified release evidence",
            ));
        }
        let evidence = DeploymentEvidence::Project {
            rollout: rollout.name,
            port: rollout.port,
            backend: rollout.backend,
            generation: selected.id,
            previous: selected.previous,
            release: selected.release,
            evidence: verified.evidence,
        };
        Ok((evidence.statement(self.info().id)?, evidence))
    }

    pub fn release_statement(
        &self,
        snapshot: &crate::snapshots::SnapshotSelector,
        run: Uuid,
        spec: &crate::project_release::ReleaseSpec,
    ) -> io::Result<(Statement, crate::project_release::ReleasePlan)> {
        let plan = self.release_plan(snapshot, run, spec)?;
        let identity = plan.id.parse().map_err(io::Error::other)?;
        Ok((
            Statement::new(SubjectKind::ProjectRelease, self.info().id, identity),
            plan,
        ))
    }
    pub fn verify_policy_release(
        &self,
        snapshot: &crate::snapshots::SnapshotSelector,
        run: Uuid,
        spec: &crate::project_release::ReleaseSpec,
        envelope: &DetachedSignature,
        policy: &TrustPolicy,
    ) -> io::Result<VerifiedRelease> {
        let (statement, plan) = self.release_statement(snapshot, run, spec)?;
        policy.verify(envelope, &statement)?;
        Ok(VerifiedRelease(plan))
    }

    pub fn verify_signed_release(
        &self,
        snapshot: &crate::snapshots::SnapshotSelector,
        run: Uuid,
        spec: &crate::project_release::ReleaseSpec,
        envelope: &DetachedSignature,
        trusted: &VerifyingKey,
    ) -> io::Result<VerifiedRelease> {
        let (statement, plan) = self.release_statement(snapshot, run, spec)?;
        envelope.verify(&statement, trusted)?;
        Ok(VerifiedRelease(plan))
    }
}

impl crate::run_store::RunStore {
    pub fn deployment_statement(
        &self,
        scope: Uuid,
        name: &str,
        id: Uuid,
    ) -> io::Result<(Statement, DeploymentEvidence)> {
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(crate::repository::sql_error)?;
        let deployment = crate::deployment::read(&tx, name)?;
        let selected = crate::deployment::generation(&tx, &deployment.name, id)?;
        if let Some(previous) = selected.previous {
            crate::deployment::generation(&tx, &deployment.name, previous)?;
        }
        tx.commit().map_err(crate::repository::sql_error)?;
        let (_, output) = self.output_statement(scope, selected.run, &selected.task)?;
        if !output.full_coverage || output.artifact != selected.artifact {
            return Err(invalid(
                "deployment generation disagrees with its exact full Run output",
            ));
        }
        let evidence = DeploymentEvidence::Static {
            deployment: deployment.name,
            port: deployment.port,
            generation: selected.id,
            previous: selected.previous,
            output,
        };
        Ok((evidence.statement(scope)?, evidence))
    }

    /// Verify frozen runtime configuration and the full Run providing its artifact.
    #[cfg(feature = "backend")]
    pub fn backend_statement(
        &self,
        scope: Uuid,
        name: &str,
        id: Uuid,
    ) -> io::Result<(Statement, DeploymentEvidence)> {
        let backend = self.backend(name)?;
        let generation = self.backend_generation(id, backend.id)?;
        let (_, output) = self.output_statement(scope, generation.run, &generation.task)?;
        if !output.full_coverage
            || output.artifact != generation.artifact
            || output.history != generation.source
        {
            return Err(invalid(
                "backend generation disagrees with its exact full Run output",
            ));
        }
        let evidence = DeploymentEvidence::Backend {
            backend: backend.id,
            name: backend.name,
            port: backend.public_port,
            generation: generation.id,
            runtime: generation.runtime,
            output,
        };
        Ok((evidence.statement(scope)?, evidence))
    }

    pub fn output_statement(
        &self,
        scope: Uuid,
        run: Uuid,
        task: &str,
    ) -> io::Result<(Statement, RunOutputEvidence)> {
        let (statement, evidence, _) = self.output_parts(scope, run, task)?;
        self.verify_artifact(evidence.artifact.parse().map_err(io::Error::other)?)?;
        Ok((statement, evidence))
    }

    fn output_parts(
        &self,
        scope: Uuid,
        run: Uuid,
        task: &str,
    ) -> io::Result<(Statement, RunOutputEvidence, crate::artifacts::Artifact)> {
        let selected = self.receipt(run)?;
        if selected.state != "succeeded" {
            return Err(invalid("output evidence requires a successful Run"));
        }
        let mut matched: Vec<_> = self
            .run_artifacts(run)?
            .into_iter()
            .filter(|(name, _)| name == task)
            .collect();
        let attempts: Vec<_> = selected
            .attempts
            .iter()
            .filter(|row| row.task == task && row.state == "succeeded")
            .collect();
        if matched.len() != 1 || attempts.len() != 1 {
            return Err(invalid(
                "output evidence requires one unambiguous successful task attempt and artifact",
            ));
        }
        let (_, artifact) = matched.pop().expect("one artifact checked");
        let evidence = RunOutputEvidence {
            run,
            task: task.into(),
            attempt: attempts[0].attempt,
            history: selected.history,
            content: selected.content,
            pipeline: selected.pipeline,
            config: selected.config,
            full_coverage: selected.full_coverage,
            artifact: artifact.id.clone(),
            cache_of: selected.cache_of,
            projected_inputs: selected.projected_inputs,
        };
        Ok((evidence.statement(scope)?, evidence, artifact))
    }
}

impl RunOutputEvidence {
    fn statement(&self, scope: Uuid) -> io::Result<Statement> {
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        let mut h = blake3::Hasher::new();
        h.update(b"RAVEL\0EXACT-RUN-OUTPUT\0v1\0");
        h.update(&bytes);
        Ok(Statement::new(
            SubjectKind::RunOutput,
            scope,
            ObjectId(*h.finalize().as_bytes()),
        ))
    }
}

impl Statement {
    pub fn new(kind: SubjectKind, scope: Uuid, object: ObjectId) -> Self {
        Self {
            schema: 1,
            kind,
            scope,
            object: object.to_string(),
        }
    }
    fn message(&self) -> io::Result<Vec<u8>> {
        if self.schema != 1 || self.scope.is_nil() || self.object.parse::<ObjectId>().is_err() {
            return Err(invalid("invalid detached statement identity"));
        }
        let mut payload = DOMAIN.to_vec();
        payload.extend_from_slice(&serde_json::to_vec(self).map_err(io::Error::other)?);
        Ok(payload)
    }
}
impl DetachedSignature {
    pub fn read(path: &Path) -> io::Result<Self> {
        let bytes = read_public_file(path, 4096)?;
        let envelope: Self = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        envelope.statement.message()?;
        decode::<32>(&envelope.public_key_id)?;
        decode::<64>(&envelope.signature)?;
        Ok(envelope)
    }
    pub fn write(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        publish_new(path, &bytes)
    }
    pub fn verify(&self, expected: &Statement, trusted: &VerifyingKey) -> io::Result<()> {
        if &self.statement != expected {
            return Err(invalid(
                "signature does not name the expected object and repository or Project scope",
            ));
        }
        if self.public_key_id != fingerprint(trusted) {
            return Err(invalid(
                "signature does not name the explicitly supplied public key",
            ));
        }
        let signature = Signature::from_bytes(&decode::<64>(&self.signature)?);
        trusted
            .verify_strict(&expected.message()?, &signature)
            .map_err(|_| invalid("detached signature verification failed"))
    }
}

pub fn fingerprint(key: &VerifyingKey) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"RAVEL\0ED25519-PUBLIC-KEY\0v1\0");
    h.update(key.as_bytes());
    h.finalize().to_hex().to_string()
}
pub fn read_public(path: &Path) -> io::Result<VerifyingKey> {
    let bytes = read_public_file(path, 65)?;
    let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    VerifyingKey::from_bytes(&decode::<32>(text)?)
        .map_err(|_| invalid("invalid Ed25519 public key"))
}
pub fn sign(key: &SigningKey, statement: Statement) -> io::Result<DetachedSignature> {
    let signature = key.sign(&statement.message()?);
    Ok(DetachedSignature {
        statement,
        public_key_id: fingerprint(&key.verifying_key()),
        signature: encode(&signature.to_bytes()),
    })
}

#[cfg(unix)]
pub fn read_private(path: &Path) -> io::Result<SigningKey> {
    use std::{
        io::Read,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o077 != 0
        || meta.len() != 32
    {
        return Err(invalid(
            "private key must be an owner-only regular 32-byte Ed25519 seed file",
        ));
    }
    let mut seed = Zeroizing::new([0; 32]);
    file.read_exact(&mut *seed)?;
    let mut extra = Zeroizing::new([0; 1]);
    if file.read(&mut *extra)? != 0 {
        return Err(invalid("private key contains trailing bytes"));
    }
    Ok(SigningKey::from_bytes(&seed))
}
#[cfg(not(unix))]
pub fn read_private(_path: &Path) -> io::Result<SigningKey> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "owner-only private key file support requires Unix",
    ))
}
pub fn export_public(private: &Path, public: &Path) -> io::Result<String> {
    let key = read_private(private)?.verifying_key();
    write_public(public, &key)?;
    Ok(fingerprint(&key))
}
#[cfg(unix)]
pub fn generate(private: &Path, public: &Path) -> io::Result<String> {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    if private == public {
        return Err(invalid("private and public key files must be separate"));
    }
    for target in [private, public] {
        match fs::symlink_metadata(target) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "key destination already exists",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    let parent = private
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let seed = SigningKey::generate(&mut rand_core::OsRng);
    let mut staging = tempfile::NamedTempFile::new_in(parent)?;
    staging
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    let raw = Zeroizing::new(seed.to_bytes());
    staging.write_all(&*raw)?;
    staging.as_file().sync_all()?;
    staging.persist_noclobber(private).map_err(|e| e.error)?;
    File::open(parent)?.sync_all()?;
    let verifying = seed.verifying_key();
    write_public(public, &verifying)?;
    Ok(fingerprint(&verifying))
}
#[cfg(not(unix))]
pub fn generate(_private: &Path, _public: &Path) -> io::Result<String> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "owner-only private key generation requires Unix",
    ))
}
fn write_public(path: &Path, key: &VerifyingKey) -> io::Result<()> {
    let mut text = encode(key.as_bytes());
    text.push('\n');
    publish_new(path, text.as_bytes())
}
fn read_public_file(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid(
            "signature and public key inputs must be ordinary files",
        ));
    }
    read_bounded(File::open(path)?, limit)
}
fn encode(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        result.push(HEX[(b >> 4) as usize] as char);
        result.push(HEX[(b & 15) as usize] as char);
    }
    result
}
fn decode<const N: usize>(text: &str) -> io::Result<[u8; N]> {
    if text.len() != 2 * N {
        return Err(invalid("incorrect hexadecimal key or signature length"));
    }
    fn digit(b: u8) -> io::Result<u8> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            _ => Err(invalid("key and signature require lowercase hexadecimal")),
        }
    }
    let mut out = [0; N];
    for (dst, pair) in out.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        *dst = (digit(pair[0])? << 4) | digit(pair[1])?;
    }
    Ok(out)
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
