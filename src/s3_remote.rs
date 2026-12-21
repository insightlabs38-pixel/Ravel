//! Optional S3 transport for native repository refs and verified objects.
//! The underlying S3 client supplies authentication and conditional requests.
use crate::{
    bundle::{self, BundleReceipt},
    format::{Kind, MetadataObject, Mode},
    object::{ObjectId, blob_id},
    project::Project,
    project_exchange::{ProjectExchangeReceipt, restore_bound_snapshot},
    refs::BranchName,
    repository::Repository,
    selector::Revision,
    snapshots::SnapshotSelector,
};
use futures_util::StreamExt;
use object_store::{
    ClientOptions, GetResult, ObjectStore, PutMode, PutOptions, RetryConfig, UpdateVersion,
    aws::{AmazonS3Builder, S3ConditionalPut},
    path::Path as Key,
};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, collections::BTreeMap, fs, io, path::Path, time::Duration};
use uuid::Uuid;

mod artifact;
mod release;
pub use crate::artifacts::ArtifactProjection;
pub use artifact::ArtifactTransfer;
pub use release::{ReleaseSourceForm, ReleaseTransfer, RemoteReleaseAdmission};
mod project_archive_store;
pub use project_archive_store::{ProjectArchivePublication, ProjectArchivePushRequest};
mod project_archive;
pub use project_archive::{
    OffsiteProjectArchiveCheck, ProjectArchiveCheckRequest, RemoteProjectArchiveProjection,
};
mod project_bank;
pub use project_bank::{
    PackedProjectProgress, S3ComponentCloneOptions, S3PackedProjectOptions, S3PinnedProjectBank,
};
mod provider_probe;
pub use project_bank::ProjectFetchOptions;
pub use provider_probe::ConditionalWriteProbe;
mod pin_backup;
mod pin_backup_project;
pub use pin_backup::{
    PinBackupAdmission, PinBackupChannel, PinBackupChannelTransfer, PinBackupSeedReceipt,
    PinBackupTransfer,
};
pub use pin_backup_project::{
    PinImportTarget, RemotePinBackupBatchImport, RemotePinBackupImport, RemotePinBackupProjection,
};
mod ref_page;
pub use ref_page::S3RefPage;
mod repository_ranges;
pub use repository_ranges::{RepositoryBlobLayout, RepositoryBlobRange};
mod repository_segments;
mod resume;
pub use resume::ResumePartStats;
mod sparse;
mod subranges;
pub use subranges::{RepositoryRangeWitness, RepositoryWitnessRead};

const MAX_OBJECT: usize = 64 << 20;
const PART: usize = 8 << 20;
const MAX_SEGMENTED_BLOB: u64 = 512 << 20;
const MAX_TOTAL: u64 = 2 << 30;
const MAX_COUNT: usize = 1_000_000;
const MAX_CONTROL: usize = 4096;
const TRANSFER_BATCH_OBJECTS: usize = 8;
const TRANSFER_BATCH_BYTES: usize = 16 << 20;

pub struct S3Config<'a> {
    pub endpoint: &'a str,
    pub region: &'a str,
    pub bucket: &'a str,
    pub prefix: &'a str,
}

pub struct S3Remote {
    transport: Transport,
    id: Uuid,
    profile: SegmentProfile,
    repository_byte_budget: Option<u64>,
    project_byte_budget: Option<u64>,
    release_transfer_byte_budget: Option<u64>,
    resume_budget: resume::ResumeBudget,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SegmentProfile {
    Standard,
    Wide,
}

impl SegmentProfile {
    fn schema(self) -> u8 {
        match self {
            Self::Standard => 1,
            Self::Wide => 2,
        }
    }
    fn primary_blob_budget(self) -> u64 {
        match self {
            Self::Standard => MAX_SEGMENTED_BLOB,
            Self::Wide => MAX_TOTAL,
        }
    }
}

struct Transport {
    store: Box<dyn ObjectStore>,
    runtime: tokio::runtime::Runtime,
    prefix: Key,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RemoteMarker {
    schema: u8,
    remote: Uuid,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RefRecord {
    generation: Uuid,
    source: Uuid,
    head: String,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ProjectRef {
    generation: Uuid,
    project: Uuid,
    snapshot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bundle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bank: Option<String>,
}
struct RemoteRef {
    record: RefRecord,
    head: ObjectId,
    version: UpdateVersion,
}
struct ObjectData {
    bytes: Vec<u8>,
    version: UpdateVersion,
}

enum FetchedBody {
    Buffered(Vec<u8>),
    RawStream(Box<GetResult>),
    Segmented,
}

#[derive(Clone, Copy, PartialEq)]
enum ObjectReadMode {
    Buffered,
    Repository,
    Project,
}

struct BlockingRead<F>(F);
impl<F: FnMut(&mut [u8]) -> io::Result<usize>> io::Read for BlockingRead<F> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        (self.0)(output)
    }
}

fn checked_remote_reader<B: AsRef<[u8]>>(
    declared: u64,
    mut next_chunk: impl FnMut() -> io::Result<Option<B>>,
) -> impl io::Read {
    let mut remaining = declared;
    let mut current: Option<(B, usize)> = None;
    BlockingRead(move |output: &mut [u8]| {
        if output.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some((chunk, offset)) = current.as_mut() {
                let bytes = chunk.as_ref();
                let read = (bytes.len() - *offset).min(output.len());
                output[..read].copy_from_slice(&bytes[*offset..*offset + read]);
                *offset += read;
                if *offset == bytes.len() {
                    current = None;
                }
                return Ok(read);
            }
            let Some(chunk) = next_chunk()? else {
                return if remaining == 0 {
                    Ok(0)
                } else {
                    Err(invalid("S3 response is shorter than declared"))
                };
            };
            let size = chunk.as_ref().len();
            remaining = remaining
                .checked_sub(size as u64)
                .ok_or_else(|| invalid("S3 response exceeds its declared byte length"))?;
            if size != 0 {
                current = Some((chunk, 0));
            }
        }
    })
}

impl Transport {
    fn s3(config: &S3Config<'_>) -> io::Result<Self> {
        let url =
            url::Url::parse(config.endpoint).map_err(|_| invalid("invalid S3 endpoint URL"))?;
        let localhost = match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(domain)) => domain == "localhost",
            None => false,
        };
        if (url.scheme() != "https" && !(url.scheme() == "http" && localhost))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
        {
            return Err(invalid(
                "S3 endpoint must be HTTPS (HTTP only on loopback), with no credentials, path or query",
            ));
        }
        if config.region.is_empty()
            || config.region.len() > 64
            || !safe_segment(config.region)
            || !(3..=63).contains(&config.bucket.len())
            || !config
                .bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || !config.bucket.as_bytes()[0].is_ascii_alphanumeric()
            || !config.bucket.as_bytes()[config.bucket.len() - 1].is_ascii_alphanumeric()
        {
            return Err(invalid("invalid explicit S3 region or bucket name"));
        }
        if config.prefix.is_empty()
            || config.prefix.len() > 256
            || config
                .prefix
                .split('/')
                .any(|segment| !safe_segment(segment))
        {
            return Err(invalid(
                "S3 remote requires a nonempty portable namespace prefix",
            ));
        }
        let access = std::env::var("AWS_ACCESS_KEY_ID")
            .map_err(|_| invalid("set AWS_ACCESS_KEY_ID for this S3 endpoint"))?;
        let secret = std::env::var("AWS_SECRET_ACCESS_KEY")
            .map_err(|_| invalid("set AWS_SECRET_ACCESS_KEY for this S3 endpoint"))?;
        if access.is_empty() || secret.is_empty() {
            return Err(invalid("S3 credential environment values cannot be empty"));
        }
        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(config.bucket)
            .with_region(config.region)
            .with_endpoint(url.as_str().trim_end_matches('/'))
            .with_access_key_id(access)
            .with_secret_access_key(secret)
            .with_virtual_hosted_style_request(false)
            .with_client_options(
                ClientOptions::new()
                    .with_allow_http(url.scheme() == "http")
                    .with_connect_timeout(Duration::from_secs(5))
                    .with_timeout(Duration::from_secs(30)),
            )
            .with_retry(RetryConfig {
                max_retries: 2,
                retry_timeout: Duration::from_secs(45),
                ..Default::default()
            })
            .with_conditional_put(S3ConditionalPut::ETagMatch);
        if let Ok(token) = std::env::var("AWS_SESSION_TOKEN") {
            if !token.is_empty() {
                builder = builder.with_token(token);
            }
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let store = runtime.enter();
        let built = builder.build().map_err(provider)?;
        drop(store);
        Ok(Self {
            store: Box::new(built),
            runtime,
            prefix: Key::parse(config.prefix).map_err(io::Error::other)?,
        })
    }

    fn key(&self, suffix: &str) -> io::Result<Key> {
        Key::parse(format!("{}/{suffix}", self.prefix)).map_err(io::Error::other)
    }

    fn branch_names(&self, prefix: &Key) -> io::Result<Vec<BranchName>> {
        self.runtime.block_on(async {
            let mut rows = Vec::new();
            let mut stream = self.store.list(Some(prefix));
            while let Some(item) = stream.next().await {
                if rows.len() == 1024 {
                    return Err(invalid("S3 remote exceeds branch listing limit"));
                }
                let key = item.map_err(provider)?.location;
                let name = key
                    .as_ref()
                    .strip_prefix(prefix.as_ref())
                    .and_then(|v| v.strip_prefix('/'))
                    .ok_or_else(|| invalid("S3 listed ref outside its namespace"))?;
                rows.push(name.parse::<BranchName>().map_err(io::Error::other)?);
            }
            rows.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
            Ok::<_, io::Error>(rows)
        })
    }

    fn get(&self, key: &Key, limit: usize) -> io::Result<Option<ObjectData>> {
        self.runtime.block_on(self.get_async(key, limit))
    }

    async fn start_get(&self, key: &Key) -> io::Result<Option<GetResult>> {
        match self.store.get(key).await {
            Ok(response) => Ok(Some(response)),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(error) => Err(provider(error)),
        }
    }

    async fn get_async(&self, key: &Key, limit: usize) -> io::Result<Option<ObjectData>> {
        match self.start_get(key).await? {
            Some(response) => Self::read_response(response, limit).await.map(Some),
            None => Ok(None),
        }
    }

