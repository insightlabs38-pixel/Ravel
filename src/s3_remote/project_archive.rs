//! Read a separately stored, indexed archive without fetching unrelated
//! bodies. Provider entity identity prevents mixing generations; the
//! independently pinned native Snapshot and typed objects authorize output.
use super::{
    MAX_TOTAL, S3Config, S3Remote, Transport, checked_remote_reader, invalid, provider,
    safe_segment, stale,
};
use crate::project_exchange::{
    ArchiveWorkspacePathExport, ArchiveWorkspaceSelection, family_frames,
};
use futures_util::StreamExt;
use object_store::{GetOptions, GetRange, ObjectMeta, path::Path as Key};
use serde::Serialize;
use std::{cell::Cell, io, ops::Range, path::Path};

#[derive(Debug, Serialize)]
pub struct RemoteProjectArchiveProjection {
    pub archive_bytes: u64,
    pub fetched_range_bytes: u64,
    pub range_requests: u64,
    pub selection: ArchiveWorkspacePathExport,
}

impl S3Remote {
    /// Read one indexed archive object under the configured prefix.
    /// No marker, writable remote, or entire archive is required.
    pub fn recover_project_archive_paths(
        config: &S3Config<'_>,
        archive_name: &str,
        into: &Path,
        expected: ArchiveWorkspaceSelection<'_>,
        transfer_budget: Option<u64>,
    ) -> io::Result<RemoteProjectArchiveProjection> {
        if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "offsite Project recovery requires atomic directory publication",
            ));
        }
        if !safe_segment(archive_name) {
            return Err(invalid(
                "archive object name must be a single portable segment",
            ));
        }
        let transport = Transport::s3(config)?;
        let key = transport.key(&format!("archive-backups/{archive_name}"))?;
        if key.as_ref().len() > 1024 {
            return Err(invalid("archive object key exceeds the S3 key byte limit"));
        }
        recover(&transport, &key, into, expected, transfer_budget)
    }
}

fn recover(
    transport: &Transport,
    key: &Key,
    into: &Path,
    expected: ArchiveWorkspaceSelection<'_>,
    transfer_budget: Option<u64>,
) -> io::Result<RemoteProjectArchiveProjection> {
    let meta = transport
        .runtime
        .block_on(transport.store.head(key))
        .map_err(provider)?;
    let e_tag = meta
        .e_tag
        .as_deref()
        .filter(|tag| !tag.is_empty() && !tag.starts_with("W/"))
        .ok_or_else(|| invalid("offsite archive provider did not return a stable entity tag"))?;
    let bytes = Cell::new(0);
    let requests = Cell::new(0);
    let reader = ArchiveObject {
        transport,
        key,
        meta: &meta,
        e_tag,
        remaining: transfer_budget.unwrap_or(MAX_TOTAL),
        bytes: &bytes,
        requests: &requests,
    };
    let selection = family_frames::recover_workspace(reader, into, expected)?;
    Ok(RemoteProjectArchiveProjection {
        archive_bytes: meta.size,
        fetched_range_bytes: bytes.get(),
        range_requests: requests.get(),
        selection,
    })
}

struct ArchiveObject<'a> {
    transport: &'a Transport,
    key: &'a Key,
    meta: &'a ObjectMeta,
    e_tag: &'a str,
    remaining: u64,
    bytes: &'a Cell<u64>,
    requests: &'a Cell<u64>,
}

impl family_frames::SectionSource for ArchiveObject<'_> {
    type Body<'a>
        = Box<dyn io::Read + 'a>
    where
        Self: 'a;

    fn length(&self) -> io::Result<u64> {
        Ok(self.meta.size)
    }

    fn section(&mut self, range: Range<u64>) -> io::Result<Self::Body<'_>> {
        if range.end > self.meta.size || range.start >= range.end {
            return Err(invalid(
                "Project archive range is outside the pinned object",
            ));
        }
        let length = range.end - range.start;
        self.remaining = self
            .remaining
            .checked_sub(length)
            .ok_or_else(|| invalid("selected Project archive exceeds the transfer budget"))?;
        let transport = self.transport;
        let response = transport
            .runtime
            .block_on(transport.store.get_opts(
                self.key,
                GetOptions {
                    range: Some(GetRange::Bounded(range.clone())),
                    if_match: Some(self.e_tag.to_owned()),
                    version: self.meta.version.clone(),
                    ..Default::default()
                },
            ))
            .map_err(provider)?;
        if response.meta.size != self.meta.size
            || response.range != range
            || response.meta.e_tag.as_deref() != Some(self.e_tag)
            || self
                .meta
                .version
                .as_ref()
                .is_some_and(|v| response.meta.version.as_ref() != Some(v))
        {
            return Err(stale(
                "offsite Project archive range did not match the pinned entity",
            ));
        }
        self.bytes.set(self.bytes.get() + length);
        self.requests.set(
            self.requests
                .get()
                .checked_add(1)
                .ok_or_else(|| invalid("offsite Project archive request counter overflow"))?,
        );
        let mut chunks = response.into_stream();
        Ok(Box::new(checked_remote_reader(length, move || {
            transport
                .runtime
                .block_on(chunks.next())
                .transpose()
                .map_err(provider)
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use family_frames::SectionSource;
    use object_store::memory::InMemory;
    use std::io::Read;

    #[test]
    fn archive_range_is_exact_budgeted_and_bound_to_the_observed_object() {
        let transport = Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap(),
            prefix: Key::parse("archive-fixture").unwrap(),
        };
        let key = transport.key("archive-backups/source").unwrap();
        let put = |bytes: &'static [u8]| {
            transport
                .runtime
                .block_on(transport.store.put(&key, bytes.into()))
                .unwrap();
        };
        put(b"independent records");
        let meta = transport
            .runtime
            .block_on(transport.store.head(&key))
            .unwrap();
        let transferred = Cell::new(0);
        let requests = Cell::new(0);
        let mut reader = ArchiveObject {
            transport: &transport,
            key: &key,
            meta: &meta,
            e_tag: meta.e_tag.as_deref().unwrap(),
            remaining: 10,
            bytes: &transferred,
            requests: &requests,
        };
        let mut slice = Vec::new();
        reader
            .section(0..5)
            .unwrap()
            .read_to_end(&mut slice)
            .unwrap();
        assert_eq!(slice, b"indep");
        assert_eq!(transferred.get(), 5);
        assert_eq!(requests.get(), 1);
        assert!(reader.section(0..6).is_err());
        assert!(reader.section(400..401).is_err());
        assert_eq!(requests.get(), 1);
        put(b"replacement records");
        let result = reader.section(5..10);
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(transferred.get(), 5);
    }
}
