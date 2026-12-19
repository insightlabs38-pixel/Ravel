//! Explicit local trust policy for standard detached Ravel signatures.
use super::{
    DetachedSignature, Statement, SubjectKind, decode, fingerprint, invalid, read_public_file,
};
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    io,
    path::Path,
};
use uuid::Uuid;

const MAX_KEYS: usize = 128;
const MAX_SCOPES_PER_KEY: usize = 128;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    schema: u8,
    keys: Vec<KeyDefinition>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyDefinition {
    public: String,
    #[serde(default)]
    revoked: bool,
    #[serde(default)]
    scopes: Vec<Uuid>,
    #[serde(default)]
    kinds: Vec<SubjectKind>,
}

struct Rule {
    key: VerifyingKey,
    revoked: bool,
    scopes: BTreeSet<Uuid>,
    kinds: HashSet<SubjectKind>,
}

/// A caller-selected, local allowlist. It never discovers network keys or
/// installs permanent trust by itself.
pub struct TrustPolicy {
    rules: BTreeMap<String, Rule>,
}

impl TrustPolicy {
    pub fn read(path: &Path) -> io::Result<Self> {
        let bytes = read_public_file(path, 64 << 10)?;
        let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
        let definition: Definition = toml::from_str(text).map_err(io::Error::other)?;
        if definition.schema != 1 || !(1..=MAX_KEYS).contains(&definition.keys.len()) {
            return Err(invalid("trust policy needs schema 1 and 1–128 keys"));
        }
        let mut rules = BTreeMap::new();
        for row in definition.keys {
            let key = VerifyingKey::from_bytes(&decode::<32>(&row.public)?)
                .map_err(|_| invalid("invalid Ed25519 trust policy public key"))?;
            if key.is_weak() {
                return Err(invalid("trust policy public key has insufficient order"));
            }
            if row.scopes.len() > MAX_SCOPES_PER_KEY
                || (!row.revoked && (row.scopes.is_empty() || row.kinds.is_empty()))
                || row.scopes.iter().any(Uuid::is_nil)
            {
                return Err(invalid(
                    "an active trust rule needs exact nonempty scope and statement-type lists",
                ));
            }
            let scopes: BTreeSet<_> = row.scopes.iter().copied().collect();
            let kinds: HashSet<_> = row.kinds.iter().copied().collect();
            if scopes.len() != row.scopes.len() || kinds.len() != row.kinds.len() {
                return Err(invalid("trust rule repeats a scope or statement type"));
            }
            let id = fingerprint(&key);
            if rules
                .insert(
                    id,
                    Rule {
                        key,
                        revoked: row.revoked,
                        scopes,
                        kinds,
                    },
                )
                .is_some()
            {
                return Err(invalid(
                    "a public key appears more than once in the trust policy",
                ));
            }
        }
        Ok(Self { rules })
    }

    pub fn verify(&self, envelope: &DetachedSignature, expected: &Statement) -> io::Result<()> {
        let rule = self
            .rules
            .get(&envelope.public_key_id)
            .ok_or_else(|| refused("signature key is unknown to the selected trust policy"))?;
        if rule.revoked {
            return Err(refused(
                "signature key is revoked by the selected trust policy",
            ));
        }
        if !rule.scopes.contains(&expected.scope) || !rule.kinds.contains(&expected.kind) {
            return Err(refused(
                "signature key is not authorized for this scope and statement type",
            ));
        }
        envelope.verify(expected, &rule.key)
    }
}

fn refused(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
