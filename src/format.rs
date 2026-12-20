//! Explicit little-endian payload codecs for the initial immutable VCS objects.
use crate::object::{ObjectId, object_hasher};
use std::{collections::HashSet, fmt};

const LIMIT: usize = 64 << 20;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
pub enum Kind {
    Blob = 1,
    Tree = 2,
    Commit = 3,
    Tag = 4,
}

impl TryFrom<u8> for Kind {
    type Error = FormatError;
    fn try_from(tag: u8) -> Result<Self> {
        match tag {
            1 => Ok(Self::Blob),
            2 => Ok(Self::Tree),
            3 => Ok(Self::Commit),
            4 => Ok(Self::Tag),
            _ => Err(FormatError("unknown object type")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Mode {
    File = 1,
    Executable = 2,
    Directory = 3,
    Symlink = 4,
    /// An exact commit pointer in an independent Git repository.
    /// The native Blob stores a 20- or 32-byte Git object name.
    Gitlink = 5,
}

impl TryFrom<u8> for Mode {
    type Error = FormatError;
    fn try_from(tag: u8) -> Result<Self> {
        match tag {
            1 => Ok(Self::File),
            2 => Ok(Self::Executable),
            3 => Ok(Self::Directory),
            4 => Ok(Self::Symlink),
            5 => Ok(Self::Gitlink),
            _ => Err(FormatError("unknown tree entry mode")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatError(pub &'static str);

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for FormatError {}

type Result<T> = std::result::Result<T, FormatError>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreeEntry {
    pub name: Vec<u8>,
    pub mode: Mode,
    pub child: ObjectId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Identity {
    pub name: Vec<u8>,
    pub email: Vec<u8>,
    pub seconds: i64,
    pub offset_minutes: i16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Commit {
    pub root: ObjectId,
    pub parents: Vec<ObjectId>,
    pub author: Identity,
    pub committer: Identity,
    pub message: Vec<u8>,
    /// Optional opaque Git interoperability metadata. Not a native trust decision.
    pub git_witness: Option<Box<GitCommitWitness>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitCommitWitness {
    /// Exact original Git object name, 20 bytes for SHA-1 or 32 for SHA-256.
    pub source_id: Vec<u8>,
    pub headers: Vec<GitCommitHeader>,
    /// Original Git message encoding label. Message bytes are never rewritten.
    pub encoding: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitCommitHeader {
    Signature {
        sha256: bool,
        body: Vec<u8>,
    },
    /// An embedded annotated Git tag bound to an ordered native parent.
    MergeTag {
        parent_index: u32,
        body: Vec<u8>,
    },
}

impl GitCommitHeader {
    pub(crate) fn wire_name(&self) -> &'static str {
        match self {
            Self::Signature { sha256: false, .. } => "gpgsig",
            Self::Signature { sha256: true, .. } => "gpgsig-sha256",
            Self::MergeTag { .. } => "mergetag",
        }
    }

    pub(crate) fn body(&self) -> &[u8] {
        match self {
            Self::Signature { body, .. } | Self::MergeTag { body, .. } => body,
        }
    }
}

const GIT_WITNESS: &[u8] = b"RGIT\x01";
const GIT_WITNESS_ENCODING: &[u8] = b"RGIT\x02";
const GIT_WITNESS_MERGE: &[u8] = b"RGIT\x03";
pub(crate) const GIT_WITNESS_LIMIT: usize = 64 << 10;
const GIT_ENCODING_LIMIT: usize = 128;

pub struct SourceMergeTag {
    pub name: Vec<u8>,
    pub git_target: String,
    pub native_parent: ObjectId,
    /// One-based position in the merge's ordered parent list.
    pub parent_number: usize,
}

impl Commit {
    pub fn source_message_encoding(&self) -> Option<&str> {
        self.git_witness
            .as_ref()
            .and_then(|w| w.encoding.as_deref())
            .and_then(|label| std::str::from_utf8(label).ok())
    }

    /// Exact source annotations bound to committed native ancestry. This does
    /// not create native tag refs or validate the embedded signatures.
    pub fn source_merge_tags(&self) -> Result<Vec<SourceMergeTag>> {
        let Some(witness) = &self.git_witness else {
            return Ok(Vec::new());
        };
        let algorithm = match witness.source_id.len() {
            20 => gix::hash::Kind::Sha1,
            32 => gix::hash::Kind::Sha256,
            _ => return Err(FormatError("invalid Git commit witness source identity")),
        };
        witness
            .headers
            .iter()
            .filter_map(|header| match header {
                GitCommitHeader::MergeTag { parent_index, body } => Some((*parent_index, body)),
                _ => None,
            })
            .map(|(index, body)| {
                let tag = decode_git_merge_tag(body, algorithm)?;
                let native_parent = *self
                    .parents
                    .get(index as usize)
                    .ok_or(FormatError("Git merge tag does not name a native parent"))?;
                Ok(SourceMergeTag {
                    name: tag.name.to_vec(),
                    git_target: tag.target().to_string(),
                    native_parent,
                    parent_number: index as usize + 1,
                })
            })
            .collect()
    }

    /// A display hint, not conversion of the retained original message.
    pub fn display_message(&self) -> std::borrow::Cow<'_, str> {
        match self.source_message_encoding() {
            Some(label)
                if ["ISO-8859-1", "ISO8859-1", "latin1", "latin-1"]
                    .iter()
                    .any(|candidate| label.eq_ignore_ascii_case(candidate)) =>
            {
                if self.message.is_ascii() {
                    String::from_utf8_lossy(&self.message)
                } else {
                    self.message
                        .iter()
                        .map(|&byte| char::from(byte))
                        .collect::<String>()
                        .into()
                }
            }
            _ => String::from_utf8_lossy(&self.message),
        }
    }
}

impl GitCommitWitness {
    fn has_merge_tags(&self) -> bool {
        self.headers
            .iter()
            .any(|header| matches!(header, GitCommitHeader::MergeTag { .. }))
    }

    fn validate(&self, parents: usize) -> Result<()> {
        if !matches!(self.source_id.len(), 20 | 32)
            || self.headers.len() > u8::MAX as usize
            || (self.headers.is_empty() && self.encoding.is_none())
        {
            return Err(FormatError("invalid Git commit witness shape"));
        }
        if let Some(label) = &self.encoding {
            if !(1..=GIT_ENCODING_LIMIT).contains(&label.len())
                || !label[0].is_ascii_alphanumeric()
                || !label
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:+".contains(b))
            {
                return Err(FormatError("invalid Git message encoding label"));
            }
        }
        let mut seen = [false; 2];
        let mut remaining = GIT_WITNESS_LIMIT;
        for header in &self.headers {
            let body = header.body();
            if body.is_empty() || body.contains(&0) {
                return Err(FormatError("malformed Git witness header"));
            }
            remaining = remaining
                .checked_sub(body.len())
                .ok_or(FormatError("Git commit witness exceeds its byte limit"))?;
            match header {
                GitCommitHeader::Signature { sha256, .. } => {
                    let index = usize::from(*sha256);
                    if std::mem::replace(&mut seen[index], true) {
                        return Err(FormatError("duplicate Git signature header"));
                    }
                }
                GitCommitHeader::MergeTag { parent_index, .. } => {
                    if parents < 2 || *parent_index as usize >= parents {
                        return Err(FormatError(
                            "Git merge tag does not name an ordered merge parent",
                        ));
                    }
                    let algorithm = if self.source_id.len() == 20 {
                        gix::hash::Kind::Sha1
                    } else {
                        gix::hash::Kind::Sha256
                    };
                    decode_git_merge_tag(body, algorithm)?;
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn decode_git_merge_tag(
    bytes: &[u8],
    algorithm: gix::hash::Kind,
) -> Result<gix::objs::TagRef<'_>> {
    let tag = gix::objs::TagRef::from_bytes(bytes, algorithm)
        .map_err(|_| FormatError("invalid embedded Git merge tag"))?;
    if tag.target_kind != gix::objs::Kind::Commit || tag.name.is_empty() || tag.tagger.is_none() {
        return Err(FormatError(
            "embedded Git merge tag does not describe a tagged Commit",
        ));
    }
    if tag.target().is_null() {
        return Err(FormatError("embedded Git merge tag has a null Commit"));
    }
    Ok(tag)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tag {
    pub target_kind: Kind,
    pub target: ObjectId,
    pub name: Vec<u8>,
    pub tagger: Identity,
    pub message: Vec<u8>,
    /// Detached from the human-visible text, but retained for exact Git export.
    pub git_signature: Option<Box<GitTagSignature>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitTagSignature {
    pub source_id: Vec<u8>,
    pub armor: Vec<u8>,
}

const GIT_TAG_SIGNATURE: &[u8] = b"RGTG\x01";
const GIT_TAG_ARMOR: &[(&[u8], &[u8])] = &[
    (
        b"-----BEGIN PGP SIGNATURE-----",
        b"-----END PGP SIGNATURE-----",
    ),
    (b"-----BEGIN PGP MESSAGE-----", b"-----END PGP MESSAGE-----"),
    (
        b"-----BEGIN SSH SIGNATURE-----",
        b"-----END SSH SIGNATURE-----",
    ),
    (
        b"-----BEGIN SIGNED MESSAGE-----",
        b"-----END SIGNED MESSAGE-----",
    ),
];

/// Git signature markers occur at the start of a payload line.
pub(crate) fn git_tag_signature_offset(message: &[u8]) -> Option<usize> {
    let mut offset = 0;
    for line in message.split(|byte| *byte == b'\n') {
        if GIT_TAG_ARMOR.iter().any(|(begin, _)| line == *begin) {
            return Some(offset);
        }
        offset += line.len() + 1;
    }
    None
}

impl GitTagSignature {
    fn validate(&self, message: &[u8]) -> Result<()> {
        if (!message.is_empty() && !message.ends_with(b"\n"))
            || git_tag_signature_offset(message).is_some()
        {
            return Err(FormatError("noncanonical Git tag signature boundary"));
        }
        if !matches!(self.source_id.len(), 20 | 32)
            || self.source_id.iter().all(|&byte| byte == 0)
            || self.armor.len() > GIT_WITNESS_LIMIT
            || self.armor.contains(&0)
        {
            return Err(FormatError("invalid Git tag signature metadata"));
        }
        let bytes = self.armor.strip_suffix(b"\n").unwrap_or(&self.armor);
        let mut lines = bytes.split(|byte| *byte == b'\n');
        let (Some(first), Some(last)) = (lines.next(), lines.next_back()) else {
            return Err(FormatError("invalid Git tag signature armor"));
        };
        if !GIT_TAG_ARMOR
            .iter()
            .any(|&(begin, end)| first == begin && last == end)
            || !lines.any(|line| !line.is_empty())
        {
            return Err(FormatError("invalid Git tag signature armor"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MetadataObject {
    Tree(Vec<TreeEntry>),
    Commit(Commit),
    Tag(Tag),
}

impl MetadataObject {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Tree(_) => Kind::Tree,
            Self::Commit(_) => Kind::Commit,
            Self::Tag(_) => Kind::Tag,
        }
    }

    pub fn canonical(&self) -> Result<Vec<u8>> {
        let mut out = Encoder(Vec::new());
        match self {
            Self::Tree(tree) => {
                out.count(tree.len())?;
                let mut previous: Option<&[u8]> = None;
                for entry in tree {
                    check_name(&entry.name, previous)?;
                    out.bytes(&entry.name)?;
                    out.push(&[entry.mode as u8])?;
                    out.id(entry.child)?;
                    previous = Some(&entry.name);
                }
            }
            Self::Commit(commit) => {
                out.id(commit.root)?;
                out.count(commit.parents.len())?;
                let mut seen = HashSet::new();
                for parent in &commit.parents {
                    if !seen.insert(*parent) {
                        return Err(FormatError("duplicate commit parent"));
                    }
                    out.id(*parent)?;
                }
                out.identity(&commit.author)?;
                out.identity(&commit.committer)?;
                out.bytes(&commit.message)?;
                if let Some(witness) = &commit.git_witness {
                    witness.validate(commit.parents.len())?;
                    let merge = witness.has_merge_tags();
                    out.push(if merge {
                        GIT_WITNESS_MERGE
                    } else if witness.encoding.is_some() {
                        GIT_WITNESS_ENCODING
                    } else {
                        GIT_WITNESS
                    })?;
                    out.push(&[witness.source_id.len() as u8])?;
                    out.push(&witness.source_id)?;
                    out.push(&[witness.headers.len() as u8])?;
                    if merge {
                        out.push(&[u8::from(witness.encoding.is_some())])?;
                    }
                    for header in &witness.headers {
                        match header {
                            GitCommitHeader::Signature { sha256, .. } => {
                                out.push(&[u8::from(*sha256)])?
                            }
                            GitCommitHeader::MergeTag { parent_index, .. } => {
                                out.push(&[2])?;
                                out.push(&parent_index.to_le_bytes())?;
                            }
                        }
                        out.bytes(header.body())?;
                    }
                    if let Some(label) = &witness.encoding {
                        out.bytes(label)?;
                    }
                }
            }
            Self::Tag(tag) => {
                out.push(&[tag.target_kind as u8])?;
                out.id(tag.target)?;
                out.bytes(&tag.name)?;
                out.identity(&tag.tagger)?;
                out.bytes(&tag.message)?;
                if let Some(signature) = &tag.git_signature {
                    signature.validate(&tag.message)?;
                    out.push(GIT_TAG_SIGNATURE)?;
                    out.push(&[signature.source_id.len() as u8])?;
                    out.push(&signature.source_id)?;
                    out.bytes(&signature.armor)?;
                }
            }
        }
        Ok(out.0)
    }

    pub fn id(&self) -> Result<ObjectId> {
        Ok(payload_id(self.kind(), &self.canonical()?))
    }

    pub fn decode(kind: Kind, bytes: &[u8]) -> Result<Self> {
        if bytes.len() > LIMIT {
            return Err(FormatError("metadata payload exceeds the v1 limit"));
        }
        let mut input = Decoder(bytes);
        let object = match kind {
            Kind::Blob => return Err(FormatError("blob bytes do not use the metadata decoder")),
            Kind::Tree => {
                let count = input.count(42)?;
                let mut tree = Vec::<TreeEntry>::with_capacity(count.min(4096));
                for _ in 0..count {
                    let name = input.bytes()?;
                    check_name(name, tree.last().map(|x| x.name.as_slice()))?;
                    let mode = Mode::try_from(input.byte()?)?;
                    tree.push(TreeEntry {
                        name: name.to_owned(),
                        mode,
                        child: input.id()?,
                    });
                }
                Self::Tree(tree)
            }
            Kind::Commit => {
                let root = input.id()?;
                let count = input.count(32)?;
                let mut parents = Vec::with_capacity(count.min(1024));
                let mut seen = HashSet::new();
                for _ in 0..count {
                    let id = input.id()?;
                    if !seen.insert(id) {
                        return Err(FormatError("duplicate commit parent"));
                    }
                    parents.push(id);
                }
                Self::Commit(Commit {
                    root,
                    parents,
                    author: input.identity()?,
                    committer: input.identity()?,
                    message: input.bytes()?.to_owned(),
                    git_witness: if input.0.is_empty() {
                        None
                    } else {
                        Some(Box::new(input.git_witness(count)?))
                    },
                })
            }
            Kind::Tag => {
                let target_kind = Kind::try_from(input.byte()?)?;
                let target = input.id()?;
                let name = input.bytes()?.to_owned();
                let tagger = input.identity()?;
                let message = input.bytes()?.to_owned();
                let git_signature = if input.0.is_empty() {
                    None
                } else {
                    Some(Box::new(input.git_tag_signature(&message)?))
                };
                Self::Tag(Tag {
                    target_kind,
                    target,
                    name,
                    tagger,
                    message,
                    git_signature,
                })
            }
        };
        if !input.0.is_empty() {
            return Err(FormatError("trailing metadata bytes"));
        }
        Ok(object)
    }
}

pub fn payload_id(kind: Kind, payload: &[u8]) -> ObjectId {
    let mut h = object_hasher(kind as u8, payload.len() as u64);
    h.update(payload);
    ObjectId(*h.finalize().as_bytes())
}

fn check_name(name: &[u8], previous: Option<&[u8]>) -> Result<()> {
    if name.is_empty()
        || name.len() > 255
        || name == b"."
        || name == b".."
        || name.contains(&0)
        || name.contains(&b'/')
        || previous.is_some_and(|prior| prior >= name)
    {
        return Err(FormatError("invalid or noncanonical tree entry name"));
    }
    Ok(())
}

struct Encoder(Vec<u8>);

impl Encoder {
    fn push(&mut self, data: &[u8]) -> Result<()> {
        if data.len() > LIMIT - self.0.len() {
            return Err(FormatError("metadata payload exceeds the v1 limit"));
        }
        self.0.extend(data);
        Ok(())
    }

    fn count(&mut self, count: usize) -> Result<()> {
        self.push(
            &u32::try_from(count)
                .map_err(|_| FormatError("too many entries"))?
                .to_le_bytes(),
        )
    }

    fn bytes(&mut self, data: &[u8]) -> Result<()> {
        self.push(&(data.len() as u64).to_le_bytes())?;
        self.push(data)
    }

    fn id(&mut self, id: ObjectId) -> Result<()> {
        self.push(&id.0)
    }

    fn identity(&mut self, who: &Identity) -> Result<()> {
        self.bytes(&who.name)?;
        self.bytes(&who.email)?;
        self.push(&who.seconds.to_le_bytes())?;
        self.push(&who.offset_minutes.to_le_bytes())
    }
}

struct Decoder<'a>(&'a [u8]);

impl<'a> Decoder<'a> {
    fn git_witness(&mut self, parents: usize) -> Result<GitCommitWitness> {
        if self.0.len() > GIT_WITNESS_LIMIT + 9 * u8::MAX as usize + 60 + GIT_ENCODING_LIMIT + 4 {
            return Err(FormatError("invalid Git commit witness extension"));
        }
        let schema = match self.take(GIT_WITNESS.len())? {
            marker if marker == GIT_WITNESS => 1,
            marker if marker == GIT_WITNESS_ENCODING => 2,
            marker if marker == GIT_WITNESS_MERGE => 3,
            _ => return Err(FormatError("invalid Git commit witness extension")),
        };
        let width = usize::from(self.byte()?);
        if !matches!(width, 20 | 32) {
            return Err(FormatError("invalid Git commit witness source identity"));
        }
        let source_id = self.take(width)?.to_owned();
        let count = self.byte()?;
        let has_encoding = if schema == 3 {
            match self.byte()? {
                0 => false,
                1 => true,
                _ => return Err(FormatError("invalid Git commit witness encoding flag")),
            }
        } else {
            schema == 2
        };
        if (schema < 3 && count > 2) || (count == 0 && !has_encoding) {
            return Err(FormatError("invalid Git commit witness header count"));
        }
        let mut headers = Vec::with_capacity(count.into());
        for _ in 0..count {
            headers.push(match self.byte()? {
                id @ (0 | 1) => GitCommitHeader::Signature {
                    sha256: id == 1,
                    body: self.bytes()?.to_owned(),
                },
                2 if schema == 3 => {
                    let mut slot = [0; 4];
                    slot.copy_from_slice(self.take(4)?);
                    GitCommitHeader::MergeTag {
                        parent_index: u32::from_le_bytes(slot),
                        body: self.bytes()?.to_owned(),
                    }
                }
                _ => return Err(FormatError("unknown Git commit witness header")),
            });
        }
        let encoding = if has_encoding {
            Some(self.bytes()?.to_owned())
        } else {
            None
        };
        let witness = GitCommitWitness {
            source_id,
            headers,
            encoding,
        };
        if schema == 3 && !witness.has_merge_tags() {
            return Err(FormatError("Git merge witness has no embedded tag"));
        }
        witness.validate(parents)?;
        Ok(witness)
    }

    fn git_tag_signature(&mut self, message: &[u8]) -> Result<GitTagSignature> {
        if self.0.len() > GIT_WITNESS_LIMIT + 60
            || self.take(GIT_TAG_SIGNATURE.len())? != GIT_TAG_SIGNATURE
        {
            return Err(FormatError("invalid Git tag signature extension"));
        }
        let width = usize::from(self.byte()?);
        if !matches!(width, 20 | 32) {
            return Err(FormatError("invalid Git tag signature source identity"));
        }
        let source_id = self.take(width)?.to_owned();
        let armor = self.bytes()?.to_owned();
        let signature = GitTagSignature { source_id, armor };
        signature.validate(message)?;
        Ok(signature)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let Some((front, rest)) = self.0.split_at_checked(len) else {
            return Err(FormatError("truncated metadata field"));
        };
        self.0 = rest;
        Ok(front)
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?
            .try_into()
            .map_err(|_| FormatError("invalid fixed field length"))
    }

    fn count(&mut self, row_min: usize) -> Result<usize> {
        let n = u32::from_le_bytes(self.fixed()?) as usize;
        if n > self.0.len() / row_min {
            return Err(FormatError("entry count exceeds the payload"));
        }
        Ok(n)
    }

    fn byte(&mut self) -> Result<u8> {
        let [byte] = self.fixed()?;
        Ok(byte)
    }

    fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = usize::try_from(u64::from_le_bytes(self.fixed()?))
            .map_err(|_| FormatError("metadata byte length is too large"))?;
        self.take(len)
    }

    fn id(&mut self) -> Result<ObjectId> {
        Ok(ObjectId(self.fixed()?))
    }

    fn identity(&mut self) -> Result<Identity> {
        Ok(Identity {
            name: self.bytes()?.to_owned(),
            email: self.bytes()?.to_owned(),
            seconds: i64::from_le_bytes(self.fixed()?),
            offset_minutes: i16::from_le_bytes(self.fixed()?),
        })
    }
}