    async fn read_response(response: GetResult, limit: usize) -> io::Result<ObjectData> {
        if response.meta.size > limit as u64 {
            return Err(invalid("S3 response exceeds its transfer limit"));
        }
        let size = response.meta.size as usize;
        let version = UpdateVersion {
            e_tag: response.meta.e_tag.clone(),
            version: response.meta.version.clone(),
        };
        let mut bytes = Vec::with_capacity(size);
        let mut stream = response.into_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(provider)?;
            if chunk.len() > size.saturating_sub(bytes.len()) {
                return Err(invalid("S3 response exceeds its declared byte length"));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() != size {
            return Err(invalid("S3 response is shorter than declared"));
        }
        Ok(ObjectData { bytes, version })
    }

    /// Return an exact full raw stream without allocating a second body.
    /// The caller's native provisional writer has the only authority to
    /// publish, after checking the complete typed identity and EOF.
    fn raw_blob_reader(&self, response: GetResult) -> io::Result<(u64, impl io::Read + '_)> {
        let declared = response.meta.size;
        if declared > MAX_OBJECT as u64 || response.range != (0..declared) {
            return Err(invalid(
                "S3 Blob response differs from its full expected length",
            ));
        }
        let mut stream = response.into_stream();
        let reader = checked_remote_reader(declared, move || {
            self.runtime
                .block_on(stream.next())
                .transpose()
                .map_err(provider)
        });
        Ok((declared, reader))
    }

    /// Copy an ordinary Blob into an unpublished export file. This has no
    /// authority to publish it: callers reveal the destination only after
    /// every selected file (including the late body and digest) is checked.
    fn copy_export_blob(
        &self,
        key: &Key,
        id: ObjectId,
        exact_size: Option<u64>,
        reserve: impl FnOnce(u64) -> io::Result<()>,
        output: &mut fs::File,
    ) -> io::Result<bool> {
        use std::io::Write;
        self.stream_export_blob(key, id, exact_size, reserve, |bytes| {
            output.write_all(bytes)
        })
    }

    /// Stream into a private consumer; the caller still owns publication.
    fn stream_export_blob(
        &self,
        key: &Key,
        id: ObjectId,
        exact_size: Option<u64>,
        reserve: impl FnOnce(u64) -> io::Result<()>,
        mut consume: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<bool> {
        self.runtime.block_on(async {
            let Some(response) = self.start_get(key).await? else {
                return Ok(false);
            };
            let size = response.meta.size;
            if size > MAX_OBJECT as u64
                || exact_size.is_some_and(|expected| size != expected)
                || response.range != (0..size)
            {
                return Err(invalid(
                    "S3 Blob response differs from its full expected length",
                ));
            }
            reserve(size)?;
            let mut hash = crate::object::blob_hasher(size);
            let mut left = size;
            let mut stream = response.into_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(provider)?;
                left = left
                    .checked_sub(chunk.len() as u64)
                    .ok_or_else(|| invalid("S3 Blob response exceeds its declared byte length"))?;
                hash.update(&chunk);
                consume(&chunk)?;
            }
            if left != 0 {
                return Err(invalid("S3 Blob response is shorter than declared"));
            }
            if hash.finalize().as_bytes() != &id.0 {
                return Err(invalid("S3 Blob response differs from its exact identity"));
            }
            Ok(true)
        })
    }

    fn put(&self, key: &Key, value: Vec<u8>, mode: PutMode) -> io::Result<()> {
        self.runtime.block_on(self.put_async(key, value, mode))
    }

    async fn put_async(
        &self,
        key: &Key,
        value: impl Into<object_store::PutPayload>,
        mode: PutMode,
    ) -> io::Result<()> {
        self.store
            .put_opts(
                key,
                value.into(),
                PutOptions {
                    mode,
                    ..Default::default()
                },
            )
            .await
            .map(|_| ())
            .map_err(provider)
    }

    async fn compare_exact(
        &self,
        key: &Key,
        expected: &[u8],
        mismatch: &'static str,
    ) -> io::Result<Option<UpdateVersion>> {
        let Some(response) = self.start_get(key).await? else {
            return Ok(None);
        };
        Self::compare_exact_response(response, expected, mismatch)
            .await
            .map(Some)
    }

    // Require the whole exact entity without retaining a second network body.
    async fn compare_exact_response(
        response: GetResult,
        mut expected: &[u8],
        mismatch: &'static str,
    ) -> io::Result<UpdateVersion> {
        if response.meta.size != expected.len() as u64 || response.range != (0..response.meta.size)
        {
            return Err(invalid("S3 response differs from its full expected length"));
        }
        let version = UpdateVersion {
            e_tag: response.meta.e_tag.clone(),
            version: response.meta.version.clone(),
        };
        let mut stream = response.into_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(provider)?;
            let Some((local, suffix)) = expected.split_at_checked(chunk.len()) else {
                return Err(invalid("S3 response exceeds its declared byte length"));
            };
            if local != chunk.as_ref() {
                return Err(invalid(mismatch));
            }
            expected = suffix;
        }
        if !expected.is_empty() {
            return Err(invalid("S3 response is shorter than declared"));
        }
        Ok(version)
    }

    async fn confirm_immutable_bytes(
        &self,
        key: Key,
        value: Vec<u8>,
        reconcile: bool,
    ) -> io::Result<(usize, u64)> {
        let length = value.len() as u64;
        let old = self
            .compare_exact(
                &key,
                &value,
                "existing S3 immutable object does not match the local content identity",
            )
            .await?;
        if old.is_some() {
            return Ok((0, 0));
        }
        if reconcile {
            return Err(invalid("S3 head references a missing object"));
        }
        let payload = object_store::PutPayload::from(value);
        let [local] = payload.as_ref() else {
            return Err(invalid("local S3 upload is not a single byte buffer"));
        };
        let written = match self.put_async(&key, payload.clone(), PutMode::Create).await {
            Ok(()) => (1, length),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => (0, 0),
            Err(error) => return Err(error),
        };
        self.compare_exact(
            &key,
            local.as_ref(),
            "S3 immutable object did not round-trip exactly",
        )
        .await?
        .ok_or_else(|| invalid("S3 immutable object could not be confirmed"))?;
        Ok(written)
    }

    fn confirm_batch(
        &self,
        batch: Vec<(Key, Vec<u8>)>,
        reconcile: bool,
    ) -> io::Result<(usize, u64)> {
        let planned = batch
            .into_iter()
            .map(|(key, value)| self.confirm_immutable_bytes(key, value, reconcile));
        let outcomes = self
            .runtime
            .block_on(futures_util::future::join_all(planned));
        let (mut objects, mut bytes) = (0, 0);
        for outcome in outcomes {
            let (written, length) = outcome?;
            objects += written;
            bytes += length;
        }
        Ok((objects, bytes))
    }

