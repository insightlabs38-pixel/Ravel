//! Report actual S3 conditional behavior without initializing a remote,
//! publishing content, or relaxing any writer's admission check.
use super::*;

#[derive(Debug, Serialize)]
pub struct ConditionalWriteProbe {
    pub duplicate_create_rejected: bool,
    pub duplicate_create_preserved_bytes: bool,
    pub usable_etag: bool,
    pub matching_update_observed: Option<bool>,
    pub stale_update_rejected: Option<bool>,
    pub stale_update_preserved_bytes: Option<bool>,
    pub cleanup_succeeded: bool,
    pub conditional_writes_verified: bool,
}

impl S3Remote {
    /// Exercise only a fresh disposable probe key in the specified prefix.
    /// This observation does not authorize or bypass checks on future writes.
    pub fn probe_conditional_writes(config: &S3Config<'_>) -> io::Result<ConditionalWriteProbe> {
        Transport::s3(config)?.diagnose_conditionals()
    }
}

fn rejected(result: io::Result<()>) -> io::Result<bool> {
    match result {
        Ok(()) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(true),
        Err(error) => Err(error),
    }
}

impl Transport {
    fn diagnose_conditionals(&self) -> io::Result<ConditionalWriteProbe> {
        let key = self.key(&format!("probes/{}", Uuid::new_v4()))?;
        const FIRST: &[u8] = b"ravel-probe-initial-v1";
        const UPDATE: &[u8] = b"ravel-probe-update-v1";
        self.put(&key, FIRST.to_vec(), PutMode::Create)?;
        let read = || {
            self.get(&key, MAX_CONTROL)?
                .ok_or_else(|| invalid("S3 probe bytes were not visible"))
        };
        let result = (|| {
            if read()?.bytes != FIRST {
                return Err(invalid("S3 probe did not return its exact initial body"));
            }
            let duplicate_create_rejected =
                rejected(self.put(&key, b"ravel-probe-duplicate-v1".to_vec(), PutMode::Create))?;
            let before = read()?;
            let mut probe = ConditionalWriteProbe {
                duplicate_create_rejected,
                duplicate_create_preserved_bytes: before.bytes == FIRST,
                usable_etag: before
                    .version
                    .e_tag
                    .as_ref()
                    .is_some_and(|tag| !tag.is_empty()),
                matching_update_observed: None,
                stale_update_rejected: None,
                stale_update_preserved_bytes: None,
                cleanup_succeeded: false,
                conditional_writes_verified: false,
            };
            if probe.usable_etag {
                let update_rejected = rejected(self.put(
                    &key,
                    UPDATE.to_vec(),
                    PutMode::Update(before.version.clone()),
                ))?;
                let updated = !update_rejected && read()?.bytes == UPDATE;
                probe.matching_update_observed = Some(updated);
                if updated {
                    probe.stale_update_rejected = Some(rejected(self.put(
                        &key,
                        b"ravel-probe-stale-v1".to_vec(),
                        PutMode::Update(before.version),
                    ))?);
                    probe.stale_update_preserved_bytes = Some(read()?.bytes == UPDATE);
                }
            }
            probe.conditional_writes_verified = probe.duplicate_create_rejected
                && probe.duplicate_create_preserved_bytes
                && probe.matching_update_observed == Some(true)
                && probe.stale_update_rejected == Some(true)
                && probe.stale_update_preserved_bytes == Some(true);
            Ok(probe)
        })();
        let cleanup_succeeded = self.runtime.block_on(self.store.delete(&key)).is_ok();
        result.map(|mut probe| {
            probe.cleanup_succeeded = cleanup_succeeded;
            probe
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object_store::memory::InMemory;

    #[test]
    fn conditional_probe_is_disposable_and_does_not_initialize_the_remote() {
        let transport = Transport {
            store: Box::new(InMemory::new()),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
            prefix: Key::parse("conditional-fixture").unwrap(),
        };
        let report = transport.diagnose_conditionals().unwrap();
        assert!(report.conditional_writes_verified && report.cleanup_succeeded);
        assert!(report.duplicate_create_rejected && report.duplicate_create_preserved_bytes);
        assert_eq!(report.stale_update_rejected, Some(true));
        let left = transport
            .runtime
            .block_on(async { transport.store.list(Some(&transport.prefix)).next().await });
        assert!(left.is_none());
    }
}
