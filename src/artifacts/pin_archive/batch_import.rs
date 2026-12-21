//! Reconstitute an entire observed pin set without inheriting any authority.
use super::*;
use rusqlite::TransactionBehavior;

/// Admitted exact manifest and pack inventory. Bodies are still unverified.
pub struct AdmittedPinBackupBatch {
    pinned: PinBatch,
    pack: BlobPack,
}

pub(crate) struct PinBatch {
    receipt: PinBackupReceipt,
    manifest: Manifest,
    items: BTreeMap<ObjectId, u64>,
    names: Vec<(BranchName, ObjectId)>,
}

#[derive(Debug, Serialize)]
pub struct ImportedArtifactPins {
    pub backup: String,
    pub pins: Vec<pins::ArtifactRetentionPin>,
    pub created: usize,
    pub manifests: usize,
    pub distinct_payloads: usize,
    pub distinct_payload_bytes: u64,
}

impl AdmittedPinBackupBatch {
    pub fn open_exact(
        path: &Path,
        expect: ObjectId,
        prefix: Option<&BranchName>,
        byte_budget: Option<u64>,
    ) -> io::Result<Self> {
        let (manifest, wire, directory) = open_archive(path)?;
        let pinned = PinBatch::admit(manifest, &wire, expect, prefix, byte_budget)?;
        let mut pack = BlobPack::open_inventory(open_record(&directory, PAYLOAD)?)?;
        check_index(&mut pack, &pinned.items)?;
        Ok(Self { pinned, pack })
    }
}

impl PinBatch {
    #[cfg(feature = "s3")]
    pub(crate) fn from_wire(
        wire: &str,
        expect: ObjectId,
        prefix: Option<&BranchName>,
        byte_budget: Option<u64>,
    ) -> io::Result<Self> {
        if wire.len() as u64 > MAX_METADATA_BYTES {
            return Err(invalid(
                "artifact pin backup metadata exceeds its wire budget",
            ));
        }
        let wire = wire.as_bytes();
        Self::admit(decode_manifest(wire)?, wire, expect, prefix, byte_budget)
    }

    fn admit(
        manifest: Manifest,
        wire: &[u8],
        expect: ObjectId,
        prefix: Option<&BranchName>,
        byte_budget: Option<u64>,
    ) -> io::Result<Self> {
        require_backup_id(wire, Some(expect))?;
        let items = manifest.inventory(byte_budget.unwrap_or(DEFAULT_ARTIFACT_BYTES))?;
        let mut names = Vec::with_capacity(manifest.pins.len());
        for (source, artifact) in &manifest.pins {
            let final_name = match prefix {
                Some(prefix) => format!("{}/{source}", prefix.as_str()),
                None => source.clone(),
            };
            let name: BranchName = final_name.parse().map_err(io::Error::other)?;
            let id: ObjectId = artifact.parse().map_err(io::Error::other)?;
            names.push((name, id));
        }
        let receipt = manifest.receipt(wire, &items);
        Ok(Self {
            receipt,
            manifest,
            items,
            names,
        })
    }
}

impl RunStore {
    /// Install each distinct body once, validate the exact physical backup,
    /// then publish every local retention root in the same SQLite transaction.
    /// No provenance, Run, cache authority, or deployment is transferred.
    pub fn import_all_artifact_pins(
        &self,
        admitted: AdmittedPinBackupBatch,
    ) -> io::Result<ImportedArtifactPins> {
        let AdmittedPinBackupBatch { pinned, mut pack } = admitted;
        self.install_pin_batch(pinned, |pool, expected, _| {
            pack.install_verified_catalog(expected, pool)
        })
    }

    #[cfg(feature = "s3")]
    pub(crate) fn import_streamed_artifact_pins(
        &self,
        admitted: PinBatch,
        source: &mut impl io::Read,
        len: u64,
    ) -> io::Result<ImportedArtifactPins> {
        self.install_pin_batch(admitted, |pool, expected, items| {
            crate::blob_pack::install_exact_pack_stream(source, len, expected, items, pool)
        })
    }

    fn install_pin_batch(
        &self,
        admitted: PinBatch,
        supply: impl FnOnce(
            &crate::pool::LoosePool,
            ObjectId,
            &BTreeMap<ObjectId, u64>,
        ) -> io::Result<()>,
    ) -> io::Result<ImportedArtifactPins> {
        let PinBatch {
            receipt,
            manifest,
            items,
            names,
        } = admitted;
        let mut connection = self.connection()?;
        if connection.is_readonly("main").map_err(sql_error)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "artifact import requires a writable Runtime",
            ));
        }
        check_local_names(&connection, &names)?;
        let pool = self.writable_artifact_pool()?;
        supply(
            &pool,
            manifest.pack.parse().map_err(io::Error::other)?,
            &items,
        )?;
        crate::pool::sync_dir(self.root())?;
        let owner = self
            .root()
            .parent()
            .ok_or_else(|| invalid("Runtime has no owner directory"))?;
        crate::pool::sync_dir(owner)?;
        crate::bundle::restore_cut("before-artifact-pins-import");
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        check_local_names(&tx, &names)?;
        for (id, artifact) in &manifest.artifacts {
            store_manifest(&tx, id.parse().map_err(io::Error::other)?, artifact)?;
        }
        let mut imported = Vec::with_capacity(names.len());
        let mut created = 0;
        for (name, id) in names {
            created += usize::from(pins::insert(&tx, &name, id)?);
            imported.push(pins::ArtifactRetentionPin {
                name: name.as_str().into(),
                artifact: id.to_string(),
            });
            crate::bundle::restore_cut("during-artifact-pins-import");
        }
        tx.commit().map_err(sql_error)?;
        Ok(ImportedArtifactPins {
            backup: receipt.backup,
            pins: imported,
            created,
            manifests: receipt.manifests,
            distinct_payloads: receipt.distinct_payloads,
            distinct_payload_bytes: receipt.logical_payload_bytes,
        })
    }
}

fn check_local_names(connection: &Connection, names: &[(BranchName, ObjectId)]) -> io::Result<()> {
    if census::exists(connection, "artifact_retention_pins")? {
        for (name, id) in names {
            pins::require_available(connection, name, *id)?;
        }
    }
    Ok(())
}