    #[cfg(test)]
    fn fetch_objects(
        &self,
        requests: Vec<(ObjectId, Kind, Key)>,
        install: impl FnMut(ObjectId, Kind, Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        self.fetch_objects_checked(requests, |_, _| Ok(()), install)
    }

    fn fetch_objects_checked(
        &self,
        requests: Vec<(ObjectId, Kind, Key)>,
        size_check: impl Fn(ObjectId, u64) -> io::Result<()>,
        mut install: impl FnMut(ObjectId, Kind, Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        self.fetch_objects_inner(
            requests,
            size_check,
            ObjectReadMode::Buffered,
            |id, kind, data| match data {
                FetchedBody::Buffered(bytes) => install(id, kind, bytes),
                _ => Err(invalid(
                    "non-repository S3 request returned an unsupported body",
                )),
            },
        )
    }

    fn fetch_objects_inner(
        &self,
        requests: Vec<(ObjectId, Kind, Key)>,
        size_check: impl Fn(ObjectId, u64) -> io::Result<()>,
        mode: ObjectReadMode,
        mut install: impl FnMut(ObjectId, Kind, FetchedBody) -> io::Result<()>,
    ) -> io::Result<()> {
        let size_check = &size_check;
        let responses =
            self.runtime
                .block_on(futures_util::future::join_all(requests.into_iter().map(
                    |(id, kind, key)| async move {
                        let Some(response) = self.start_get(&key).await? else {
                            if mode == ObjectReadMode::Repository && kind == Kind::Blob {
                                return Ok((id, kind, None));
                            }
                            return Err(missing("S3 remote object is missing"));
                        };
                        if response.meta.size > MAX_OBJECT as u64 {
                            return Err(invalid("S3 response exceeds its transfer limit"));
                        }
                        size_check(id, response.meta.size)?;
                        Ok::<_, io::Error>((id, kind, Some(response)))
                    },
                )));
        let mut batch = Vec::new();
        let mut bytes = 0;
        let flush = |items: Vec<(ObjectId, Kind, GetResult)>,
                     install: &mut dyn FnMut(ObjectId, Kind, FetchedBody) -> io::Result<()>|
         -> io::Result<()> {
            let data =
                self.runtime
                    .block_on(futures_util::future::join_all(items.into_iter().map(
                        |(id, kind, response)| async move {
                            let result = Self::read_response(response, MAX_OBJECT).await?;
                            Ok::<_, io::Error>((id, kind, result.bytes))
                        },
                    )));
            for result in data {
                let (id, kind, bytes) = result?;
                install(id, kind, FetchedBody::Buffered(bytes))?;
            }
            Ok(())
        };
        for result in responses {
            let (id, kind, response) = result?;
            let Some(response) = response else {
                if !batch.is_empty() {
                    flush(std::mem::take(&mut batch), &mut install)?;
                    bytes = 0;
                }
                install(id, kind, FetchedBody::Segmented)?;
                continue;
            };
            let size = response.meta.size as usize;
            if mode != ObjectReadMode::Buffered && kind == Kind::Blob && size > TRANSFER_BATCH_BYTES
            {
                if !batch.is_empty() {
                    flush(std::mem::take(&mut batch), &mut install)?;
                    bytes = 0;
                }
                install(id, kind, FetchedBody::RawStream(Box::new(response)))?;
                continue;
            }
            if !batch.is_empty() && bytes + size > TRANSFER_BATCH_BYTES {
                flush(std::mem::take(&mut batch), &mut install)?;
                bytes = 0;
            }
            bytes += size;
            batch.push((id, kind, response));
        }
        if !batch.is_empty() {
            flush(batch, &mut install)?;
        }
        Ok(())
    }

    fn require_conditional_puts(&self) -> io::Result<()> {
        // Each probe owns its fresh key. Both guards are checked against real
        // reads, so a provider that ignores conditional headers cannot qualify.
        let key = self.key(&format!("probes/{}", Uuid::new_v4()))?;
        self.put(&key, b"ravel-conditional-v1".to_vec(), PutMode::Create)?;
        let result = (|| {
            let initial = self
                .get(&key, MAX_CONTROL)?
                .ok_or_else(|| invalid("S3 conditional probe was not visible"))?;
            if initial.bytes != b"ravel-conditional-v1" || initial.version.e_tag.is_none() {
                return Err(invalid("S3 conditional probe lacks a readable ETag"));
            }
            expect_precondition(self.put(&key, b"should-not-overwrite".to_vec(), PutMode::Create))?;
            self.put(
                &key,
                b"ravel-conditional-v2".to_vec(),
                PutMode::Update(initial.version.clone()),
            )?;
            expect_precondition(self.put(
                &key,
                b"stale-writer".to_vec(),
                PutMode::Update(initial.version),
            ))?;
            let updated = self
                .get(&key, MAX_CONTROL)?
                .ok_or_else(|| invalid("S3 updated probe was not visible"))?;
            if updated.bytes != b"ravel-conditional-v2" {
                return Err(invalid("S3 conditional probe contents were not preserved"));
            }
            Ok(())
        })();
        // Always use a new namespace key. Do not require bucket-wide Delete
        // permission to publish refs: retain this tiny probe if deletion fails.
        let _ = self.runtime.block_on(self.store.delete(&key));
        result
    }
}

impl S3Remote {
    pub fn initialize(config: &S3Config<'_>) -> io::Result<Self> {
        Self::create(Transport::s3(config)?)
    }
    pub fn initialize_wide(config: &S3Config<'_>) -> io::Result<Self> {
        Self::create_with_profile(Transport::s3(config)?, SegmentProfile::Wide)
    }
    pub fn open(config: &S3Config<'_>) -> io::Result<Self> {
        Self::connect(Transport::s3(config)?)
    }
    fn create(transport: Transport) -> io::Result<Self> {
        Self::create_with_profile(transport, SegmentProfile::Standard)
    }

    fn create_with_profile(transport: Transport, profile: SegmentProfile) -> io::Result<Self> {
        transport.require_conditional_puts()?;
        let id = Uuid::new_v4();
        let key = transport.key("remote.json")?;
        transport.put(
            &key,
            encode(&RemoteMarker {
                schema: profile.schema(),
                remote: id,
            })?,
            PutMode::Create,
        )?;
        Ok(Self {
            transport,
            id,
            profile,
            repository_byte_budget: None,
            project_byte_budget: None,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
        })
    }
    fn connect(transport: Transport) -> io::Result<Self> {
        let key = transport.key("remote.json")?;
        let raw = transport
            .get(&key, MAX_CONTROL)?
            .ok_or_else(|| missing("S3 prefix has no Ravel remote"))?;
        let marker: RemoteMarker = decode(&raw.bytes)?;
        let profile = match marker.schema {
            1 => SegmentProfile::Standard,
            2 => SegmentProfile::Wide,
            _ => return Err(invalid("unsupported S3 remote marker")),
        };
        if marker.remote.is_nil() {
            return Err(invalid("unsupported S3 remote marker"));
        }
        Ok(Self {
            transport,
            id: marker.remote,
            profile,
            repository_byte_budget: None,
            project_byte_budget: None,
            release_transfer_byte_budget: None,
            resume_budget: Default::default(),
        })
    }
    /// Override only the standalone repository transfer budget. Project,
    /// artifact, release, and per-Blob wire limits are not changed.
    pub fn with_repository_byte_budget(mut self, budget: Option<u64>) -> Self {
        self.repository_byte_budget = budget;
        self
    }

    fn charge_repository_bytes(&self, total: &mut u64, length: u64) -> io::Result<()> {
        let Some(cap) = self.repository_byte_budget else {
            return budget(total, length);
        };
        *total = total
            .checked_add(length)
            .filter(|n| *n <= cap)
            .ok_or_else(|| invalid("S3 repository transfer exceeds its byte budget"))?;
        Ok(())
    }

    /// Admit a larger exact S3 Project bank without changing any per-object
    /// wire rules or authorizing repository and release transfers.
    pub fn with_project_byte_budget(mut self, budget: Option<u64>) -> Self {
        self.project_byte_budget = budget;
        self
    }

    /// Bound only sealed release transport; does not grant artifact, source,
    /// repository or Project admission. The default remains 2 GiB.
    pub fn with_release_transfer_byte_budget(mut self, bytes: Option<u64>) -> Self {
        self.release_transfer_byte_budget = bytes;
        self
    }

    fn release_transfer_byte_limit(&self) -> u64 {
        self.release_transfer_byte_budget.unwrap_or(MAX_TOTAL)
    }

    /// Override only private verified part retention. This never authorizes
    /// additional decoded transfer bytes or any new remote access.
    pub fn with_resume_byte_budget(mut self, bytes: Option<u64>) -> Self {
        self.resume_budget = self.resume_budget.with_byte_limit(bytes);
        self
    }

    /// Use a caller-selected, exact existing resume seed without retaining
    /// downloads or creating a durable writer lease. Missing parts are still
    /// obtained and verified using the same explicit provider request.
    pub fn with_read_only_resume(mut self, read_only: bool) -> Self {
        self.resume_budget = self.resume_budget.with_read_only(read_only);
        self
    }

    pub fn segment_profile(&self) -> SegmentProfile {
        self.profile
    }
    fn segmented_blob_budget(&self) -> u64 {
        self.profile.primary_blob_budget()
    }
    pub fn id(&self) -> Uuid {
        self.id
    }

    fn read_ref(&self, branch: &BranchName) -> io::Result<Option<RemoteRef>> {
        self.transport.runtime.block_on(self.read_ref_async(branch))
    }

    async fn read_ref_async(&self, branch: &BranchName) -> io::Result<Option<RemoteRef>> {
        let key = self.transport.key(&format!("refs/{}", branch.as_str()))?;
        let Some(raw) = self.transport.get_async(&key, MAX_CONTROL).await? else {
            return Ok(None);
        };
        let record: RefRecord = decode(&raw.bytes)?;
        let head = record.head.parse().map_err(io::Error::other)?;
        if record.generation.is_nil() || record.source.is_nil() {
            return Err(invalid("S3 ref has invalid provenance"));
        }
        Ok(Some(RemoteRef {
            record,
            head,
            version: raw.version,
        }))
    }

    /// Read just the named remote ref; do not list branches or download any objects.
    pub fn head(&self, branch: &BranchName) -> io::Result<Option<ObjectId>> {
        Ok(self.read_ref(branch)?.map(|reference| reference.head))
    }

    pub fn branches(&self) -> io::Result<Vec<(BranchName, ObjectId)>> {
        self.branches_with_width(TRANSFER_BATCH_OBJECTS)
    }

    fn branches_with_width(&self, width: usize) -> io::Result<Vec<(BranchName, ObjectId)>> {
        let prefix = self.transport.key("refs")?;
        let keys = self.transport.branch_names(&prefix)?;
        self.resolve_listed_refs(keys, width)
    }

    fn resolve_listed_refs(
        &self,
        keys: Vec<BranchName>,
        width: usize,
    ) -> io::Result<Vec<(BranchName, ObjectId)>> {
        if width == 1 || keys.len() < 2 {
            let mut result = Vec::new();
            for name in keys {
                if let Some(observed) = self.read_ref(&name)? {
                    result.push((name, observed.head));
                }
            }
            return Ok(result);
        }
        let mut result = Vec::with_capacity(keys.len());
        // Preserve sorted order and the existing deletion-during-listing
        // policy. Invalid data in any listed ref still fails the whole result.
        for chunk in keys.chunks(width) {
            let read = self
                .transport
                .runtime
                .block_on(futures_util::future::join_all(
                    chunk.iter().map(|name| self.read_ref_async(name)),
                ));
            for (name, observed) in chunk.iter().zip(read) {
                if let Some(found) = observed? {
                    result.push((name.clone(), found.head));
                }
            }
        }
        Ok(result)
    }

    pub fn push(
        &self,
        repo: &Repository,
        revision: &Revision,
        branch: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        self.push_with(repo, revision, branch, expected, || {})
    }
    fn push_with(
        &self,
        repo: &Repository,
        revision: &Revision,
        branch: &BranchName,
        expected: Option<ObjectId>,
        before_publish: impl FnOnce(),
    ) -> io::Result<BundleReceipt> {
        let old = self.read_ref(branch)?;
        if old.as_ref().map(|r| r.head) != expected {
            return Err(stale("S3 ref does not match the expected head"));
        }
        let head = repo.inspect_revision(revision)?.id;
        if let Some(base) = expected {
            if base != head && repo.commit_merge_bases(base, head)?.as_slice() != [base] {
                return Err(stale(
                    "S3 push requires a fast-forward of the exact expected head",
                ));
            }
        }
        let mode = match old {
            Some(old) => {
                if old.version.e_tag.is_none() {
                    return Err(invalid("S3 ref lacks an ETag for compare-and-swap"));
                }
                PutMode::Update(old.version)
            }
            None => PutMode::Create,
        };
        if expected != Some(head) {
            self.transport.require_conditional_puts()?;
        }
        let closure = bundle::closure_many(repo, &[head])?;
        let mut bytes = 0;
        let mut transferred = 0;
        let mut transferred_bytes = 0;
        let mut batch = Vec::with_capacity(TRANSFER_BATCH_OBJECTS);
        let mut batch_bytes = 0;
        let reconcile = expected == Some(head);
        for (&id, &kind) in &closure {
            let local = if kind == Kind::Blob {
                let length = repo.pool().blob_length(id)?;
                self.charge_repository_bytes(&mut bytes, length)?;
                if length > MAX_OBJECT as u64 {
                    if !batch.is_empty() {
                        let (objects, payload) = self
                            .transport
                            .confirm_batch(std::mem::take(&mut batch), reconcile)?;
                        transferred += objects;
                        transferred_bytes += payload;
                        batch_bytes = 0;
                    }
                    let (objects, payload) =
                        self.confirm_repository_segments(repo, id, length, reconcile)?;
                    transferred += objects;
                    transferred_bytes += payload;
                    continue;
                }
                encode_blob_sized(repo, id, length)?
            } else {
                let body = encode_object(repo, id, kind)?;
                self.charge_repository_bytes(&mut bytes, body.len() as u64)?;
                body
            };
            if !batch.is_empty()
                && (batch.len() == TRANSFER_BATCH_OBJECTS
                    || batch_bytes + local.len() > TRANSFER_BATCH_BYTES)
            {
                let (objects, payload) = self
                    .transport
                    .confirm_batch(std::mem::take(&mut batch), reconcile)?;
                transferred += objects;
                transferred_bytes += payload;
                batch_bytes = 0;
            }
            batch_bytes += local.len();
            let key = self.transport.key(&format!("objects/{id}"))?;
            batch.push((key, local));
        }
        if !batch.is_empty() {
            let (objects, payload) = self.transport.confirm_batch(batch, reconcile)?;
            transferred += objects;
            transferred_bytes += payload;
        }
        if expected != Some(head) {
            let key = self.transport.key(&format!("refs/{}", branch.as_str()))?;
            let record = RefRecord {
                head: head.to_string(),
                source: repo.info().id,
                generation: Uuid::new_v4(),
            };
            before_publish();
            self.transport.put(&key, encode(&record)?, mode)?;
        }
        Ok(receipt(
            repo.info().id,
            head,
            expected,
            transferred,
            transferred_bytes,
        ))
    }

    #[cfg(test)]
    fn push_project_archive(
        &self,
        project: &Project,
        source: &SnapshotSelector,
        branch: &BranchName,
    ) -> io::Result<()> {
        let snapshot = project.resolve_snapshot(source)?.id;
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("legacy.bundle");
        project.write_snapshot_bundle(&SnapshotSelector::Id(snapshot), &path)?;
        let data = crate::io::read_bounded(fs::File::open(path)?, MAX_OBJECT as u64)?;
        let digest = blob_id(&data);
        let key = self.transport.key(&format!("project-bundles/{digest}"))?;
        self.transport.put(&key, data, PutMode::Create)?;
        let id = project.info().id;
        let key = self
            .transport
            .key(&format!("projects/{id}/refs/{}", branch.as_str()))?;
        self.transport.put(
            &key,
            encode(&ProjectRef {
                generation: Uuid::new_v4(),
                project: id,
                snapshot: snapshot.to_string(),
                bundle: Some(digest.to_string()),
                bank: None,
            })?,
            PutMode::Create,
        )
    }

    pub fn clone_project(
        &self,
        project: Uuid,
        branch: &BranchName,
        into: &Path,
        reference: &BranchName,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.clone_project_at(project, branch, into, reference, None)
    }

    /// Restore only the optionally pinned exact Snapshot observed on the remote ref.
    pub fn clone_project_at(
        &self,
        project: Uuid,
        branch: &BranchName,
        into: &Path,
        reference: &BranchName,
        expected: Option<ObjectId>,
    ) -> io::Result<ProjectExchangeReceipt> {
        self.clone_project_inner(project, branch, into, reference, expected, None)
            .map(|(receipt, _)| receipt)
    }

    /// Reuse locally saved exact parts of an explicitly pinned Project bank.
    pub fn clone_project_resuming(
        &self,
        project: Uuid,
        branch: &BranchName,
        into: &Path,
        reference: &BranchName,
        resume_dir: &Path,
    ) -> io::Result<(ProjectExchangeReceipt, ResumePartStats)> {
        self.clone_project_resuming_at(project, branch, into, reference, None, resume_dir)
    }

    /// Reuse saved parts only after the optional exact Snapshot precondition.
    pub fn clone_project_resuming_at(
        &self,
        project: Uuid,
        branch: &BranchName,
        into: &Path,
        reference: &BranchName,
        expected: Option<ObjectId>,
        resume_dir: &Path,
    ) -> io::Result<(ProjectExchangeReceipt, ResumePartStats)> {
        let (receipt, stats) =
            self.clone_project_inner(project, branch, into, reference, expected, Some(resume_dir))?;
        Ok((
            receipt,
            stats.ok_or_else(|| invalid("resumable Project clone lost its part receipt"))?,
        ))
    }

    fn clone_project_inner(
        &self,
        project: Uuid,
        branch: &BranchName,
        into: &Path,
        reference: &BranchName,
        expected: Option<ObjectId>,
        resume_dir: Option<&Path>,
    ) -> io::Result<(ProjectExchangeReceipt, Option<ResumePartStats>)> {
        let (row, _) = self
            .read_project_ref(project, branch)?
            .ok_or_else(|| missing("S3 Project ref does not exist"))?;
        let snapshot: ObjectId = row.snapshot.parse().map_err(io::Error::other)?;
        crate::project_exchange::require_remote_project_snapshot(snapshot, expected)?;
        if let Some(bank) = &row.bank {
            return self.restore_project_object_bank(
                bank.parse().map_err(io::Error::other)?,
                project,
                snapshot,
                into,
                reference,
                resume_dir,
            );
        }
        if resume_dir.is_some() {
            return Err(invalid("Project S3 resume requires an object-bank ref"));
        }
        if self.project_byte_budget.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "an explicit S3 Project byte budget requires an object-bank ref",
            ));
        }
        let bundle: ObjectId = row
            .bundle
            .as_deref()
            .ok_or_else(|| invalid("missing S3 Project archive"))?
            .parse()
            .map_err(io::Error::other)?;
        let key = self.transport.key(&format!("project-bundles/{bundle}"))?;
        let bytes = self
            .transport
            .get(&key, MAX_OBJECT)?
            .ok_or_else(|| missing("S3 Project bundle is missing"))?
            .bytes;
        if blob_id(&bytes) != bundle {
            return Err(invalid("S3 Project bundle does not match its digest"));
        }
        let scratch = tempfile::tempdir()?;
        let file = scratch.path().join("project.bundle");
        fs::write(&file, bytes)?;
        Ok((
            restore_bound_snapshot(&file, into, reference, project, snapshot)?,
            None,
        ))
    }

    fn read_project_ref(
        &self,
        project: Uuid,
        branch: &BranchName,
    ) -> io::Result<Option<(ProjectRef, UpdateVersion)>> {
        self.transport
            .runtime
            .block_on(self.read_project_ref_async(project, branch))
    }

    async fn read_project_ref_async(
        &self,
        project: Uuid,
        branch: &BranchName,
    ) -> io::Result<Option<(ProjectRef, UpdateVersion)>> {
        let key = self
            .transport
            .key(&format!("projects/{project}/refs/{}", branch.as_str()))?;
        let Some(raw) = self.transport.get_async(&key, MAX_CONTROL).await? else {
            return Ok(None);
        };
        let row: ProjectRef = decode(&raw.bytes)?;
        if row.project != project
            || row.generation.is_nil()
            || row.snapshot.parse::<ObjectId>().is_err()
            || !match (&row.bundle, &row.bank) {
                (Some(id), None) | (None, Some(id)) => id.parse::<ObjectId>().is_ok(),
                _ => false,
            }
        {
            return Err(invalid("invalid S3 Project ref record"));
        }
        Ok(Some((row, raw.version)))
    }

    /// List checked Snapshot heads under one explicitly supplied Project ID.
    /// Project refs and ordinary repository refs are separate namespaces.
    pub fn project_branches(&self, project: Uuid) -> io::Result<Vec<(BranchName, ObjectId)>> {
        if project.is_nil() {
            return Err(invalid("S3 Project listing requires a non-nil Project ID"));
        }
        let prefix = self.transport.key(&format!("projects/{project}/refs"))?;
        let names = self.transport.branch_names(&prefix)?;
        self.resolve_project_refs(project, &names)
    }

    fn resolve_project_refs(
        &self,
        project: Uuid,
        names: &[BranchName],
    ) -> io::Result<Vec<(BranchName, ObjectId)>> {
        let mut rows = Vec::with_capacity(names.len());
        for batch in names.chunks(TRANSFER_BATCH_OBJECTS) {
            let responses = self
                .transport
                .runtime
                .block_on(futures_util::future::join_all(
                    batch
                        .iter()
                        .map(|name| self.read_project_ref_async(project, name)),
                ));
            for (branch, presence) in batch.iter().zip(responses) {
                if let Some((head, _)) = presence? {
                    rows.push((
                        branch.clone(),
                        head.snapshot.parse().map_err(io::Error::other)?,
                    ));
                }
            }
        }
        Ok(rows)
    }

    pub fn fetch(
        &self,
        branch: &BranchName,
        repo: &Repository,
        into: &BranchName,
        base: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        self.fetch_at(branch, repo, into, base, None)
    }

    pub fn fetch_at(
        &self,
        branch: &BranchName,
        repo: &Repository,
        into: &BranchName,
        base: Option<ObjectId>,
        expected: Option<ObjectId>,
    ) -> io::Result<BundleReceipt> {
        Ok(self
            .fetch_with_stage(branch, repo, into, base, expected, None)?
            .0)
    }

    pub fn fetch_resuming_at(
        &self,
        branch: &BranchName,
        repo: &Repository,
        into: &BranchName,
        base: Option<ObjectId>,
        expected: ObjectId,
        resume: &Path,
    ) -> io::Result<(BundleReceipt, ResumePartStats)> {
        let (transfer, stats) =
            self.fetch_with_stage(branch, repo, into, base, Some(expected), Some(resume))?;
        Ok((
            transfer,
            stats.ok_or_else(|| invalid("S3 fetch lost the exact part stage"))?,
        ))
    }

    fn fetch_with_stage(
        &self,
        branch: &BranchName,
        repo: &Repository,
        into: &BranchName,
        base: Option<ObjectId>,
        expected: Option<ObjectId>,
        resume: Option<&Path>,
    ) -> io::Result<(BundleReceipt, Option<ResumePartStats>)> {
        use resume::{PartStage, RepositoryResumePin, require_independent_paths};
        if repo.current_branch()? == *into || repo.read_branch(into)?.is_some() {
            return Err(invalid("S3 fetch requires a new inactive branch"));
        }
        let tip = self.tip(branch)?;
        crate::local_remote::require_remote_commit(tip.head, expected)?;
        if let Some(stage) = resume {
            require_independent_paths(&repo.info().root, stage)?;
        }
        let stage = resume
            .map(|path| {
                PartStage::open_repository(
                    path,
                    &RepositoryResumePin::new(self.id, branch, &tip),
                    self.resume_budget,
                )
            })
            .transpose()?;
        let downloaded = self.materialize_objects(&tip, repo, base, stage.as_ref())?;
        bundle::publish_tracking(repo, into, tip.head)?;
        Ok((downloaded, stage.as_ref().map(PartStage::stats)))
    }

    pub fn clone_to(&self, branch: &BranchName, into: &Path) -> io::Result<BundleReceipt> {
        self.clone_to_at(branch, None, into)
    }

    /// Clone only the optionally pinned Commit observed on the named ref.
    pub fn clone_to_at(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
    ) -> io::Result<BundleReceipt> {
        Ok(self
            .clone_to_with_stage(branch, expected, into, None, true)?
            .0)
    }

    /// Reuse only independently checked segmented parts from the exact
    /// observed ref. The final repository is still privately built and verified.
    pub fn clone_to_resuming(
        &self,
        branch: &BranchName,
        into: &Path,
        stage: &Path,
    ) -> io::Result<(BundleReceipt, ResumePartStats)> {
        self.clone_to_resuming_at(branch, None, into, stage)
    }

    /// Refuse a stale expected Commit before opening any recovery state.
    pub fn clone_to_resuming_at(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        stage: &Path,
    ) -> io::Result<(BundleReceipt, ResumePartStats)> {
        let (receipt, stats) =
            self.clone_to_with_stage(branch, expected, into, Some(stage), true)?;
        Ok((
            receipt,
            stats.ok_or_else(|| invalid("repository clone lost its resume stage"))?,
        ))
    }

    /// Publish verified history, optionally as a checked working checkout.
    /// Supplying a resume directory does not change the selected object graph.
    pub fn clone_to_with_stage(
        &self,
        branch: &BranchName,
        expected: Option<ObjectId>,
        into: &Path,
        resume: Option<&Path>,
        checkout: bool,
    ) -> io::Result<(BundleReceipt, Option<ResumePartStats>)> {
        use resume::{PartStage, RepositoryResumePin, require_independent_paths};
        crate::local_remote::require_clone_profile(checkout)?;
        if let Some(stage) = resume {
            require_independent_paths(into, stage)?;
        }
        let tip = self.tip(branch)?;
        crate::local_remote::require_remote_commit(tip.head, expected)?;
        let scratch = crate::local_remote::clone_stage(into)?;
        let stage = resume
            .map(|path| {
                PartStage::open_repository(
                    path,
                    &RepositoryResumePin::new(self.id, branch, &tip),
                    self.resume_budget,
                )
            })
            .transpose()?;
        let native = scratch.path().join("native");
        fs::create_dir(&native)?;
        let repo = Repository::initialize(&native)?;
        let downloaded = self.materialize_objects(&tip, &repo, None, stage.as_ref())?;
        bundle::publish(
            &repo,
            &"main".parse().map_err(io::Error::other)?,
            None,
            tip.head,
        )?;
        crate::local_remote::publish_complete_clone(
            repo,
            tip.head,
            &scratch,
            into,
            checkout,
            || {},
        )?;
        Ok((downloaded, stage.as_ref().map(PartStage::stats)))
    }
    #[cfg(any(unix, windows))]
    pub fn pull_fast_forward(
        &self,
        branch: &BranchName,
        repo: &Repository,
    ) -> io::Result<ObjectId> {
        self.pull_fast_forward_at(branch, repo, None)
    }

    #[cfg(any(unix, windows))]
    pub fn pull_fast_forward_at(
        &self,
        branch: &BranchName,
        repo: &Repository,
        expected: Option<ObjectId>,
    ) -> io::Result<ObjectId> {
        let tip = self.tip(branch)?;
        crate::local_remote::require_remote_commit(tip.head, expected)?;
        let active = repo.current_branch()?;
        let base = repo.read_branch(&active)?;
        self.materialize_objects(&tip, repo, base, None)?;
        if base != Some(tip.head) {
            let intent = repo.record_advance_intent(&active, base, tip.head)?;
            repo.apply_pending_switch(intent)?;
        }
        Ok(tip.head)
    }
    fn tip(&self, branch: &BranchName) -> io::Result<RemoteRef> {
        self.read_ref(branch)?
            .ok_or_else(|| missing("S3 remote branch does not exist"))
    }

    fn materialize_objects(
        &self,
        tip: &RemoteRef,
        repo: &Repository,
        base: Option<ObjectId>,
        stage: Option<&resume::PartStage>,
    ) -> io::Result<BundleReceipt> {
        // Local base closure is independently verified before treating it as
        // already present. All downloaded bytes are checked by native identity.
        let before = if let Some(id) = base {
            bundle::closure_verified(repo, id)?
        } else {
            BTreeMap::new()
        };
        let mut pending = vec![(tip.head, Kind::Commit)];
        let mut received = BTreeMap::new();
        let bytes = Cell::new(0);
        while !pending.is_empty() {
            let mut ready = BTreeMap::new();
            let mut requests = Vec::with_capacity(TRANSFER_BATCH_OBJECTS);
            while requests.len() < TRANSFER_BATCH_OBJECTS {
                let Some((id, kind)) = pending.pop() else {
                    break;
                };
                if let Some(previous) = before
                    .get(&id)
                    .or_else(|| received.get(&id))
                    .or_else(|| ready.get(&id))
                {
                    if *previous != kind {
                        return Err(invalid("S3 graph uses one object as multiple kinds"));
                    }
                    continue;
                }
                if received.len() + requests.len() >= MAX_COUNT || pending.len() >= MAX_COUNT {
                    return Err(invalid("S3 object graph exceeds validation limits"));
                }
                let key = self.transport.key(&format!("objects/{id}"))?;
                ready.insert(id, kind);
                requests.push((id, kind, key));
            }
            self.transport.fetch_objects_inner(
                requests,
                |_, declared| {
                    // All raw headers in this batch are charged before the
                    // corresponding response bodies are consumed.
                    let mut admitted = bytes.get();
                    self.charge_repository_bytes(&mut admitted, declared)?;
                    bytes.set(admitted);
                    Ok(())
                },
                ObjectReadMode::Repository,
                |id, kind, data| {
                    let data = match data {
                        FetchedBody::Buffered(data) => data,
                        FetchedBody::RawStream(response) => {
                            let (size, reader) = self.transport.raw_blob_reader(*response)?;
                            repo.pool().put_blob_expected(reader, size, id)?;
                            received.insert(id, kind);
                            return Ok(());
                        }
                        FetchedBody::Segmented => {
                            let mut admitted = bytes.get();
                            self.install_repository_segments(repo, id, &mut admitted, stage)?;
                            bytes.set(admitted);
                            received.insert(id, kind);
                            return Ok(());
                        }
                    };
                    let stored = if kind == Kind::Blob {
                        repo.pool()
                            .put_blob_expected(data.as_slice(), data.len() as u64, id)?
                    } else {
                        let object =
                            MetadataObject::decode(kind, &data).map_err(io::Error::other)?;
                        if object.canonical().map_err(io::Error::other)? != data {
                            return Err(invalid("S3 metadata bytes are not canonical"));
                        }
                        let stored = repo.pool().put_metadata_expected(&object, id)?;
                        if stored != id {
                            return Err(invalid(
                                "S3 metadata does not match the declared object identity",
                            ));
                        }
                        match object {
                            MetadataObject::Commit(c) => {
                                pending.push((c.root, Kind::Tree));
                                pending.extend(c.parents.into_iter().map(|id| (id, Kind::Commit)));
                            }
                            MetadataObject::Tree(entries) => {
                                pending.extend(entries.into_iter().map(|e| {
                                    (
                                        e.child,
                                        if e.mode == Mode::Directory {
                                            Kind::Tree
                                        } else {
                                            Kind::Blob
                                        },
                                    )
                                }))
                            }
                            MetadataObject::Tag(_) => {
                                return Err(invalid(
                                    "S3 commit closure unexpectedly contains a tag",
                                ));
                            }
                        }
                        stored
                    };
                    if stored != id {
                        return Err(invalid(
                            "S3 object bytes do not match the declared identity",
                        ));
                    }
                    received.insert(id, kind);
                    Ok(())
                },
            )?;
        }
        if let Some(base) = base {
            if base != tip.head && repo.commit_merge_bases(base, tip.head)?.as_slice() != [base] {
                return Err(stale(
                    "S3 transfer target is not a fast-forward of the expected base",
                ));
            }
        }
        let mut closure = bundle::closure_many(repo, &[tip.head])?;
        closure.retain(|id, _| !before.contains_key(id));
        if received != closure {
            return Err(invalid("S3 transfer did not retrieve the exact closure"));
        }
        Ok(receipt(
            tip.record.source,
            tip.head,
            base,
            received.len(),
            bytes.get(),
        ))
    }
}

