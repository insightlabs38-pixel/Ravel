//! Independently verifiable bounded Run output packages with optional sealed recovery.
use super::{DetachedSignature, Statement, TrustPolicy, invalid, sign};
use crate::{
    artifacts::Artifact,
    object::{ObjectId, blob_hasher},
    run_store::RunStore,
};
use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};
use uuid::Uuid;

const MAGIC: &[u8] = b"RAVEL-ATTESTED-OUTPUT\x01";
const MAX_HEAD: usize = 1 << 20;

#[derive(Clone, Copy)]
pub struct OutputSelection<'a> {
    pub scope: Uuid,
    pub run: Uuid,
    pub task: &'a str,
}

impl OutputSelection<'_> {
    fn check(self) -> io::Result<()> {
        if self.scope.is_nil()
            || self.run.is_nil()
            || !crate::project_manifest::valid_name(self.task)
        {
            return Err(invalid(
                "capsule selection requires a scope, Run and valid task",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum CapsuleTrust<'a> {
    Key(&'a VerifyingKey),
    Policy(&'a TrustPolicy),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    signature: DetachedSignature,
    evidence: super::RunOutputEvidence,
    artifact: Artifact,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cache_action: Option<CacheCertification>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CacheCertification {
    action: String,
    proof: DetachedSignature,
}

#[derive(Debug, Serialize)]
pub struct OutputCapsule {
    pub statement: Statement,
    pub signer: String,
    pub evidence: super::RunOutputEvidence,
    pub files: usize,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_action: Option<String>,
}

impl Header {
    fn receipt(self) -> OutputCapsule {
        OutputCapsule {
            statement: self.signature.statement,
            signer: self.signature.public_key_id,
            evidence: self.evidence,
            files: self.artifact.entries.len(),
            bytes: self.artifact.entries.iter().map(|entry| entry.bytes).sum(),
            cache_action: self.cache_action.map(|action| action.action),
        }
    }
}

impl RunStore {
    pub fn pack_signed_output(
        &self,
        selection: OutputSelection<'_>,
        key: &SigningKey,
        output: &Path,
    ) -> io::Result<OutputCapsule> {
        selection.check()?;
        let (statement, evidence, artifact) =
            self.output_parts(selection.scope, selection.run, selection.task)?;
        let header = Header {
            signature: sign(key, statement)?,
            evidence,
            artifact,
            cache_action: None,
        };
        self.write_output_capsule(header, output)
    }

    #[cfg(unix)]
    pub fn pack_signed_cache_action(
        &self,
        selection: OutputSelection<'_>,
        key: &SigningKey,
        output: &Path,
    ) -> io::Result<OutputCapsule> {
        selection.check()?;
        let (statement, evidence, artifact) =
            self.output_parts(selection.scope, selection.run, selection.task)?;
        let artifact_id = artifact.id.parse().map_err(io::Error::other)?;
        let action =
            crate::task_cache::fresh_action_id(self, selection.run, selection.task, artifact_id)?;
        let proof = sign(key, cache_statement(selection.scope, action, &evidence)?)?;
        self.write_output_capsule(
            Header {
                signature: sign(key, statement)?,
                evidence,
                artifact,
                cache_action: Some(CacheCertification {
                    action: action.to_string(),
                    proof,
                }),
            },
            output,
        )
    }

    fn write_output_capsule(&self, header: Header, output: &Path) -> io::Result<OutputCapsule> {
        let encoded = serde_json::to_vec(&header).map_err(io::Error::other)?;
        if encoded.len() > MAX_HEAD {
            return Err(invalid(
                "signed output capsule header exceeds its byte limit",
            ));
        }
        let parent = output
            .parent()
            .filter(|v| !v.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut stage = tempfile::NamedTempFile::new_in(parent)?;
        {
            let mut out = BufWriter::new(stage.as_file_mut());
            out.write_all(MAGIC)?;
            out.write_all(&(encoded.len() as u32).to_le_bytes())?;
            out.write_all(&encoded)?;
            let pool = self.output_artifact_pool()?;
            for entry in &header.artifact.entries {
                pool.copy_blob_sized(
                    entry.blob.parse().map_err(io::Error::other)?,
                    entry.bytes,
                    &mut out,
                )?;
            }
            out.flush()?;
        }
        stage.as_file().sync_all()?;
        stage
            .persist_noclobber(output)
            .map_err(|error| error.error)?;
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(header.receipt())
    }
}

pub fn verify_output_capsule(
    input: &Path,
    selection: OutputSelection<'_>,
    trust: CapsuleTrust<'_>,
) -> io::Result<OutputCapsule> {
    let mut input = BufReader::new(crate::io::open_regular_nofollow(input)?);
    let header = verified_header(&mut input, selection, trust)?;
    let mut buffer = vec![0u8; 64 << 10];
    for entry in &header.artifact.entries {
        verified_payload(&mut input, entry, &mut buffer, &mut io::sink())?;
    }
    require_eof(&mut input)?;
    Ok(header.receipt())
}

fn verified_header(
    input: &mut impl Read,
    selection: OutputSelection<'_>,
    trust: CapsuleTrust<'_>,
) -> io::Result<Header> {
    let header = read_capsule_header(input)?;
    check_capsule_header(&header, selection, trust)?;
    Ok(header)
}

fn read_capsule_header(input: &mut impl Read) -> io::Result<Header> {
    let mut magic = [0; MAGIC.len()];
    input.read_exact(&mut magic)?;
    if magic != *MAGIC {
        return Err(invalid("unsupported signed output capsule version"));
    }
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let size = u32::from_le_bytes(size) as usize;
    if !(1..=MAX_HEAD).contains(&size) {
        return Err(invalid("signed output capsule exceeds its header limit"));
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    let header: Header = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if serde_json::to_vec(&header).map_err(io::Error::other)? != bytes {
        return Err(invalid("signed output capsule header is not canonical"));
    }
    Ok(header)
}

fn check_capsule_header(
    header: &Header,
    selection: OutputSelection<'_>,
    trust: CapsuleTrust<'_>,
) -> io::Result<()> {
    selection.check()?;
    header.artifact.validate_manifest()?;
    if header.evidence.artifact != header.artifact.id
        || header.evidence.run != selection.run
        || header.evidence.task != selection.task
    {
        return Err(invalid(
            "capsule evidence does not name the exact requested task output and manifest",
        ));
    }
    for id in [
        &header.evidence.history,
        &header.evidence.content,
        &header.evidence.pipeline,
        &header.evidence.config,
    ] {
        id.parse::<ObjectId>().map_err(io::Error::other)?;
    }
    if let Some(projected) = &header.evidence.projected_inputs {
        projected.parse::<ObjectId>().map_err(io::Error::other)?;
    }
    if header.evidence.attempt == 0 || header.evidence.cache_of.is_some_and(|id| id.is_nil()) {
        return Err(invalid(
            "invalid attempt or producer identity in the signed capsule",
        ));
    }
    let expected = header.evidence.statement(selection.scope)?;
    verify_statement(&header.signature, &expected, trust)?;
    if let Some(action) = &header.cache_action {
        let id: ObjectId = action.action.parse().map_err(io::Error::other)?;
        if action.action != id.to_string()
            || action.proof.public_key_id != header.signature.public_key_id
        {
            return Err(invalid("signed cache action selection or signer differs"));
        }
        verify_statement(
            &action.proof,
            &cache_statement(selection.scope, id, &header.evidence)?,
            trust,
        )?;
    }
    Ok(())
}

fn verify_statement(
    signature: &DetachedSignature,
    expected: &Statement,
    trust: CapsuleTrust<'_>,
) -> io::Result<()> {
    match trust {
        CapsuleTrust::Key(key) => signature.verify(expected, key),
        CapsuleTrust::Policy(policy) => policy.verify(signature, expected),
    }
}

fn cache_statement(
    scope: Uuid,
    action: ObjectId,
    evidence: &super::RunOutputEvidence,
) -> io::Result<Statement> {
    if evidence.attempt != 1
        || evidence.cache_of.is_some()
        || !evidence.full_coverage
        || evidence.projected_inputs.is_some()
    {
        return Err(invalid(
            "portable cache evidence requires an original full isolated Run",
        ));
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"RAVEL\0EXACT-ISOLATED-CACHE-RESULT\0v1\0");
    hash.update(&action.0);
    hash.update(&serde_json::to_vec(evidence).map_err(io::Error::other)?);
    Ok(Statement::new(
        super::SubjectKind::IsolatedCacheAction,
        scope,
        ObjectId(*hash.finalize().as_bytes()),
    ))
}

#[cfg(unix)]
pub(crate) struct ActionDonor {
    pub scope: Uuid,
    pub run: Uuid,
    pub task: String,
    pub action: ObjectId,
    pub artifact: ObjectId,
    pub proof: ObjectId,
    pub signer: String,
    bytes: u64,
    key: VerifyingKey,
    file: std::path::PathBuf,
}

#[cfg(unix)]
impl ActionDonor {
    pub(crate) fn open(file: &Path, key: VerifyingKey, scope: Uuid) -> io::Result<Self> {
        let mut input = BufReader::new(crate::io::open_regular_nofollow(file)?);
        let header = read_capsule_header(&mut input)?;
        let selection = OutputSelection {
            scope,
            run: header.evidence.run,
            task: &header.evidence.task,
        };
        check_capsule_header(&header, selection, CapsuleTrust::Key(&key))?;
        let cert = header
            .cache_action
            .ok_or_else(|| invalid("capsule has no certified isolated action"))?;
        Ok(Self {
            scope: selection.scope,
            run: selection.run,
            task: selection.task.to_owned(),
            action: cert.action.parse().map_err(io::Error::other)?,
            artifact: header.artifact.id.parse().map_err(io::Error::other)?,
            proof: cert
                .proof
                .statement
                .object
                .parse()
                .map_err(io::Error::other)?,
            signer: cert.proof.public_key_id,
            bytes: header
                .artifact
                .entries
                .iter()
                .map(|entry| entry.bytes)
                .sum(),
            key,
            file: file.to_path_buf(),
        })
    }

    pub(crate) fn import(&self, recipient: &RunStore) -> io::Result<Artifact> {
        let scratch = tempfile::tempdir_in(recipient.root())?;
        let temporary = crate::pool::LoosePool::open(scratch.path())?;
        let mut input = BufReader::new(crate::io::open_regular_nofollow(&self.file)?);
        let header = verified_header(
            &mut input,
            OutputSelection {
                scope: self.scope,
                run: self.run,
                task: &self.task,
            },
            CapsuleTrust::Key(&self.key),
        )?;
        let cert = header
            .cache_action
            .ok_or_else(|| invalid("capsule lost its signed action"))?;
        if cert.action.parse::<ObjectId>().ok() != Some(self.action)
            || cert.proof.statement.object.parse::<ObjectId>().ok() != Some(self.proof)
            || header.artifact.id.parse::<ObjectId>().ok() != Some(self.artifact)
        {
            return Err(invalid("cache capsule changed after selection"));
        }
        temporary.populate_provisional(|population| {
            for entry in &header.artifact.entries {
                population.put_blob(
                    (&mut input).take(entry.bytes),
                    entry.bytes,
                    entry.blob.parse().map_err(io::Error::other)?,
                )?;
            }
            require_eof(&mut input)
        })?;
        recipient.import_cache_artifact_from_pool(&temporary, &header.artifact)?;
        Ok(header.artifact)
    }
}

#[cfg(unix)]
pub(crate) enum CapsuleEvidence<'a> {
    Missing,
    Ambiguous,
    Exact(&'a ActionDonor),
}

#[cfg(unix)]
type TaskEvidence = std::collections::BTreeMap<ObjectId, Option<ActionDonor>>;

#[cfg(unix)]
pub(crate) struct ActionDonors {
    tasks: std::collections::BTreeMap<String, TaskEvidence>,
}

#[cfg(unix)]
impl ActionDonors {
    pub(crate) fn open(
        paths: &[std::path::PathBuf],
        key: VerifyingKey,
        scope: Uuid,
    ) -> io::Result<Self> {
        const MAX_CAPSULES: usize = 16;
        const MAX_BYTES: u64 = 2 << 30;
        if paths.is_empty() || paths.len() > MAX_CAPSULES {
            return Err(invalid("portable reuse needs between 1 and 16 capsules"));
        }
        let mut set = Self {
            tasks: Default::default(),
        };
        let mut bytes = 0u64;
        for path in paths {
            let donor = ActionDonor::open(path, key, scope)?;
            bytes = bytes
                .checked_add(donor.bytes)
                .filter(|&size| size <= MAX_BYTES)
                .ok_or_else(|| {
                    invalid("selected cache capsules exceed their 2 GiB artifact budget")
                })?;
            set.insert(donor);
        }
        Ok(set)
    }

    fn insert(&mut self, donor: ActionDonor) {
        use std::collections::btree_map::Entry;
        match self
            .tasks
            .entry(donor.task.clone())
            .or_default()
            .entry(donor.action)
        {
            Entry::Vacant(entry) => {
                entry.insert(Some(donor));
            }
            Entry::Occupied(mut entry) => match entry.get() {
                Some(other) if other.artifact != donor.artifact => {
                    entry.insert(None);
                }
                Some(other)
                    if (donor.run, donor.proof, &donor.file)
                        < (other.run, other.proof, &other.file) =>
                {
                    entry.insert(Some(donor));
                }
                _ => (),
            },
        }
    }

    pub(crate) fn evidence(&self, task: &str, action: ObjectId) -> CapsuleEvidence<'_> {
        match self.tasks.get(task).and_then(|items| items.get(&action)) {
            None => CapsuleEvidence::Missing,
            Some(None) => CapsuleEvidence::Ambiguous,
            Some(Some(item)) => CapsuleEvidence::Exact(item),
        }
    }
}

fn verified_payload(
    input: &mut impl Read,
    entry: &crate::artifacts::ArtifactEntry,
    buffer: &mut [u8],
    output: &mut impl Write,
) -> io::Result<()> {
    let expected: ObjectId = entry.blob.parse().map_err(io::Error::other)?;
    let mut remaining = entry.bytes;
    let mut observed = blob_hasher(remaining);
    while remaining != 0 {
        let n = remaining.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..n])?;
        observed.update(&buffer[..n]);
        output.write_all(&buffer[..n])?;
        remaining -= n as u64;
    }
    if observed.finalize().as_bytes() != &expected.0 {
        return Err(invalid(
            "signed output capsule payload differs from the signed manifest",
        ));
    }
    Ok(())
}

fn require_eof(input: &mut impl Read) -> io::Result<()> {
    if input.read(&mut [0])? != 0 {
        return Err(invalid("signed output capsule contains trailing bytes"));
    }
    Ok(())
}

/// Verify a signed capsule and publish only its exact files into a fresh directory.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub fn restore_output_capsule(
    input: &Path,
    selection: OutputSelection<'_>,
    trust: CapsuleTrust<'_>,
    destination: &Path,
) -> io::Result<OutputCapsule> {
    use crate::format::Mode;
    use cap_fs_ext::DirExt;
    use cap_std::{
        ambient_authority,
        fs::{Dir, OpenOptions},
    };
    use std::fs;

    let mut input = BufReader::new(crate::io::open_regular_nofollow(input)?);
    let header = verified_header(&mut input, selection, trust)?;
    if !cfg!(unix)
        && header
            .artifact
            .entries
            .iter()
            .any(|entry| entry.mode == Mode::Executable as u8)
    {
        return Err(invalid(
            "signed capsule has executable files not supported on this platform",
        ));
    }
    let basename = destination
        .file_name()
        .ok_or_else(|| invalid("capsule output requires a new directory name"))?;
    #[cfg(windows)]
    if basename
        .to_str()
        .and_then(|name| name.parse::<crate::path::RepoPath>().ok())
        .is_none()
    {
        return Err(invalid(
            "capsule destination leaf is not portable on Windows",
        ));
    }
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent)?;
    let destination = parent.join(basename);
    match fs::symlink_metadata(&destination) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "capsule destination already exists",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let staging = tempfile::Builder::new()
        .prefix(".ravel-output-")
        .tempdir_in(&parent)?;
    // Keep the TempDir itself in place while moving its child. The private
    // cleanup path never becomes an exposed former destination.
    let ready = staging.path().join("verified");
    fs::create_dir(&ready)?;
    let mut buffer = vec![0u8; 64 << 10];
    {
        let root = Dir::open_ambient_dir(&ready, ambient_authority())?;
        for entry in &header.artifact.entries {
            let (dirs, filename) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
            let mut parent = root.try_clone()?;
            for dir in dirs.split('/').filter(|p| !p.is_empty()) {
                match parent.create_dir(dir) {
                    Ok(()) => {
                        #[cfg(unix)]
                        parent.open(".")?.into_std().sync_all()?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                    Err(error) => return Err(error),
                }
                parent = parent.open_dir_nofollow(dir)?;
            }
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            let mut file = parent.open_with(filename, &options)?.into_std();
            verified_payload(&mut input, entry, &mut buffer, &mut file)?;
            crate::restore::apply_mode(&file, entry.mode.try_into().map_err(io::Error::other)?)?;
            file.sync_all()?;
            drop(file);
            #[cfg(unix)]
            parent.open(".")?.into_std().sync_all()?;
        }
    }
    require_eof(&mut input)?;
    crate::io::move_directory_new(&ready, &destination)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(header.receipt())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::{artifacts::ArtifactEntry, format::Mode, object::blob_id};
    use std::fs;

    #[test]
    fn portable_signed_capsule_restores_without_runtime_store() {
        let t = tempfile::tempdir().unwrap();
        let bytes = [b"exact index".as_slice(), b"".as_slice()];
        let entries: Vec<_> = ["index.txt", "nested/empty"]
            .into_iter()
            .zip(bytes)
            .map(|(path, content)| ArtifactEntry {
                path: path.into(),
                bytes: content.len() as u64,
                mode: Mode::File as u8,
                blob: blob_id(content).to_string(),
            })
            .collect();
        let artifact = Artifact {
            id: crate::artifacts::identity(&entries).unwrap().to_string(),
            entries,
        };
        let scope = Uuid::from_u128(4);
        let run = Uuid::from_u128(5);
        let subject = blob_id(b"fixture identity").to_string();
        let evidence = super::super::RunOutputEvidence {
            run,
            task: "export".into(),
            attempt: 1,
            history: subject.clone(),
            content: subject.clone(),
            pipeline: subject.clone(),
            config: subject,
            full_coverage: true,
            artifact: artifact.id.clone(),
            cache_of: None,
            projected_inputs: None,
        };
        let signing = SigningKey::from_bytes(&[7; 32]);
        let header = Header {
            signature: sign(&signing, evidence.statement(scope).unwrap()).unwrap(),
            evidence,
            artifact,
            cache_action: None,
        };
        let serialized = serde_json::to_vec(&header).unwrap();
        let mut capsule = Vec::from(MAGIC);
        capsule.extend_from_slice(&(serialized.len() as u32).to_le_bytes());
        capsule.extend_from_slice(&serialized);
        for content in bytes {
            capsule.extend_from_slice(content);
        }
        let input = t.path().join("fixture.output");
        fs::write(&input, capsule).unwrap();
        let into = t.path().join("verified Ω");
        let selection = OutputSelection {
            scope,
            run,
            task: "export",
        };
        let key = signing.verifying_key();
        let restored =
            restore_output_capsule(&input, selection, CapsuleTrust::Key(&key), &into).unwrap();
        assert_eq!(restored.files, 2);
        assert_eq!(fs::read(into.join("index.txt")).unwrap(), bytes[0]);
        assert_eq!(fs::read(into.join("nested/empty")).unwrap(), bytes[1]);
        assert!(restore_output_capsule(&input, selection, CapsuleTrust::Key(&key), &into).is_err());
        assert_eq!(fs::read(into.join("index.txt")).unwrap(), bytes[0]);
    }
}
