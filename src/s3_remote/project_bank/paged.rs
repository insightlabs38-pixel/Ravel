//! A bounded content-addressed page directory for wide native Project banks.
//! The normal v1/v2 descriptor remains untouched. The ref still publishes only
//! after the pages and root were exactly confirmed through the provider.
use super::*;

pub(super) const MAGIC: &[u8] = b"RAVEL-PROJECT-PAGES\x01\n";
const COMPACT_MAGIC: &[u8] = b"RAVEL-PROJECT-PAGES\x02\n";

pub(super) fn is_paged(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC) || bytes.starts_with(COMPACT_MAGIC)
}

pub(super) const MAX_RECORDS: usize = crate::project_exchange::MAX_OBJECTS;
const MAX_ROWS: usize = 2048;
const MAX_PAGE: usize = 2 << 20;
const MAX_PAGES: usize = 2048;
const MAX_CONTROL: usize = 192 << 20;
const MAX_BATCH: usize = 4;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PageRef {
    id: String,
    first: String,
    last: String,
    rows: usize,
    bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    decoded_bytes: Option<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PagedRoot {
    project: Uuid,
    snapshot: String,
    header: String,
    records: usize,
    pages: Vec<PageRef>,
}

impl PagedRoot {
    fn checked_pages(&self, root_bytes: usize, compact: bool) -> io::Result<usize> {
        if self.pages.is_empty()
            || self.pages.len() > MAX_PAGES
            || self.records == 0
            || self.records > MAX_RECORDS
        {
            return Err(invalid(
                "paged Project catalog exceeds record or page bounds",
            ));
        }
        let mut total_bytes = root_bytes;
        let mut total_rows = 0;
        let mut total_decoded = root_bytes;
        let mut previous = None;
        for page in &self.pages {
            let first: ObjectId = page.first.parse().map_err(io::Error::other)?;
            let last: ObjectId = page.last.parse().map_err(io::Error::other)?;
            let _: ObjectId = page.id.parse().map_err(io::Error::other)?;
            if first > last
                || first.0[0] != last.0[0]
                || previous.is_some_and(|id| id >= first)
                || (page.rows == 1) != (first == last)
                || !(1..=MAX_ROWS).contains(&page.rows)
                || !(2..=MAX_PAGE).contains(&page.bytes)
                || page
                    .decoded_bytes
                    .is_some_and(|decoded| !compact || decoded <= page.bytes || decoded > MAX_PAGE)
            {
                return Err(invalid(
                    "paged Project catalog ranges or page bounds differ",
                ));
            }
            previous = Some(last);
            total_rows += page.rows;
            total_bytes += page.bytes;
            total_decoded += page.decoded_bytes.unwrap_or(page.bytes);
            if total_rows > self.records || total_bytes > MAX_CONTROL || total_decoded > MAX_CONTROL
            {
                return Err(invalid(
                    "paged Project exceeds declared rows or control budget",
                ));
            }
        }
        if total_rows != self.records {
            return Err(invalid("paged Project catalog row count differs"));
        }
        Ok(total_bytes)
    }
}

fn prefix(row: &BankRecord) -> &str {
    // All producers used typed ObjectId before creating BankRecord. On read,
    // actual first/last are checked and the complete row sequence is validated.
    row.id.get(..2).unwrap_or_default()
}

#[cfg(test)]
fn pack_pages(
    rows: &[BankRecord],
    write: impl FnMut(&PageRef, Vec<u8>) -> io::Result<()>,
) -> io::Result<Vec<PageRef>> {
    pack_pages_with_encoding(rows, false, write)
}

fn pack_pages_with_encoding(
    rows: &[BankRecord],
    compact: bool,
    mut write: impl FnMut(&PageRef, Vec<u8>) -> io::Result<()>,
) -> io::Result<Vec<PageRef>> {
    let mut compressor = compact
        .then(|| zstd::bulk::Compressor::new(1))
        .transpose()?;
    let mut result = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    let mut page = vec![b'['];
    let mut one = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        one.clear();
        serde_json::to_writer(&mut one, row).map_err(io::Error::other)?;
        if one.len() > MAX_PAGE - 2 {
            return Err(invalid(
                "Project catalog row exceeds a paged control object",
            ));
        }
        if at > start
            && (at - start == MAX_ROWS
                || prefix(&rows[start]) != prefix(row)
                || page.len() + one.len() + 2 > MAX_PAGE)
        {
            finish(
                &rows[start..at],
                page,
                &mut result,
                &mut bytes,
                &mut compressor,
                &mut write,
            )?;
            page = vec![b'['];
            start = at;
        }
        if at > start {
            page.push(b',');
        }
        page.extend_from_slice(&one);
    }
    if start < rows.len() {
        finish(
            &rows[start..],
            page,
            &mut result,
            &mut bytes,
            &mut compressor,
            &mut write,
        )?;
    }
    Ok(result)
}