fn encode_object(repo: &Repository, id: ObjectId, kind: Kind) -> io::Result<Vec<u8>> {
    if kind == Kind::Blob {
        encode_blob_sized(repo, id, repo.pool().blob_length(id)?)
    } else {
        let bytes = repo
            .pool()
            .get_metadata(id, kind)?
            .canonical()
            .map_err(io::Error::other)?;
        if bytes.len() > MAX_OBJECT {
            return Err(invalid("S3 metadata exceeds its byte limit"));
        }
        Ok(bytes)
    }
}
fn encode_blob_sized(repo: &Repository, id: ObjectId, len: u64) -> io::Result<Vec<u8>> {
    if len > MAX_OBJECT as u64 {
        return Err(invalid("S3 single-object profile is limited to 64 MiB"));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    repo.pool().copy_blob_sized(id, len, &mut bytes)?;
    Ok(bytes)
}

fn receipt(
    source_repository: Uuid,
    head: ObjectId,
    base: Option<ObjectId>,
    objects: usize,
    payload_bytes: u64,
) -> BundleReceipt {
    BundleReceipt {
        source_repository,
        commit: head.to_string(),
        base: base.map(|id| id.to_string()),
        objects,
        payload_bytes,
    }
}
fn budget(total: &mut u64, len: u64) -> io::Result<()> {
    *total = total
        .checked_add(len)
        .filter(|n| *n <= MAX_TOTAL)
        .ok_or_else(|| invalid("S3 transfer exceeds total byte limit"))?;
    Ok(())
}
fn safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(io::Error::other)
}
fn decode<T: Serialize + serde::de::DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    let value = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    crate::io::require_canonical_json(&value, bytes, "S3 control object is not canonical")?;
    Ok(value)
}

