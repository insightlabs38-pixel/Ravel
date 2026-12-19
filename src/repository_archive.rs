//! Portable archive of an exact repository's named history, not its worktree.
use crate::{
    bundle::{self, HashReader, HashWriter, compact},
    format::{Kind, MetadataObject},
    object::ObjectId,
    refs::BranchName,
    repository::{Repository, database, sql_error},
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    path::Path,
};
use uuid::Uuid;

const MAGIC: &[u8] = b"RAVEL-REPOSITORY-REFS\x01";
const MAX_REFS: usize = 8_192;
const MAX_HEADER: usize = 4 << 20;
const COMPACT_LIMITS: compact::Limits = compact::Limits::with_header(MAX_HEADER);

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Branch,
    LightweightTag,
    AnnotatedTag,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NamedRef {
    pub name: String,
    pub id: String,
    pub kind: RefKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    schema: u8,
    repository: Uuid,
    default_branch: String,
    active_branch: String,
    refs: Vec<NamedRef>,
}

#[derive(Debug, Serialize)]
pub struct RepositoryArchive {
    pub repository: Uuid,
    pub default_branch: String,
    pub active_branch: String,
    pub refs: Vec<NamedRef>,
    pub objects: usize,
    pub payload_bytes: u64,
}

impl RefKind {
    fn namespace(&self) -> &'static str {
        match self {
            Self::Branch => "branch",
            Self::LightweightTag | Self::AnnotatedTag => "tag",
        }
    }

    fn native(&self) -> Kind {
        match self {
            Self::Branch | Self::LightweightTag => Kind::Commit,
            Self::AnnotatedTag => Kind::Tag,
        }
    }
}

impl Header {
    fn capture(repo: &Repository) -> io::Result<Self> {
        let mut db = database(&repo.info().root.join(".ravel"), false)?;
        let tx = db.transaction().map_err(sql_error)?;
        let active_branch = crate::workspace::active_branch(&tx)?.as_str().to_owned();
        let (repository, default_branch): (String, String) = tx
            .query_row(
                "SELECT uuid,default_branch FROM repository WHERE singleton=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(sql_error)?;
        let repository: Uuid = repository.parse().map_err(io::Error::other)?;
        if repository != repo.info().id {
            return Err(invalid(
                "repository identity changed during archive selection",
            ));
        }
        let mut refs =
            {
                let mut statement = tx.prepare(
                "SELECT namespace,name,object_id FROM refs ORDER BY namespace,name LIMIT ?1",
            ).map_err(sql_error)?;
                let mut rows = statement.query([MAX_REFS + 1]).map_err(sql_error)?;
                let mut refs = Vec::new();
                while let Some(row) = rows.next().map_err(sql_error)? {
                    if refs.len() == MAX_REFS {
                        return Err(invalid("repository archive exceeds its ref count limit"));
                    }
                    let namespace: String = row.get(0).map_err(sql_error)?;
                    let kind = match namespace.as_str() {
                        "branch" => RefKind::Branch,
                        "tag" => RefKind::LightweightTag, // resolved from immutable bytes after commit
                        _ => return Err(invalid("unknown repository ref namespace")),
                    };
                    refs.push(NamedRef {
                        name: row.get(1).map_err(sql_error)?,
                        id: ObjectId(row.get::<_, [u8; 32]>(2).map_err(sql_error)?).to_string(),
                        kind,
                    });
                }
                refs
            };
        tx.commit().map_err(sql_error)?;
        for row in &mut refs {
            if row.kind == RefKind::LightweightTag
                && tag_kind(repo, &row.name, row.id.parse().map_err(io::Error::other)?)?
                    == Kind::Tag
            {
                row.kind = RefKind::AnnotatedTag;
            }
        }
        let header = Self {
            schema: 1,
            repository,
            default_branch,
            active_branch,
            refs,
        };
        header.roots()?;
        Ok(header)
    }

    fn roots(&self) -> io::Result<Vec<(Kind, ObjectId)>> {
        if self.schema != 1
            || self.repository.is_nil()
            || !(1..=MAX_REFS).contains(&self.refs.len())
        {
            return Err(invalid(
                "repository archive needs an identity and 1–8192 named refs",
            ));
        }
        self.default_branch
            .parse::<BranchName>()
            .map_err(io::Error::other)?;
        self.active_branch
            .parse::<BranchName>()
            .map_err(io::Error::other)?;
        let mut previous = None;
        let mut roots = Vec::with_capacity(self.refs.len());
        for row in &self.refs {
            row.name.parse::<BranchName>().map_err(io::Error::other)?;
            let name = (row.kind.namespace(), row.name.as_str());
            if previous.is_some_and(|prior| prior >= name) {
                return Err(invalid(
                    "repository archive refs are not canonical and unique",
                ));
            }
            previous = Some(name);
            roots.push((row.kind.native(), row.id.parse().map_err(io::Error::other)?));
        }
        Ok(roots)
    }

    fn closure(&self, repo: &Repository) -> io::Result<BTreeMap<ObjectId, Kind>> {
        let roots = self.roots()?;
        for (row, &(kind, id)) in self.refs.iter().zip(&roots) {
            if row.kind != RefKind::Branch && tag_kind(repo, &row.name, id)? != kind {
                return Err(invalid("archive tag kind does not match its exact ref"));
            }
        }
        let mut records = BTreeMap::new();
        crate::verify::walk_in_pool(
            repo.pool(),
            roots,
            |kind, id| {
                if records.insert(id, kind).is_some_and(|prior| prior != kind) {
                    return Err(invalid("archive uses one identity as multiple kinds"));
                }
                Ok(())
            },
            |_| Ok(()), // Emission or provisional ingestion verifies every Blob byte.
        )?;
        Ok(records)
    }

    fn receipt(self, count: usize, bytes: u64) -> RepositoryArchive {
        RepositoryArchive {
            repository: self.repository,
            default_branch: self.default_branch,
            active_branch: self.active_branch,
            refs: self.refs,
            objects: count,
            payload_bytes: bytes,
        }
    }
}

fn tag_kind(repo: &Repository, name: &str, id: ObjectId) -> io::Result<Kind> {
    match repo.pool().get_tag_or_commit(id)? {
        MetadataObject::Commit(_) => Ok(Kind::Commit),
        MetadataObject::Tag(tag)
            if tag.name == name.as_bytes() && tag.target_kind == Kind::Commit =>
        {
            Ok(Kind::Tag)
        }
        _ => Err(invalid(
            "archive tag name or target kind disagrees with its ref",
        )),
    }
}

impl Repository {
    pub fn archive_refs(&self, into: &Path) -> io::Result<RepositoryArchive> {
        self.archive_refs_with(into, false)
    }