fn finish(
    rows: &[BankRecord],
    mut page: Vec<u8>,
    result: &mut Vec<PageRef>,
    total_bytes: &mut usize,
    compressor: &mut Option<zstd::bulk::Compressor<'_>>,
    mut write: impl FnMut(&PageRef, Vec<u8>) -> io::Result<()>,
) -> io::Result<()> {
    page.push(b']');
    *total_bytes += page.len();
    if result.len() == MAX_PAGES || *total_bytes > MAX_CONTROL {
        return Err(invalid("paged Project exceeds its control budget"));
    }
    let decoded = page.len();
    let decoded_bytes = if let Some(compressor) = compressor {
        let encoded = compressor.compress(&page)?;
        if encoded.len() < decoded {
            page = encoded;
            Some(decoded)
        } else {
            None
        }
    } else {
        None
    };
    let reference = PageRef {
        id: blob_id(&page).to_string(),
        first: rows[0].id.clone(),
        last: rows[rows.len() - 1].id.clone(),
        rows: rows.len(),
        bytes: page.len(),
        decoded_bytes,
    };
    write(&reference, page)?;
    result.push(reference);
    Ok(())
}

fn checked_page(reference: &PageRef, bytes: &[u8]) -> io::Result<Vec<BankRecord>> {
    if bytes.len() != reference.bytes || blob_id(bytes).to_string() != reference.id {
        return Err(invalid(
            "paged Project control object differs from its exact ID or size",
        ));
    }
    let decoded;
    let body = if let Some(length) = reference.decoded_bytes {
        if !(bytes.len() + 1..=MAX_PAGE).contains(&length)
            || zstd::zstd_safe::find_frame_compressed_size(bytes).ok() != Some(bytes.len())
        {
            return Err(invalid(
                "compact Project catalog page is not one complete frame",
            ));
        }
        let mut decoder = zstd::bulk::Decompressor::new()?;
        decoder.window_log_max(21)?;
        decoded = decoder.decompress(bytes, length)?;
        if decoded.len() != length {
            return Err(invalid(
                "compact Project catalog page decoded length differs",
            ));
        }
        decoded.as_slice()
    } else {
        bytes
    };
    let page: Vec<BankRecord> = decode(body)?;
    if page.len() != reference.rows
        || page.first().is_none_or(|row| row.id != reference.first)
        || page.last().is_none_or(|row| row.id != reference.last)
    {
        return Err(invalid(
            "paged Project control object differs from its declared range",
        ));
    }
    Ok(page)
}

fn open_root(
    bytes: &[u8],
    project: Uuid,
    snapshot: ObjectId,
) -> io::Result<(PagedRoot, usize, bool)> {
    let compact = bytes.starts_with(COMPACT_MAGIC);
    let json = bytes
        .strip_prefix(if compact { COMPACT_MAGIC } else { MAGIC })
        .ok_or_else(|| invalid("paged Project root marker differs"))?;
    let root: PagedRoot = decode(json)?;
    if root.project != project || root.snapshot != snapshot.to_string() {
        return Err(invalid(
            "paged Project catalog belongs to another exact Snapshot",
        ));
    }
    let size = root.checked_pages(bytes.len(), compact)?;
    verify_project_bank_header(root.header.as_bytes(), project, snapshot)?;
    Ok((root, size, compact))
}