fn expect_precondition(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
        Err(e) => Err(e),
        Ok(()) => Err(invalid(
            "S3 endpoint ignored a conditional write; ref writes refused",
        )),
    }
}
fn provider(error: object_store::Error) -> io::Error {
    // Provider errors can contain URLs and headers. Do not print secrets.
    match error {
        object_store::Error::AlreadyExists { .. } | object_store::Error::Precondition { .. } => {
            stale("S3 precondition failed; no unconditional retry")
        }
        object_store::Error::NotFound { .. } => missing("S3 object was not found"),
        object_store::Error::PermissionDenied { .. }
        | object_store::Error::Unauthenticated { .. } => io::Error::new(
            io::ErrorKind::PermissionDenied,
            "S3 authentication or permissions were refused",
        ),
        _ => io::Error::other(
            "S3 provider request failed; check endpoint, credentials and conditional-write support",
        ),
    }
}
fn invalid(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}
fn missing(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, s)
}
fn stale(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, s)
}

#[cfg(test)]
mod tests {

    #[test]
    fn raw_receive_stream_checks_boundaries_before_accepting_eof() {
        use std::io::Read;
        let collect = |length, chunks: &[&[u8]]| {
            let mut chunks = chunks.iter().copied();
            let mut reader = checked_remote_reader(length, || Ok(chunks.next()));
            let mut data = Vec::new();
            let mut piece = [0; 2];
            loop {
                let read = reader.read(&mut piece)?;
                if read == 0 {
                    break;
                }
                data.extend_from_slice(&piece[..read]);
            }
            Ok::<_, io::Error>(data)
        };
        assert_eq!(collect(5, &[b"", b"a", b"bcde", b""]).unwrap(), b"abcde");
        assert!(
            collect(5, &[b"", b"a", b"bcd"])
                .unwrap_err()
                .to_string()
                .contains("shorter")
        );
        assert!(
            collect(5, &[b"abcde", b"f"])
                .unwrap_err()
                .to_string()
                .contains("exceeds")
        );
        assert!(
            collect(5, &[b"abcdezz"])
                .unwrap_err()
                .to_string()
                .contains("exceeds")
        );
        assert!(collect(0, &[b""]).unwrap().is_empty());
    }

    use super::*;
    use object_store::memory::InMemory;
    use std::sync::{Arc, mpsc};