    pub fn archive_refs_compact(&self, into: &Path) -> io::Result<RepositoryArchive> {
        self.archive_refs_with(into, true)
    }

    fn archive_refs_with(&self, into: &Path, compressed: bool) -> io::Result<RepositoryArchive> {
        let header = Header::capture(self)?;
        let objects = header.closure(self)?;
        let encoded = serde_json::to_vec(&header).map_err(io::Error::other)?;
        if encoded.len() > MAX_HEADER {
            return Err(invalid("repository archive header exceeds its byte limit"));
        }
        let parent = into
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut draft = tempfile::NamedTempFile::new_in(parent)?;
        let bytes = if compressed {
            let mut output = compact::start(draft.as_file_mut())?;
            let bytes = write_archive_body(self, &objects, &encoded, &mut output)?;
            output.finish()?;
            compact::check_stored(draft.as_file(), COMPACT_LIMITS)?;
            bytes
        } else {
            write_archive_body(self, &objects, &encoded, draft.as_file_mut())?
        };
        draft.as_file().sync_all()?;
        draft.persist_noclobber(into).map_err(|error| error.error)?;
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(header.receipt(objects.len(), bytes))
    }
}

fn write_archive_body(
    repo: &Repository,
    objects: &BTreeMap<ObjectId, Kind>,
    header: &[u8],
    sink: &mut impl Write,
) -> io::Result<u64> {
    let mut bytes = 0;
    let checksum = {
        let mut writer = HashWriter::new(&mut *sink);
        writer.write_all(MAGIC)?;
        writer.write_all(&(header.len() as u32).to_le_bytes())?;
        writer.write_all(header)?;
        writer.write_all(&(objects.len() as u32).to_le_bytes())?;
        bundle::write_records(repo, objects, &mut writer, &mut bytes)?;
        writer.hash.finalize()
    };
    sink.write_all(checksum.as_bytes())?;
    Ok(bytes)
}

pub fn restore_refs(input: &Path, into: &Path) -> io::Result<RepositoryArchive> {
    let mut reader = HashReader::new(compact::Input::open(
        crate::io::open_regular_nofollow(input)?,
        COMPACT_LIMITS,
    )?);
    let mut magic = [0; MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if magic != *MAGIC {
        return Err(invalid("unsupported repository named-ref archive version"));
    }
    let length = u32::from_le_bytes(read(&mut reader)?) as usize;
    if !(1..=MAX_HEADER).contains(&length) {
        return Err(invalid("repository archive header exceeds its byte limit"));
    }
    let mut encoded = vec![0; length];
    reader.read_exact(&mut encoded)?;
    let header: Header = serde_json::from_slice(&encoded).map_err(io::Error::other)?;
    if serde_json::to_vec(&header).map_err(io::Error::other)? != encoded {
        return Err(invalid("repository archive header is not canonical"));
    }
    header.roots()?;
    let count = u32::from_le_bytes(read(&mut reader)?) as usize;
    bundle::restore_new(
        into,
        |target| {
            let mut bytes = 0;
            Repository::initialize_bundle_restore(target, Some(header.repository), |repo| {
                let actual = repo.pool().populate_provisional(|population| {
                    bundle::read_records_into(population, count, &mut reader, &mut bytes)
                })?;
                let footer = read::<32>(&mut reader.source)?;
                if reader.hash.finalize().as_bytes() != &footer
                    || reader.source.read(&mut [0])? != 0
                {
                    return Err(invalid(
                        "repository archive checksum mismatch or trailing bytes",
                    ));
                }
                if actual != header.closure(repo)? {
                    return Err(invalid(
                        "archive records differ from the exact named-ref closure",
                    ));
                }
                install_refs(repo, &header)
            })?;
            Ok(header.receipt(count, bytes))
        },
        || {},
    )
}

fn install_refs(repo: &Repository, header: &Header) -> io::Result<()> {
    let mut db = database(&repo.info().root.join(".ravel"), false)?;
    let tx = db.transaction().map_err(sql_error)?;
    tx.execute(
        "UPDATE repository SET default_branch=?1 WHERE singleton=1",
        [&header.default_branch],
    )
    .map_err(sql_error)?;
    crate::workspace::ensure_workspace(&tx)?;
    tx.execute(
        "UPDATE workspace SET active_branch=?1 WHERE singleton=1",
        [&header.active_branch],
    )
    .map_err(sql_error)?;
    {
        let mut insert = tx
            .prepare("INSERT INTO refs(namespace,name,object_id) VALUES(?1,?2,?3)")
            .map_err(sql_error)?;
        for row in &header.refs {
            let id: ObjectId = row.id.parse().map_err(io::Error::other)?;
            insert
                .execute(params![row.kind.namespace(), row.name, &id.0[..]])
                .map_err(sql_error)?;
        }
    }
    validate_roots(&tx, &header.refs)?;
    tx.commit().map_err(sql_error)
}

fn validate_roots(db: &Connection, expected: &[NamedRef]) -> io::Result<()> {
    let mut statement = db
        .prepare("SELECT namespace,name,object_id FROM refs ORDER BY namespace,name")
        .map_err(sql_error)?;
    let mut rows = statement.query([]).map_err(sql_error)?;
    for row in expected {
        let read = rows
            .next()
            .map_err(sql_error)?
            .ok_or_else(|| invalid("archive ref was not installed"))?;
        let namespace: String = read.get(0).map_err(sql_error)?;
        let name: String = read.get(1).map_err(sql_error)?;
        let id = ObjectId(read.get::<_, [u8; 32]>(2).map_err(sql_error)?);
        if namespace != row.kind.namespace() || name != row.name || id.to_string() != row.id {
            return Err(invalid(
                "installed repository archive ref differs from its header",
            ));
        }
    }
    if rows.next().map_err(sql_error)?.is_some() {
        return Err(invalid("unexpected ref after restore"));
    }
    Ok(())
}

pub fn verify_refs(input: &Path, scratch: Option<&Path>) -> io::Result<RepositoryArchive> {
    let temp = match scratch {
        Some(path) => tempfile::tempdir_in(path)?,
        None => tempfile::tempdir()?,
    };
    let location = temp.path().join("repository");
    let receipt = restore_refs(input, &location)?;
    let repo = Repository::open(&location)?;
    let actual = Header::capture(&repo)?;
    let deep = repo.verify(true)?;
    let count = deep.objects.commits + deep.objects.trees + deep.objects.blobs + deep.objects.tags;
    if actual.repository != receipt.repository
        || actual.refs != receipt.refs
        || actual.active_branch != receipt.active_branch
        || actual.default_branch != receipt.default_branch
        || count != receipt.objects
    {
        return Err(invalid(
            "independently opened named-ref archive differs from the verified receipt",
        ));
    }
    temp.close()?;
    Ok(receipt)
}

fn read<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