pub(super) struct SelectedCatalog<'a> {
    remote: &'a S3Remote,
    root: PagedRoot,
    pages: std::cell::RefCell<BTreeMap<usize, Vec<BankRecord>>>,
    bytes: std::cell::Cell<usize>,
    parts: std::cell::Cell<usize>,
}

impl<'a> SelectedCatalog<'a> {
    pub(super) fn open(
        remote: &'a S3Remote,
        root: &[u8],
        project: Uuid,
        snapshot: ObjectId,
    ) -> io::Result<Self> {
        let (root_data, _, _) = open_root(root, project, snapshot)?;
        Ok(Self {
            remote,
            root: root_data,
            pages: Default::default(),
            bytes: root.len().into(),
            parts: 0.into(),
        })
    }

    pub(super) fn header(&self) -> &str {
        &self.root.header
    }

    pub(super) fn read_bytes(&self) -> usize {
        self.bytes.get()
    }

    pub(super) fn row(&self, id: ObjectId, kind: Kind) -> io::Result<BankRecord> {
        let absent = || invalid("paged Project catalog omits or misstates a selected object");
        let text = id.to_string();
        let index = self.root.pages.partition_point(|page| page.last < text);
        let reference = self
            .root
            .pages
            .get(index)
            .filter(|page| page.first <= text)
            .ok_or_else(absent)?;
        let mut pages = self.pages.borrow_mut();
        let page = match pages.entry(index) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let key = self
                    .remote
                    .transport
                    .key(&format!("project-object-pages/{}", reference.id))?;
                let raw = self
                    .remote
                    .transport
                    .get(&key, reference.bytes)?
                    .ok_or_else(|| missing("selected Project catalog object is missing"))?;
                let rows = checked_page(reference, &raw.bytes)?;
                let (mut previous, mut parts) = (None, self.parts.get());
                for row in &rows {
                    let (id, _) = check_bank_row(row, 3, previous, &mut parts)?;
                    if !row.parts.is_empty() && row.bytes > self.remote.segmented_blob_budget() {
                        return Err(invalid("Project bank exceeds the remote Blob profile"));
                    }
                    previous = Some(id);
                }
                self.parts.set(parts);
                self.bytes.set(self.bytes.get() + raw.bytes.len());
                entry.insert(rows)
            }
        };
        page.binary_search_by(|row| row.id.cmp(&text))
            .ok()
            .map(|index| &page[index])
            .filter(|row| row.kind == kind as u8)
            .cloned()
            .ok_or_else(absent)
    }
}

impl S3Remote {
    pub(super) fn publish_paged_descriptor(
        &self,
        descriptor: Descriptor,
        compact: bool,
    ) -> io::Result<ObjectId> {
        let mut pending = Vec::new();
        let pages = pack_pages_with_encoding(&descriptor.records, compact, |page, payload| {
            let key = self
                .transport
                .key(&format!("project-object-pages/{}", page.id))?;
            pending.push((key, payload));
            if pending.len() == MAX_BATCH {
                self.transport
                    .confirm_batch(std::mem::take(&mut pending), false)?;
            }
            Ok(())
        })?;
        if !pending.is_empty() {
            self.transport.confirm_batch(pending, false)?;
        }
        let root = PagedRoot {
            project: descriptor.project,
            snapshot: descriptor.snapshot,
            header: descriptor.header,
            records: descriptor.records.len(),
            pages,
        };
        let mut payload = if compact { COMPACT_MAGIC } else { MAGIC }.to_vec();
        serde_json::to_writer(&mut payload, &root).map_err(io::Error::other)?;
        root.checked_pages(payload.len(), compact)?;
        self.publish_bank_root(payload)
    }

