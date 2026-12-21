//! Reconstitute an entire observed pin set without inheriting any authority.
use super::*;
use rusqlite::TransactionBehavior;

/// Admitted exact manifest and pack inventory. Bodies are still unverified.
pub struct AdmittedPinBackupBatch {
    receipt: PinBackupReceipt,
    manifest: Manifest,
    pack: BlobPack,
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
        require_backup_id(&wire, Some(expect))?;
        let ids = manifest.inventory(byte_budget.unwrap_or(DEFAULT_ARTIFACT_BYTES))?;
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
        let mut pack = BlobPack::open_inventory(open_record(&directory, PAYLOAD)?)?;
        check_index(&mut pack, &ids)?;
        let receipt = manifest.receipt(&wire, &ids);
        Ok(Self {
            receipt,
            manifest,
            pack,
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
        let AdmittedPinBackupBatch {
            receipt,
            manifest,
            mut pack,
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
        pack.install_verified_catalog(manifest.pack.parse().map_err(io::Error::other)?, &pool)?;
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
