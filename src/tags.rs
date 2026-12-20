//! Immutable named tags. Lightweight tags point to commits; annotated tags
//! retain a typed target, which need not be a revision.
use crate::{
    format::{Identity, Kind, MetadataObject, Tag},
    history::load_commit,
    object::ObjectId,
    refs::{BranchName, InvalidBranchName},
    repository::{Repository, database, sql_error},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{io, str::FromStr};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagName(BranchName);

impl FromStr for TagName {
    type Err = InvalidBranchName;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(Self(value.parse()?))
    }
}

impl TagName {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Debug)]
pub struct TagRef {
    pub name: TagName,
    pub id: ObjectId,
    pub target: ObjectId,
    pub target_kind: Kind,
    pub annotation: Option<Tag>,
}

impl TagRef {
    pub(crate) fn commit_target(&self) -> io::Result<ObjectId> {
        if self.target_kind == Kind::Commit {
            Ok(self.target)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tag targets an object, not a Commit revision",
            ))
        }
    }
}

pub struct TagPage {
    pub tags: Vec<TagRef>,
    pub next_after: Option<TagName>,
}

#[derive(serde::Serialize)]
pub struct ExtractedTag {
    pub name: String,
    pub tag_object: String,
    pub object: String,
    pub kind: &'static str,
    pub files: usize,
    pub directories: usize,
}

impl Repository {
    /// Read a typed tag without changing any ref or repository state.
    pub fn extract_tag(&self, name: &TagName, into: &std::path::Path) -> io::Result<ExtractedTag> {
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let _ = (name, into);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "tag extraction requires atomic destination publication",
            ))
        }
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        {
            let reference = self.tag(name)?;
            let (mut kind, mut object) = (reference.target_kind, reference.target);
            // Match Git metadata's bounded ancestry principle, independent of branch ancestry.
            let mut depth = 0;
            while kind == Kind::Tag {
                if depth == 1024 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "nested tag exceeds extraction depth",
                    ));
                }
                depth += 1;
                let MetadataObject::Tag(annotation) =
                    self.pool().get_metadata(object, Kind::Tag)?
                else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "expected a Tag object",
                    ));
                };
                (kind, object) = (annotation.target_kind, annotation.target);
            }
            let (kind, files, directories) = match kind {
                Kind::Blob => {
                    use std::path::Path;
                    let parent = into
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or(Path::new("."));
                    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
                    self.pool().copy_blob(object, staged.as_file_mut())?;
                    staged.as_file().sync_all()?;
                    staged.persist_noclobber(into).map_err(|e| e.error)?;
                    crate::io::sync_directory(parent)?;
                    ("blob", 1, 0)
                }
                Kind::Tree => {
                    let (files, directories) =
                        crate::materialize::extract_tag_tree(self, object, into)?;
                    ("tree", files, directories)
                }
                Kind::Commit | Kind::Tag => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "tag extraction requires a Blob or Tree; use a revision command for a Commit",
                    ));
                }
            };
            Ok(ExtractedTag {
                name: name.as_str().into(),
                tag_object: reference.id.to_string(),
                object: object.to_string(),
                kind,
                files,
                directories,
            })
        }
    }

    pub fn create_tag(
        &self,
        name: &TagName,
        target: ObjectId,
        annotated: Option<(Identity, Vec<u8>)>,
    ) -> io::Result<TagRef> {
        self.create_tag_with_object_budget(name, target, annotated, None)
    }

    /// Create a Commit tag after a complete proof within the given object budget.
    pub fn create_tag_with_object_budget(
        &self,
        name: &TagName,
        target: ObjectId,
        annotated: Option<(Identity, Vec<u8>)>,
        object_budget: Option<usize>,
    ) -> io::Result<TagRef> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        if read_id(&db, name)?.is_some() {
            return Err(duplicate());
        }
        self.verify_commit_closure_with_object_budget(target, object_budget)?;
        let annotation = annotated.map(|(tagger, message)| Tag {
            target_kind: Kind::Commit,
            target,
            name: name.as_str().as_bytes().to_vec(),
            tagger,
            message,
            git_signature: None,
        });
        let id = match annotation.as_ref() {
            Some(value) => {
                if value.message.is_empty()
                    || value.tagger.name.is_empty()
                    || value.tagger.email.is_empty()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "an annotated tag requires a message and identity",
                    ));
                }
                self.pool()
                    .put_metadata(&MetadataObject::Tag(value.clone()))?
            }
            None => target,
        };
        let txn = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        crate::journal::ensure_idle(&txn)?;
        if txn.execute("INSERT INTO refs(namespace,name,object_id) VALUES('tag',?1,?2) ON CONFLICT DO NOTHING",
            params![name.as_str(), &id.0[..]]).map_err(sql_error)? != 1
        {
            return Err(duplicate());
        }
        crate::operations::record(
            &txn,
            uuid::Uuid::new_v4(),
            crate::operations::Event {
                kind: crate::operations::OperationKind::Tag,
                subject: name.as_str(),
                from_branch: None,
                before: None,
                after: id,
                related: None,
            },
        )?;
        txn.commit().map_err(sql_error)?;
        Ok(TagRef {
            name: name.clone(),
            id,
            target,
            target_kind: Kind::Commit,
            annotation,
        })
    }

    pub fn tag(&self, name: &TagName) -> io::Result<TagRef> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        read_tag(self, &c, name)
    }

    pub fn tags(&self) -> io::Result<Vec<TagRef>> {
        Ok(self.read_tag_listing(None, None)?.tags)
    }

    /// A bounded view, ordered by the exact (case-sensitive) native ref name.
    /// Each page observes current refs; it does not pin a multi-page snapshot.
    pub fn tag_page(&self, after: Option<&TagName>, limit: u16) -> io::Result<TagPage> {
        if !(1..=1000).contains(&limit) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tag page limit must be between 1 and 1000",
            ));
        }
        self.read_tag_listing(after, Some(usize::from(limit)))
    }

    fn read_tag_listing(
        &self,
        after: Option<&TagName>,
        limit: Option<usize>,
    ) -> io::Result<TagPage> {
        const MAX_TAGS: usize = 100_000;
        const MAX_ANNOTATIONS: usize = 32 << 20;
        let cap = limit.unwrap_or(MAX_TAGS);
        let c = database(&self.info().root.join(".ravel"), false)?;
        // Seek on the existing (namespace,name) key for subsequent pages.
        // Do not filter out malformed names on the initial or full listing.
        let sql = if after.is_some() {
            "SELECT name,object_id FROM refs WHERE namespace='tag' AND name>?1 ORDER BY name LIMIT ?2"
        } else {
            "SELECT name,object_id FROM refs WHERE namespace='tag' ORDER BY name LIMIT ?1"
        };
        let mut query = c.prepare(sql).map_err(sql_error)?;
        let mut rows = match after {
            Some(name) => query.query(params![name.as_str(), cap + 1]),
            None => query.query([cap + 1]),
        }
        .map_err(sql_error)?;
        let mut tags: Vec<TagRef> = Vec::new();
        let mut annotation_bytes = 0;
        let mut next_after = None;
        while let Some(row) = rows.next().map_err(sql_error)? {
            if tags.len() == cap {
                if limit.is_none() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "tag list exceeds output limit; use --limit",
                    ));
                }
                next_after = tags.last().map(|tag| tag.name.clone());
                break;
            }
            let name = row
                .get::<_, String>(0)
                .map_err(sql_error)?
                .parse()
                .map_err(io::Error::other)?;
            let id = decode_id(row.get::<_, Vec<u8>>(1).map_err(sql_error)?)?;
            let value = decode_ref(self, &name, id)?;
            if let Some(annotation) = &value.annotation {
                let bytes = annotation.message.len()
                    + annotation.tagger.email.len()
                    + annotation.tagger.name.len()
                    + annotation
                        .git_signature
                        .as_ref()
                        .map_or(0, |s| s.armor.len());
                if annotation_bytes + bytes > MAX_ANNOTATIONS {
                    if limit.is_some() && !tags.is_empty() {
                        next_after = tags.last().map(|tag| tag.name.clone());
                        break;
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "tag list exceeds annotation output limit; use --limit",
                    ));
                }
                annotation_bytes += bytes;
            }
            tags.push(value);
        }
        Ok(TagPage { tags, next_after })
    }
}

