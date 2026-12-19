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

const DOMAIN: &[u8] = b"RAVEL\0DETACHED-STATEMENT\0ED25519\0v1\0";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    Commit,
    ProjectSnapshot,
    RunOutput,
    ProjectRelease,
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

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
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

/// Proof that a locally reconstructed release was signed by the caller's chosen key.
pub struct VerifiedRelease(pub(crate) crate::project_release::ReleasePlan);

impl crate::project::Project {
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
    pub fn output_statement(
        &self,
        scope: Uuid,
        run: Uuid,
        task: &str,
    ) -> io::Result<(Statement, RunOutputEvidence)> {
        let selected = self.receipt(run)?;
        if selected.state != "succeeded" {
            return Err(invalid("output evidence requires a successful Run"));
        }
        let matched: Vec<_> = self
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
        let id: ObjectId = matched[0].1.id.parse().map_err(io::Error::other)?;
        self.verify_artifact(id)?;
        let evidence = RunOutputEvidence {
            run,
            task: task.into(),
            attempt: attempts[0].attempt,
            history: selected.history,
            content: selected.content,
            pipeline: selected.pipeline,
            config: selected.config,
            full_coverage: selected.full_coverage,
            artifact: id.to_string(),
            cache_of: selected.cache_of,
            projected_inputs: selected.projected_inputs,
        };
        let bytes = serde_json::to_vec(&evidence).map_err(io::Error::other)?;
        let mut h = blake3::Hasher::new();
        h.update(b"RAVEL\0EXACT-RUN-OUTPUT\0v1\0");
        h.update(&bytes);
        Ok((
            Statement::new(
                SubjectKind::RunOutput,
                scope,
                ObjectId(*h.finalize().as_bytes()),
            ),
            evidence,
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
