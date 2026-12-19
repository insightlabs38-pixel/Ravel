//! Independently verifiable, bounded Run output packages. Never extracts files.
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
}

#[derive(Debug, Serialize)]
pub struct OutputCapsule {
    pub statement: Statement,
    pub signer: String,
    pub evidence: super::RunOutputEvidence,
    pub files: usize,
    pub bytes: u64,
}

impl Header {
    fn receipt(self) -> OutputCapsule {
        OutputCapsule {
            statement: self.signature.statement,
            signer: self.signature.public_key_id,
            evidence: self.evidence,
            files: self.artifact.entries.len(),
            bytes: self.artifact.entries.iter().map(|entry| entry.bytes).sum(),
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
        };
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
    selection.check()?;
    let mut input = BufReader::new(crate::io::open_regular_nofollow(input)?);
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
    match trust {
        CapsuleTrust::Key(key) => header.signature.verify(&expected, key)?,
        CapsuleTrust::Policy(policy) => policy.verify(&header.signature, &expected)?,
    }
    let mut buffer = vec![0u8; 64 << 10];
    for entry in &header.artifact.entries {
        let expected: ObjectId = entry.blob.parse().map_err(io::Error::other)?;
        let mut remaining = entry.bytes;
        let mut observed = blob_hasher(remaining);
        while remaining != 0 {
            let n = remaining.min(buffer.len() as u64) as usize;
            input.read_exact(&mut buffer[..n])?;
            observed.update(&buffer[..n]);
            remaining -= n as u64;
        }
        if observed.finalize().as_bytes() != &expected.0 {
            return Err(invalid(
                "signed output capsule payload differs from the signed manifest",
            ));
        }
    }
    if input.read(&mut [0])? != 0 {
        return Err(invalid("signed output capsule contains trailing bytes"));
    }
    Ok(header.receipt())
}