    pub(super) fn read_paged_descriptor(
        &self,
        bytes: &[u8],
        project: Uuid,
        snapshot: ObjectId,
    ) -> io::Result<(Descriptor, usize)> {
        let (root, size, compact) = open_root(bytes, project, snapshot)?;
        let mut rows = Vec::with_capacity(root.records);
        for chunk in root.pages.chunks(MAX_BATCH) {
            let requests = chunk.iter().map(|page| async move {
                let key = self
                    .transport
                    .key(&format!("project-object-pages/{}", page.id))?;
                let raw = self
                    .transport
                    .get_async(&key, page.bytes)
                    .await?
                    .ok_or_else(|| missing("paged Project catalog object is missing"))?;
                checked_page(page, &raw.bytes)
            });
            for page in self
                .transport
                .runtime
                .block_on(futures_util::future::join_all(requests))
            {
                rows.extend(page?);
            }
        }
        Ok((
            Descriptor {
                schema: if compact { 4 } else { 3 },
                project: root.project,
                snapshot: root.snapshot,
                header: root.header,
                records: rows,
            },
            size,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(a: u8, n: u32) -> BankRecord {
        let mut id = [0; 32];
        id[0] = a;
        id[1..5].copy_from_slice(&n.to_be_bytes());
        BankRecord {
            id: ObjectId(id).to_string(),
            kind: Kind::Commit as u8,
            bytes: 1,
            etag: None,
            version: None,
            parts: vec![],
        }
    }

    #[test]
    fn compact_catalog_binds_one_bounded_exact_page_frame() {
        let rows: Vec<_> = (0..512).map(|i| row(3, i)).collect();
        let mut wire = Vec::new();
        let pages = pack_pages_with_encoding(&rows, true, |reference, encoded| {
            assert!(reference.decoded_bytes.unwrap() > encoded.len() * 2);
            wire = encoded;
            Ok(())
        })
        .unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(checked_page(&pages[0], &wire).unwrap().len(), rows.len());
        let mut appended = wire.clone();
        appended.extend_from_slice(&wire);
        let reference = PageRef {
            id: blob_id(&appended).to_string(),
            bytes: appended.len(),
            ..pages[0].clone()
        };
        assert!(checked_page(&reference, &appended).is_err());
        let reference = PageRef {
            decoded_bytes: Some(MAX_PAGE + 1),
            ..pages[0].clone()
        };
        assert!(checked_page(&reference, &wire).is_err());
        let root = PagedRoot {
            project: Uuid::new_v4(),
            snapshot: ObjectId([3; 32]).to_string(),
            header: String::new(),
            records: rows.len(),
            pages,
        };
        assert!(root.checked_pages(100, true).is_ok());
        assert!(root.checked_pages(100, false).is_err());
    }

    #[test]
    fn wide_paged_shape_exceeds_ordinary_catalog_with_stable_prefixes() {
        let project = Uuid::new_v4();
        let snapshot_id = ObjectId([7; 32]);
        let snapshot = snapshot_id.to_string();
        let rows: Vec<_> = (0..256)
            .flat_map(|prefix| (0..513).map(move |n| row(prefix as u8, n)))
            .collect();
        assert_eq!(rows.len(), 131_328);
        let mut recovered = Vec::new();
        let pages = pack_pages(&rows, |page, payload| {
            let decoded = checked_page(page, &payload)?;
            recovered.extend(decoded);
            Ok(())
        })
        .unwrap();
        assert_eq!(pages.len(), 256);
        assert!(pages.iter().all(|p| p.rows == 513));
        let root = PagedRoot {
            project,
            snapshot: snapshot.clone(),
            header: "fixture".into(),
            records: rows.len(),
            pages,
        };
        assert!(root.checked_pages(4096, false).is_ok());
        let mut descriptor = Descriptor {
            schema: 2,
            project,
            snapshot,
            header: root.header.clone(),
            records: recovered,
        };
        assert!(
            descriptor
                .validate(project, snapshot_id, None, |_, _, _| {})
                .is_err()
        );
        descriptor.schema = 3;
        assert_eq!(
            descriptor
                .validate(project, snapshot_id, None, |_, _, _| {})
                .unwrap(),
            rows.len() as u64
        );

        let other = pack_pages(&[row(1, 1), row(2, 1)], |_, _| Ok(())).unwrap();
        let changed = pack_pages(&[row(1, 1), row(1, 2), row(2, 1)], |_, _| Ok(())).unwrap();
        assert_ne!(other[0].id, changed[0].id);
        assert_eq!(other[1].id, changed[1].id);
    }

    #[test]
    fn paged_catalog_requires_exact_sequence_range_count_and_bytes() {
        let rows: Vec<_> = (0..MAX_ROWS + 1).map(|n| row(3, n as u32)).collect();
        let mut bodies = Vec::new();
        let pages = pack_pages(&rows, |_, raw| {
            bodies.push(raw);
            Ok(())
        })
        .unwrap();
        assert_eq!(pages.len(), 2);
        let mut root = PagedRoot {
            project: Uuid::new_v4(),
            snapshot: ObjectId([2; 32]).to_string(),
            header: "fixture".into(),
            records: rows.len(),
            pages,
        };
        assert!(root.checked_pages(4096, false).is_ok());
        let mut malformed = bodies[0].clone();
        malformed.push(b'\n');
        assert!(checked_page(&root.pages[0], &malformed).is_err());
        root.pages[0].last = rows[3].id.clone();
        assert!(checked_page(&root.pages[0], &bodies[0]).is_err());
        root.pages[0].last = root.pages[1].first.clone();
        assert!(root.checked_pages(4096, false).is_err());
        root.pages[0].last = rows[MAX_ROWS - 1].id.clone();
        root.pages[1].rows = 2;
        assert!(root.checked_pages(4096, false).is_err());
        root.pages[1].rows = 1;
        assert!(root.checked_pages(MAX_CONTROL, false).is_err());
    }
}

#[cfg(test)]
mod native_layout_study {
    use super::*;

    #[test]
    #[ignore = "uses independent exact native QEMU and QOI fixtures"]
    fn model_catalog_page_widths_on_exact_native_histories() {
        use std::collections::{BTreeMap, BTreeSet};
        let native = |var: &str| {
            let path = std::env::var_os(var).expect("real native fixture path");
            let repo = Repository::open(Path::new(&path)).unwrap();
            let root = repo
                .inspect_revision(&crate::selector::Revision::Current)
                .unwrap()
                .id;
            (repo, root)
        };
        let (qemu, qemu_tip) = native("RAVEL_MODEL_QEMU_NATIVE");
        let (qoi, qoi_tip) = native("RAVEL_MODEL_QOI_NATIVE");
        let mut wire = BTreeMap::new();
        let mut marks = Vec::<(&str, BTreeSet<ObjectId>)>::new();
        for (label, repo, root) in [
            ("qemu_history", &qemu, qemu_tip),
            ("qoi_history", &qoi, qoi_tip),
        ] {
            let mut ids = BTreeSet::new();
            let mut decoder = crate::pool::MetadataWalkDecoder::default();
            for (id, kind) in
                crate::bundle::inventory_from_pool_for_emission(repo.pool(), &[root]).unwrap()
            {
                let size = if kind == Kind::Blob {
                    repo.pool().blob_length(id).unwrap()
                } else {
                    repo.pool()
                        .get_walk_metadata(id, kind, &mut decoder)
                        .unwrap()
                        .canonical()
                        .unwrap()
                        .len() as u64
                };
                assert!(
                    size <= MAX_OBJECT as u64,
                    "control must use raw BankRecords"
                );
                let row = BankRecord {
                    id: id.to_string(),
                    kind: kind as u8,
                    bytes: size,
                    // Width of a quoted 32-character ETag; not a provider receipt.
                    etag: Some("\"11111111111111111111111111111111\"".into()),
                    version: None,
                    parts: vec![],
                };
                let bytes = serde_json::to_vec(&row).unwrap().len();
                assert!(wire.insert(id, bytes).is_none_or(|prior| prior == bytes));
                ids.insert(id);
            }
            marks.push((label, ids));
        }
        let paths = |repo: &Repository, commit: ObjectId, inputs: &[&str]| {
            let root = crate::history::load_commit(repo, commit).unwrap().root;
            let mut marked = BTreeSet::from([commit, root]);
            for name in inputs {
                let mut tree = root;
                let mut parts = name.split('/').peekable();
                while let Some(part) = parts.next() {
                    let MetadataObject::Tree(entries) =
                        repo.pool().get_metadata(tree, Kind::Tree).unwrap()
                    else {
                        unreachable!("typed tree");
                    };
                    let entry = entries
                        .into_iter()
                        .find(|entry| entry.name == part.as_bytes())
                        .unwrap();
                    if parts.peek().is_some() {
                        assert_eq!(entry.mode, Mode::Directory);
                    }
                    tree = entry.child;
                    marked.insert(tree);
                }
            }
            marked
        };
        marks.push((
            "qemu_three_paths",
            paths(
                &qemu,
                qemu_tip,
                &["VERSION", "include/qemu/osdep.h", "linux-user/syscall.c"],
            ),
        ));
        marks.push(("qoi_header", paths(&qoi, qoi_tip, &["qoi.h"])));
        let head = crate::history::load_commit(&qoi, qoi_tip).unwrap().root;
        let mut view = BTreeSet::from([head, qoi_tip]);
        let mut pending = vec![head];
        while let Some(tree) = pending.pop() {
            let MetadataObject::Tree(entries) = qoi.pool().get_metadata(tree, Kind::Tree).unwrap()
            else {
                unreachable!("typed tree");
            };
            for entry in entries {
                if view.insert(entry.child) && entry.mode == Mode::Directory {
                    pending.push(entry.child);
                }
            }
        }
        marks.push(("qoi_checkout", view));
        for width in [2048, 1024, 512, 384, 256, 192, 128] {
            let mut pages = Vec::<(ObjectId, ObjectId, usize, usize)>::new();
            for (&id, &length) in &wire {
                let new = pages.last().is_none_or(|page| {
                    page.0.0[0] != id.0[0] || page.2 == width || page.3 + length + 1 > MAX_PAGE
                });
                if new {
                    pages.push((id, id, 1, 2 + length));
                } else {
                    let page = pages.last_mut().unwrap();
                    page.1 = id;
                    page.2 += 1;
                    page.3 += length + 1;
                }
            }
            let directory = pages
                .iter()
                .map(|&(first, last, rows, bytes)| {
                    serde_json::to_vec(&PageRef {
                        id: ObjectId([0; 32]).to_string(),
                        first: first.to_string(),
                        last: last.to_string(),
                        rows,
                        bytes,
                        decoded_bytes: None,
                    })
                    .unwrap()
                    .len()
                        + 1
                })
                .sum::<usize>()
                + 1;
            let body = pages.iter().map(|r| r.3).sum::<usize>();
            for (scope, reached) in &marks {
                let admitted: BTreeSet<_> = reached
                    .iter()
                    .map(|id| {
                        let position = pages.partition_point(|page| &page.1 < id);
                        assert!(pages[position].0 <= *id);
                        position
                    })
                    .collect();
                let selected = admitted.iter().map(|&i| pages[i].3).sum::<usize>();
                println!(
                    "{}",
                    serde_json::json!({
                        "qemu_tip":qemu_tip.to_string(),"qoi_tip":qoi_tip.to_string(),
                        "distinct_native_objects":wire.len(),"row_cap":width,"complete_pages":pages.len(),
                        "existing_shape_admissible":pages.len()<=MAX_PAGES && directory+body<=MAX_CONTROL,
                        "directory_bytes_excluding_project_header":directory, "all_page_bytes":body,
                        "scope":scope,"selected_exact_objects":reached.len(),"selected_pages":admitted.len(),
                        "selected_page_and_directory_bytes":selected+directory
                    })
                );
            }
        }
    }
}