pub(crate) fn read_tag(repo: &Repository, db: &Connection, name: &TagName) -> io::Result<TagRef> {
    let id = read_id(db, name)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("tag {} does not exist", name.as_str()),
        )
    })?;
    decode_ref(repo, name, id)
}

fn decode_ref(repo: &Repository, name: &TagName, id: ObjectId) -> io::Result<TagRef> {
    let (target, target_kind, annotation) = match repo.pool().get_tag_or_commit(id)? {
        MetadataObject::Tag(tag) if tag.name == name.as_str().as_bytes() => {
            match tag.target_kind {
                Kind::Commit => {
                    load_commit(repo, tag.target)?;
                }
                Kind::Blob => {
                    repo.pool().blob_length(tag.target)?;
                }
                kind => {
                    repo.pool().get_metadata(tag.target, kind)?;
                }
            }
            (tag.target, tag.target_kind, Some(tag))
        }
        MetadataObject::Commit(_) => (id, Kind::Commit, None),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "tag object does not match its ref",
            ));
        }
    };
    Ok(TagRef {
        name: name.clone(),
        id,
        target,
        target_kind,
        annotation,
    })
}

fn read_id(c: &Connection, name: &TagName) -> io::Result<Option<ObjectId>> {
    c.query_row(
        "SELECT object_id FROM refs WHERE namespace='tag' AND name=?1",
        [name.as_str()],
        |row| row.get::<_, Vec<u8>>(0),
    )
    .optional()
    .map_err(sql_error)?
    .map(decode_id)
    .transpose()
}

fn decode_id(raw: Vec<u8>) -> io::Result<ObjectId> {
    raw.try_into()
        .map(ObjectId)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid tag object ID"))
}

fn duplicate() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "tag already exists; its target was not changed",
    )
}
