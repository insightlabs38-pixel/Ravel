//! Immutable named tags: a lightweight ref points to a verified commit; an
//! annotation adds a typed immutable Tag object whose target is that commit.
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
    pub annotation: Option<Tag>,
}

impl Repository {
    pub fn create_tag(
        &self,
        name: &TagName,
        target: ObjectId,
        annotated: Option<(Identity, Vec<u8>)>,
    ) -> io::Result<TagRef> {
        let mut db = database(&self.info().root.join(".ravel"), false)?;
        if read_id(&db, name)?.is_some() {
            return Err(duplicate());
        }
        self.verify_commit_closure(target)?;
        let annotation = annotated.map(|(tagger, message)| Tag {
            target_kind: Kind::Commit,
            target,
            name: name.as_str().as_bytes().to_vec(),
            tagger,
            message,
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
            annotation,
        })
    }

    pub fn tags(&self) -> io::Result<Vec<TagRef>> {
        let c = database(&self.info().root.join(".ravel"), false)?;
        let mut query = c
            .prepare("SELECT name,object_id FROM refs WHERE namespace='tag' ORDER BY name")
            .map_err(sql_error)?;
        let mut rows = query.query([]).map_err(sql_error)?;
        let mut result = Vec::new();
        let mut annotation_bytes = 0;
        while let Some(row) = rows.next().map_err(sql_error)? {
            if result.len() >= 100_000 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "tag list exceeds output limit",
                ));
            }
            let name = row
                .get::<_, String>(0)
                .map_err(sql_error)?
                .parse()
                .map_err(io::Error::other)?;
            let id = decode_id(row.get::<_, Vec<u8>>(1).map_err(sql_error)?)?;
            let value = decode_ref(self, &name, id)?;
            if let Some(annotation) = &value.annotation {
                annotation_bytes += annotation.message.len()
                    + annotation.tagger.email.len()
                    + annotation.tagger.name.len();
                if annotation_bytes > 32 << 20 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "tag list exceeds annotation output limit",
                    ));
                }
            }
            result.push(value);
        }
        Ok(result)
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
    let (target, annotation) = match repo.pool().get_tag_or_commit(id)? {
        MetadataObject::Tag(tag)
            if tag.name == name.as_str().as_bytes() && tag.target_kind == Kind::Commit =>
        {
            load_commit(repo, tag.target)?;
            (tag.target, Some(tag))
        }
        MetadataObject::Commit(_) => (id, None),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "tag object does not match its ref or commit target",
            ));
        }
    };
    Ok(TagRef {
        name: name.clone(),
        id,
        target,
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