    fn transport(shared: &Arc<dyn ObjectStore>) -> Transport {
        Transport {
            store: Box::new(shared.clone()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("fixtures/repo").unwrap(),
        }
    }

    fn new_repo(root: &Path, name: &str) -> Repository {
        let path = root.join(name);
        fs::create_dir(&path).unwrap();
        Repository::initialize(&path).unwrap()
    }
    fn commit(repo: &Repository, bytes: &[u8]) -> ObjectId {
        fs::write(repo.info().root.join("note"), bytes).unwrap();
        repo.stage_files(vec!["note".parse().unwrap()]).unwrap();
        repo.commit_staged(
            &"main".parse().unwrap(),
            crate::format::Identity {
                name: b"A".to_vec(),
                email: b"a@example.test".to_vec(),
                seconds: 1,
                offset_minutes: 0,
            },
            bytes.to_vec(),
        )
        .unwrap()
    }

    #[test]
    fn large_canonical_controls_keep_exact_json_encoding_requirements() {
        let text = format!("{}\n\t猫", "a".repeat(crate::io::TILED_JSON_MIN + 13));
        let canonical = encode(&text).unwrap();
        assert_eq!(decode::<String>(&canonical).unwrap(), text);
        let mut trailing = canonical.clone();
        trailing.extend_from_slice(b" \n");
        assert_eq!(
            decode::<String>(&trailing).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let mut alternate = Vec::from(&canonical[..1]);
        alternate.extend_from_slice(br"\u0061");
        alternate.extend_from_slice(&canonical[2..]);
        assert_eq!(serde_json::from_slice::<String>(&alternate).unwrap(), text);
        assert!(decode::<String>(&alternate).is_err());
        assert!(
            crate::io::require_canonical_json(
                &text,
                &canonical[..canonical.len() - 1],
                "S3 control object is not canonical"
            )
            .is_err()
        );
        assert_eq!(decode::<String>(br#""small""#).unwrap(), "small");
    }

    #[test]
    fn standalone_repository_budget_is_independent_for_upload_and_receive() {
        let t = tempfile::tempdir().unwrap();
        let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let mut remote = S3Remote::create_with_profile(transport(&objects), SegmentProfile::Wide)
            .unwrap()
            .with_repository_byte_budget(Some(1));
        let main = "main".parse().unwrap();
        let incoming = "incoming".parse().unwrap();
        let source = new_repo(t.path(), "budget-source");
        let tip = commit(&source, &vec![42; 128 << 10]);
        assert!(
            remote
                .push(&source, &Revision::Current, &main, None)
                .is_err()
        );
        assert!(remote.head(&main).unwrap().is_none());
        remote = remote.with_repository_byte_budget(None);
        let pushed = remote
            .push(&source, &Revision::Current, &main, None)
            .unwrap();
        let exact = pushed.payload_bytes;
        assert_eq!(remote.head(&main).unwrap(), Some(tip));

        let target = new_repo(t.path(), "budget-target");
        let destination = t.path().join("budget-clone");
        remote = remote.with_repository_byte_budget(Some(exact - 1));
        assert!(
            remote
                .fetch_at(&main, &target, &incoming, None, Some(tip))
                .is_err()
        );
        assert!(target.read_branch(&incoming).unwrap().is_none());
        assert!(remote.clone_to_at(&main, Some(tip), &destination).is_err());
        assert!(!destination.exists());
        assert_eq!(remote.head(&main).unwrap(), Some(tip));
        assert_eq!(remote.segment_profile(), SegmentProfile::Wide);

        remote = remote.with_repository_byte_budget(Some(exact));
        let read = remote
            .fetch_at(&main, &target, &incoming, None, Some(tip))
            .unwrap();
        assert_eq!(read.payload_bytes, exact);
        assert_eq!(target.read_branch(&incoming).unwrap(), Some(tip));
        let cloned = remote.clone_to_at(&main, Some(tip), &destination).unwrap();
        assert_eq!(cloned.payload_bytes, exact);
        let native = Repository::open(&destination).unwrap();
        assert_eq!(native.read_branch(&main).unwrap(), Some(tip));
        assert!(native.verify(true).unwrap().deep);
    }

    #[test]
    fn s3_object_store_transfers_exact_incremental_closure_and_never_publishes_corrupt_bytes() {
        let t = tempfile::tempdir().unwrap();
        let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let first = S3Remote::create(transport(&objects)).unwrap();
        let remote = S3Remote::connect(transport(&objects)).unwrap();
        assert_eq!(first.id(), remote.id());
        let source = new_repo(t.path(), "source");
        let branch: BranchName = "main".parse().unwrap();
        let base = commit(&source, b"base");
        let pushed = remote
            .push(&source, &Revision::Current, &branch, None)
            .unwrap();
        assert_eq!(pushed.objects, 3);
        assert_eq!(remote.branches().unwrap(), [(branch.clone(), base)]);
        let cloned = t.path().join("clone");
        remote.clone_to(&branch, &cloned).unwrap();
        let repo = Repository::open(&cloned).unwrap();
        assert_eq!(fs::read(cloned.join("note")).unwrap(), b"base");
        let next = commit(&source, b"after");
        assert!(
            remote
                .push(&source, &Revision::Current, &branch, None)
                .is_err()
        );
        assert_eq!(
            remote
                .push(&source, &Revision::Current, &branch, Some(base))
                .unwrap()
                .objects,
            3
        );
        let got = remote
            .fetch(&branch, &repo, &"tracking".parse().unwrap(), Some(base))
            .unwrap();
        assert_eq!(got.objects, 3);
        assert_eq!(
            repo.read_branch(&"tracking".parse().unwrap()).unwrap(),
            Some(next)
        );
        assert_eq!(repo.read_branch(&branch).unwrap(), Some(base));
        assert_eq!(fs::read(cloned.join("note")).unwrap(), b"base");
        #[cfg(unix)]
        {
            fs::write(cloned.join("note"), b"dirty").unwrap();
            assert!(remote.pull_fast_forward(&branch, &repo).is_err());
            assert_eq!(fs::read(cloned.join("note")).unwrap(), b"dirty");
            fs::write(cloned.join("note"), b"base").unwrap();
            assert_eq!(remote.pull_fast_forward(&branch, &repo).unwrap(), next);
            assert_eq!(fs::read(cloned.join("note")).unwrap(), b"after");
        }
        let blob = crate::object::blob_id(b"after");
        let key = remote.transport.key(&format!("objects/{blob}")).unwrap();
        remote
            .transport
            .put(&key, b"corrupt".to_vec(), PutMode::Overwrite)
            .unwrap();
        let victim = new_repo(t.path(), "verified-only");
        assert!(
            remote
                .fetch(&branch, &victim, &"rejected".parse().unwrap(), None)
                .is_err()
        );
        assert!(
            victim
                .read_branch(&"rejected".parse().unwrap())
                .unwrap()
                .is_none()
        );
        assert!(
            remote
                .push(&source, &Revision::Commit(next), &branch, Some(next))
                .is_err()
        );
    }

    #[test]
    fn interrupted_s3_publish_reuses_verified_objects_without_moving_the_old_head() {
        let t = tempfile::tempdir().unwrap();
        let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let remote = S3Remote::create(transport(&objects)).unwrap();
        let source = new_repo(t.path(), "source");
        let branch: BranchName = "main".parse().unwrap();
        let base = commit(&source, b"old");
        remote
            .push(&source, &Revision::Current, &branch, None)
            .unwrap();
        let head = commit(&source, b"new");
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            remote.push_with(&source, &Revision::Current, &branch, Some(base), || {
                panic!("cut after object transfer")
            })
        }));
        assert!(interrupted.is_err());
        assert_eq!(remote.branches().unwrap(), [(branch.clone(), base)]);
        let retry = remote
            .push(&source, &Revision::Current, &branch, Some(base))
            .unwrap();
        assert_eq!(retry.objects, 0);
        assert_eq!(retry.payload_bytes, 0);
        assert_eq!(remote.branches().unwrap(), [(branch, head)]);
    }

    #[test]
    fn s3_project_restore_requires_archive_identity_to_match_the_remote_pointer() {
        let t = tempfile::tempdir().unwrap();
        let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let remote = S3Remote::create(transport(&objects)).unwrap();
        let root = t.path().join("source");
        fs::create_dir(&root).unwrap();
        let project = Project::initialize(&root, "known").unwrap();
        let branch: BranchName = "main".parse().unwrap();
        let first = project
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let first = project.resume_snapshot(first.operation).unwrap();
        remote
            .push_project_archive(&project, &SnapshotSelector::Id(first.id), &branch)
            .unwrap();
        let (mut row, _) = remote
            .read_project_ref(project.info().id, &branch)
            .unwrap()
            .unwrap();
        let other = project
            .prepare_snapshot(&branch, Some(first.id), &BTreeMap::new())
            .unwrap();
        let other = project.resume_snapshot(other.operation).unwrap();
        // Test fixture binds a legitimate archive to the wrong history:
        // archive checksum alone must not authorize a different Snapshot.
        row.snapshot = other.id.to_string();
        let pointer = remote
            .transport
            .key(&format!("projects/{}/refs/main", project.info().id))
            .unwrap();
        remote
            .transport
            .put(&pointer, encode(&row).unwrap(), PutMode::Overwrite)
            .unwrap();
        let destination = t.path().join("rejected");
        assert!(
            remote
                .clone_project(project.info().id, &branch, &destination, &branch)
                .is_err()
        );
        assert!(!destination.exists());
    }

    #[test]
    fn s3_project_object_bank_reuses_verified_versions_and_refuses_missing_retained_records() {
        let t = tempfile::tempdir().unwrap();
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let remote = S3Remote::create(transport(&store)).unwrap();
        let a = new_repo(t.path(), "source-a");
        let b = new_repo(t.path(), "source-b");
        let branch: BranchName = "main".parse().unwrap();
        let retained = b"same canonical content in independent components";
        assert_eq!(commit(&a, retained), commit(&b, retained));
        let root = t.path().join("project");
        fs::create_dir(&root).unwrap();
        let project = Project::initialize(&root, "bank").unwrap();
        for (name, repo) in [("alpha", &a), ("beta", &b)] {
            project
                .add_component(
                    repo,
                    crate::project::ComponentSpec {
                        name: name.into(),
                        mount: name.into(),
                        role: "source".into(),
                        requires: vec![],
                    },
                )
                .unwrap();
        }
        let first = project
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let first = project.resume_snapshot(first.operation).unwrap();
        let base = remote
            .push_project(&project, &SnapshotSelector::Id(first.id), &branch, None)
            .unwrap();
        let receipt = base.object_transfer.unwrap();
        assert_eq!(base.objects, 6);
        assert_eq!(receipt.copied_records, 3);
        assert_eq!(receipt.provider_object_read_bytes, receipt.copied_bytes);

        let second_bytes = b"alpha changed independently";
        commit(&a, second_bytes);
        let second = project
            .prepare_snapshot(
                &branch,
                Some(first.id),
                &BTreeMap::from([("alpha".into(), Revision::Current)]),
            )
            .unwrap();
        let second = project.resume_snapshot(second.operation).unwrap();
        let transfer = remote
            .push_project(
                &project,
                &SnapshotSelector::Id(second.id),
                &branch,
                Some(first.id),
            )
            .unwrap();
        let counts = transfer.object_transfer.unwrap();
        assert_eq!(counts.copied_records, 3);
        assert_eq!(counts.verified_reused_records, 3);
        assert_eq!(counts.provider_head_reuses, 3);
        assert_eq!(counts.provider_object_read_bytes, counts.copied_bytes);
        let earlier = remote
            .read_project_ref(project.info().id, &branch)
            .unwrap()
            .unwrap()
            .0;
        let repeat = remote
            .push_project(
                &project,
                &SnapshotSelector::Id(second.id),
                &branch,
                Some(second.id),
            )
            .unwrap();
        let repeat = repeat.object_transfer.unwrap();
        assert_eq!(repeat.provider_head_reuses, 6);
        assert_eq!(repeat.copied_bytes, 0);
        assert_eq!(repeat.provider_object_read_bytes, 0);
        assert_eq!(
            remote
                .read_project_ref(project.info().id, &branch)
                .unwrap()
                .unwrap()
                .0
                .generation,
            earlier.generation
        );

        let replica_path = t.path().join("replica");
        remote
            .clone_project(
                project.info().id,
                &branch,
                &replica_path,
                &"incoming".parse().unwrap(),
            )
            .unwrap();
        let replica = Project::open(&replica_path).unwrap();
        let files = t.path().join("files");
        replica
            .materialize_snapshot(&SnapshotSelector::Id(second.id), &files)
            .unwrap();
        assert_eq!(fs::read(files.join("alpha/note")).unwrap(), second_bytes);
        assert_eq!(fs::read(files.join("beta/note")).unwrap(), retained);
        assert_eq!(
            replica.snapshot_ref(&"incoming".parse().unwrap()).unwrap(),
            Some(second.id)
        );

        commit(&a, b"pending third");
        let third = project
            .prepare_snapshot(
                &branch,
                Some(second.id),
                &BTreeMap::from([("alpha".into(), Revision::Current)]),
            )
            .unwrap();
        let third = project.resume_snapshot(third.operation).unwrap();
        let path = remote
            .transport
            .key(&format!("objects/{}", blob_id(retained)))
            .unwrap();
        remote
            .transport
            .runtime
            .block_on(store.delete(&path))
            .unwrap();
        let rejected = remote.push_project(
            &project,
            &SnapshotSelector::Id(third.id),
            &branch,
            Some(second.id),
        );
        assert!(rejected.is_err());
        assert_eq!(
            remote
                .read_project_ref(project.info().id, &branch)
                .unwrap()
                .unwrap()
                .0
                .snapshot,
            second.id.to_string()
        );
        let rejected_path = t.path().join("lost-retained");
        assert!(
            remote
                .clone_project(project.info().id, &branch, &rejected_path, &branch)
                .is_err()
        );
        assert!(!rejected_path.exists());

        remote
            .transport
            .put(&path, retained.to_vec(), PutMode::Create)
            .unwrap();
        let resumed = remote
            .push_project(
                &project,
                &SnapshotSelector::Id(third.id),
                &branch,
                Some(second.id),
            )
            .unwrap();
        assert_eq!(resumed.snapshot, third.id.to_string());
        // The re-created object has a new provider generation: compare the
        // actual bytes instead of silently applying the stale witness.
        let resumed = resumed.object_transfer.unwrap();
        assert!(resumed.provider_object_read_bytes >= retained.len() as u64);

        // Removing a unique sibling Tree must not force a full Project walk.
        // Selecting that sibling and restoring the whole Project still fail closed.
        let alpha_tip = a.inspect_revision(&Revision::Current).unwrap();
        let unique = remote
            .transport
            .key(&format!("objects/{}", alpha_tip.commit.root))
            .unwrap();
        remote
            .transport
            .runtime
            .block_on(store.delete(&unique))
            .unwrap();
        let selected = t.path().join("projected-beta");
        let receipt = remote
            .clone_project_component(project.info().id, &branch, "beta", &selected)
            .unwrap();
        assert_eq!(receipt.snapshot, third.id.to_string());
        assert_eq!(receipt.repository, b.info().id);
        assert_eq!(
            Repository::open(&selected)
                .unwrap()
                .verify(true)
                .unwrap()
                .objects
                .commits,
            1
        );
        let rejected = t.path().join("projected-alpha");
        assert!(
            remote
                .clone_project_component(project.info().id, &branch, "alpha", &rejected)
                .is_err()
        );
        assert!(!rejected.exists());
        let rejected = t.path().join("incomplete-project");
        assert!(
            remote
                .clone_project(project.info().id, &branch, &rejected, &branch)
                .is_err()
        );
        assert!(!rejected.exists());
    }

    #[test]
    fn s3_project_legacy_head_migrates_at_exact_snapshot_and_stale_publish_preserves_ref() {
        let t = tempfile::tempdir().unwrap();
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let remote = S3Remote::create(transport(&store)).unwrap();
        let branch: BranchName = "main".parse().unwrap();
        let repo = new_repo(t.path(), "component");
        commit(&repo, b"legacy contents");
        let root = t.path().join("legacy");
        fs::create_dir(&root).unwrap();
        let project = Project::initialize(&root, "legacy").unwrap();
        project
            .add_component(
                &repo,
                crate::project::ComponentSpec {
                    name: "app".into(),
                    mount: "app".into(),
                    role: "source".into(),
                    requires: vec![],
                },
            )
            .unwrap();
        let selection = project
            .prepare_snapshot(&branch, None, &BTreeMap::new())
            .unwrap();
        let first = project.resume_snapshot(selection.operation).unwrap();
        remote
            .push_project_archive(&project, &SnapshotSelector::Id(first.id), &branch)
            .unwrap();
        let legacy = remote
            .read_project_ref(project.info().id, &branch)
            .unwrap()
            .unwrap()
            .0;
        assert!(legacy.bundle.is_some() && legacy.bank.is_none());
        let historic = t.path().join("legacy-restored");
        remote
            .clone_project(project.info().id, &branch, &historic, &branch)
            .unwrap();

        let newer = remote
            .push_project(
                &project,
                &SnapshotSelector::Id(first.id),
                &branch,
                Some(first.id),
            )
            .unwrap();
        assert_eq!(newer.snapshot, first.id.to_string());
        let bank = remote
            .read_project_ref(project.info().id, &branch)
            .unwrap()
            .unwrap()
            .0;
        assert!(bank.bundle.is_none() && bank.bank.is_some());
        assert_ne!(bank.generation, legacy.generation);
        commit(&repo, b"post-migration");
        let second = project
            .prepare_snapshot(
                &branch,
                Some(first.id),
                &BTreeMap::from([("app".into(), Revision::Current)]),
            )
            .unwrap();
        let second = project.resume_snapshot(second.operation).unwrap();

        let interrupted = remote.push_project_bank_with(
            &project,
            &SnapshotSelector::Id(second.id),
            &branch,
            Some(first.id),
            || {
                let (mut current, observed) = remote
                    .read_project_ref(project.info().id, &branch)
                    .unwrap()
                    .unwrap();
                current.generation = Uuid::new_v4();
                let key = remote
                    .transport
                    .key(&format!("projects/{}/refs/main", project.info().id))
                    .unwrap();
                remote
                    .transport
                    .put(&key, encode(&current).unwrap(), PutMode::Update(observed))
                    .unwrap();
            },
        );
        assert_eq!(interrupted.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(
            remote
                .read_project_ref(project.info().id, &branch)
                .unwrap()
                .unwrap()
                .0
                .snapshot,
            first.id.to_string()
        );
        let retried = remote
            .push_project(
                &project,
                &SnapshotSelector::Id(second.id),
                &branch,
                Some(first.id),
            )
            .unwrap();
        assert_eq!(retried.snapshot, second.id.to_string());
        assert_eq!(retried.object_transfer.unwrap().copied_records, 0);
    }

    #[test]
    fn competing_s3_writers_observing_one_version_cannot_both_publish() {
        let t = tempfile::tempdir().unwrap();
        let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let remote = S3Remote::create(transport(&objects)).unwrap();
        let branch: BranchName = "main".parse().unwrap();
        let source = new_repo(t.path(), "source");
        let base = commit(&source, b"before");
        remote
            .push(&source, &Revision::Current, &branch, None)
            .unwrap();
        let copies = [t.path().join("left"), t.path().join("right")];
        for p in &copies {
            remote.clone_to(&branch, p).unwrap();
        }
        let forks = copies
            .iter()
            .map(|p| Repository::open(p).unwrap())
            .collect::<Vec<_>>();
        let left = commit(&forks[0], b"left");
        let right = commit(&forks[1], b"right");
        let (left_tx, right_rx) = mpsc::channel();
        let (right_tx, left_rx) = mpsc::channel();
        let results = std::thread::scope(|scope| {
            let jobs = forks
                .iter()
                .zip([(left_tx, left_rx), (right_tx, right_rx)])
                .map(|(repo, (tx, rx))| {
                    let writer = S3Remote::connect(transport(&objects)).unwrap();
                    let branch = &branch;
                    scope.spawn(move || {
                        writer.push_with(repo, &Revision::Current, branch, Some(base), || {
                            tx.send(()).unwrap();
                            rx.recv_timeout(Duration::from_secs(5))
                                .expect("both writers reached the remote CAS");
                        })
                    })
                })
                .collect::<Vec<_>>();
            jobs.into_iter()
                .map(|j| j.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            results
                .into_iter()
                .filter_map(Result::err)
                .next()
                .unwrap()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        let winner = remote.branches().unwrap()[0].1;
        assert!(winner == left || winner == right);
    }

    #[test]
    fn project_listing_is_scoped_and_rejects_a_foreign_project_record() {
        let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let remote = S3Remote::create(transport(&objects)).unwrap();
        let project = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut expected = Vec::new();
        for n in (0..19u8).rev() {
            let name = format!("name-{n:04}");
            let head = blob_id(&[n]);
            let key = remote
                .transport
                .key(&format!("projects/{project}/refs/{name}"))
                .unwrap();
            let row = ProjectRef {
                project,
                generation: Uuid::new_v4(),
                snapshot: head.to_string(),
                bank: Some(blob_id(b"bank").to_string()),
                bundle: None,
            };
            remote
                .transport
                .put(&key, encode(&row).unwrap(), PutMode::Create)
                .unwrap();
            expected.push((name.parse().unwrap(), head));
        }
        expected.reverse();
        let foreign = ProjectRef {
            project: other,
            generation: Uuid::new_v4(),
            snapshot: blob_id(b"unrelated").to_string(),
            bank: None,
            bundle: Some(blob_id(b"archive").to_string()),
        };
        let other_key = remote
            .transport
            .key(&format!("projects/{other}/refs/main"))
            .unwrap();
        remote
            .transport
            .put(&other_key, encode(&foreign).unwrap(), PutMode::Create)
            .unwrap();
        let ordinary = remote.transport.key("refs/main").unwrap();
        let row = RefRecord {
            generation: Uuid::new_v4(),
            source: Uuid::new_v4(),
            head: blob_id(b"native").to_string(),
        };
        remote
            .transport
            .put(&ordinary, encode(&row).unwrap(), PutMode::Create)
            .unwrap();
        assert_eq!(remote.project_branches(project).unwrap(), expected);
        assert_eq!(
            remote.project_branches(other).unwrap(),
            [("main".parse().unwrap(), blob_id(b"unrelated"))]
        );
        assert_eq!(
            remote.branches().unwrap(),
            [("main".parse().unwrap(), blob_id(b"native"))]
        );
        assert!(remote.project_branches(Uuid::new_v4()).unwrap().is_empty());
        let mismatch = remote
            .transport
            .key(&format!("projects/{project}/refs/wrong"))
            .unwrap();
        remote
            .transport
            .put(&mismatch, encode(&foreign).unwrap(), PutMode::Create)
            .unwrap();
        assert!(remote.project_branches(project).is_err());
        assert!(remote.project_branches(Uuid::nil()).is_err());
    }

    fn stored_branch_fixture(
        remote: &S3Remote,
        count: usize,
        source: Uuid,
        head: ObjectId,
    ) -> Vec<(BranchName, ObjectId)> {
        let mut expected = Vec::new();
        for i in (0..count).rev() {
            let name: BranchName = format!("branch-{i:04}").parse().unwrap();
            let key = remote
                .transport
                .key(&format!("refs/{}", name.as_str()))
                .unwrap();
            let row = RefRecord {
                generation: Uuid::new_v4(),
                source,
                head: head.to_string(),
            };
            remote
                .transport
                .put(&key, encode(&row).unwrap(), PutMode::Create)
                .unwrap();
            expected.push((name, head));
        }
        expected.reverse();
        expected
    }

    #[test]
    fn bounded_sorted_branch_listing_keeps_deleted_and_invalid_ref_semantics() {
        let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let remote = S3Remote::create(transport(&objects)).unwrap();
        let scope = tempfile::tempdir().unwrap();
        let repo = new_repo(scope.path(), "source");
        let head = commit(&repo, b"exact fixture body");
        let mut expected = stored_branch_fixture(&remote, 23, repo.info().id, head);
        assert_eq!(remote.branches().unwrap(), expected);
        assert_eq!(remote.branches_with_width(1).unwrap(), expected);
        let target = expected[2].0.clone();
        assert_eq!(remote.head(&target).unwrap(), Some(head));
        let listed = expected.iter().map(|(branch, _)| branch.clone()).collect();
        let removed = expected.remove(8).0;
        let key = remote
            .transport
            .key(&format!("refs/{}", removed.as_str()))
            .unwrap();
        remote
            .transport
            .runtime
            .block_on(remote.transport.store.delete(&key))
            .unwrap();
        assert_eq!(remote.resolve_listed_refs(listed, 8).unwrap(), expected);
        remote
            .transport
            .put(&key, b"invalid ref fixture".to_vec(), PutMode::Create)
            .unwrap();
        assert!(remote.branches().is_err());
        assert_eq!(remote.head(&target).unwrap(), Some(head));
        assert_eq!(
            remote.head(&"missing/branch".parse().unwrap()).unwrap(),
            None
        );
        assert!(remote.head(&removed).is_err());
        let validated = remote.branches_with_width(1).unwrap_err();
        assert_eq!(
            remote.branches().unwrap_err().to_string(),
            validated.to_string()
        );
    }

    #[test]
    fn keyset_pages_cover_large_and_scoped_namespaces_without_reading_other_refs() {
        let objects: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let remote = S3Remote::create(transport(&objects)).unwrap();
        let head = blob_id(b"fixed-ref-test");
        let expected = stored_branch_fixture(&remote, 1074, Uuid::new_v4(), head);
        assert!(remote.branches().is_err());
        let first = remote.ref_page(None, None, None, 650).unwrap();
        assert_eq!(first.heads, expected[..650]);
        assert_eq!(first.next_after.as_ref(), Some(&expected[649].0));
        let last = remote
            .ref_page(None, None, first.next_after.as_ref(), 650)
            .unwrap();
        assert_eq!(last.heads, expected[650..]);
        assert!(last.next_after.is_none());

        let project = Uuid::new_v4();
        let outside = Uuid::new_v4();
        for (id, name) in [
            (project, "release"),
            (project, "release/A"),
            (project, "release/b"),
            (project, "release/v2/c"),
            (project, "releases/d"),
            (outside, "release/a"),
        ] {
            let key = remote
                .transport
                .key(&format!("projects/{id}/refs/{name}"))
                .unwrap();
            let row = ProjectRef {
                project: id,
                generation: Uuid::new_v4(),
                snapshot: head.to_string(),
                bank: Some(head.to_string()),
                bundle: None,
            };
            let body = if matches!(name, "release" | "releases/d") {
                b"unselected non-Project ref".to_vec()
            } else {
                encode(&row).unwrap()
            };
            remote.transport.put(&key, body, PutMode::Create).unwrap();
        }
        let scope = "release".parse().unwrap();
        let page = remote
            .ref_page(Some(project), Some(&scope), None, 2)
            .unwrap();
        assert_eq!(
            page.heads,
            [
                ("release/A".parse().unwrap(), head),
                ("release/b".parse().unwrap(), head)
            ]
        );
        let last = remote
            .ref_page(Some(project), Some(&scope), page.next_after.as_ref(), 2)
            .unwrap();
        assert_eq!(last.heads, [("release/v2/c".parse().unwrap(), head)]);
        assert!(last.next_after.is_none());
        assert!(
            remote
                .ref_page(
                    Some(project),
                    Some(&scope),
                    Some(&"releases/d".parse().unwrap()),
                    2
                )
                .is_err()
        );
    }

    #[test]
    #[ignore = "timing against an isolated real S3 fixture"]
    fn compare_branch_listing_widths() {
        use std::time::Instant;
        let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
        let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
        let scope = tempfile::tempdir().unwrap();
        let repo = new_repo(scope.path(), "native");
        let head = commit(&repo, b"small actual immutable ref fixture");
        for count in [1, 32, 256] {
            let prefix = format!("ravel-ref-list/{}", Uuid::new_v4());
            let remote = S3Remote::initialize(&S3Config {
                endpoint: &endpoint,
                bucket: &bucket,
                region: "us-east-1",
                prefix: &prefix,
            })
            .unwrap();
            remote
                .push(&repo, &Revision::Current, &"anchor".parse().unwrap(), None)
                .unwrap();
            let mut expected = stored_branch_fixture(&remote, count - 1, repo.info().id, head);
            expected.insert(0, ("anchor".parse().unwrap(), head));
            assert_eq!(remote.branches_with_width(1).unwrap(), expected);
            assert_eq!(remote.branches().unwrap(), expected);
            for round in 0..8 {
                for width in if round % 2 == 0 { [1, 8] } else { [8, 1] } {
                    let start = Instant::now();
                    let receipt = remote.branches_with_width(width).unwrap();
                    let ms = start.elapsed().as_secs_f64() * 1000.;
                    assert_eq!(receipt, expected);
                    println!("ref-list,{count},{round},{width},{ms:.5}");
                }
            }
        }
    }

    #[test]
    #[ignore = "timing against an isolated real S3 fixture"]
    fn compare_confirmation_batch_widths() {
        let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
        let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
        let prefix = format!("ravel-batch-timing/{}", Uuid::new_v4());
        let remote = S3Remote::initialize(&S3Config {
            endpoint: &endpoint,
            bucket: &bucket,
            region: "us-east-1",
            prefix: &prefix,
        })
        .unwrap();
        let transport = &remote.transport;
        let count = 192usize;
        println!("round,batch_width,objects,object_bytes,create_confirm_us,warm_confirm_us");
        for round in 0..3 {
            for width in if round % 2 == 0 {
                [1, TRANSFER_BATCH_OBJECTS]
            } else {
                [TRANSFER_BATCH_OBJECTS, 1]
            } {
                let workload = |reconcile| {
                    let start = std::time::Instant::now();
                    let mut total = (0, 0);
                    for first in (0..count).step_by(width) {
                        let batch: Vec<_> = (first..(first + width).min(count))
                            .map(|index| {
                                let key = transport
                                    .key(&format!("measure/{round}/{width}/{index}"))
                                    .unwrap();
                                let mut payload = vec![0x5a; 4096];
                                payload[..8].copy_from_slice(&(index as u64).to_le_bytes());
                                (key, payload)
                            })
                            .collect();
                        let result = transport.confirm_batch(batch, reconcile).unwrap();
                        total.0 += result.0;
                        total.1 += result.1;
                    }
                    assert_eq!(
                        total,
                        if reconcile {
                            (0, 0)
                        } else {
                            (count, count as u64 * 4096)
                        }
                    );
                    start.elapsed().as_micros()
                };
                let create = workload(false);
                let warm = workload(true);
                println!("{round},{width},{count},4096,{create},{warm}");
            }
        }
    }

    #[test]
    #[ignore = "timing against an isolated real S3 fixture"]
    fn compare_fetch_batch_widths() {
        let endpoint = std::env::var("RAVEL_S3_TEST_ENDPOINT").unwrap();
        let bucket = std::env::var("RAVEL_S3_TEST_BUCKET").unwrap();
        let prefix = format!("ravel-fetch-timing/{}", Uuid::new_v4());
        let remote = S3Remote::initialize(&S3Config {
            endpoint: &endpoint,
            bucket: &bucket,
            region: "us-east-1",
            prefix: &prefix,
        })
        .unwrap();
        let transport = &remote.transport;
        let count = 192usize;
        let mut requests = Vec::new();
        for index in 0..count {
            let key = transport.key(&format!("objects/{index}")).unwrap();
            let mut payload = vec![0x6a; 65536];
            payload[..8].copy_from_slice(&(index as u64).to_le_bytes());
            let id = blob_id(&payload);
            transport.put(&key, payload, PutMode::Create).unwrap();
            requests.push((id, Kind::Blob, key));
        }
        println!("round,batch_width,objects,object_bytes,fetch_confirm_us");
        for round in 0..3 {
            for width in if round % 2 == 0 {
                [1, TRANSFER_BATCH_OBJECTS]
            } else {
                [TRANSFER_BATCH_OBJECTS, 1]
            } {
                let start = std::time::Instant::now();
                let mut checked = 0;
                for batch in requests.chunks(width) {
                    transport
                        .fetch_objects(batch.to_vec(), |id, kind, payload| {
                            assert_eq!(kind, Kind::Blob);
                            assert_eq!(blob_id(&payload), id);
                            checked += 1;
                            Ok(())
                        })
                        .unwrap();
                }
                assert_eq!(checked, count);
                println!(
                    "{round},{width},{count},65536,{}",
                    start.elapsed().as_micros()
                );
            }
        }
    }
}
