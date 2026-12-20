//! One consistent runtime metadata observation, followed by an advisory
//! physical scan. No owner flags, output bytes, receipts or services change.
use super::*;
use crate::repository::sql_error;
use rusqlite::Connection;

const DEFAULT_DEEP_PAYLOAD_BUDGET: u64 = 4 << 30;
const MANIFESTS: usize = 16_384;
const MANIFEST_BYTES: u64 = 128 << 20;
const CLAIMS: u64 = 262_144;
const OUTPUTS: usize = 262_144;
const PHYSICAL_ENTRIES: usize = 524_288;
const RELEASES: usize = 4096;

const RUN: u8 = 1;
const CACHE: u8 = 2;
const DESIRED: u8 = 4;
const SERVING: u8 = 8;
const LAST_HEALTHY: u8 = 16;
const GENERATION: u8 = 32;
const RETENTION_PIN: u8 = 64;

const ROLES: [(&str, u8); 7] = [
    ("run", RUN),
    ("cache", CACHE),
    ("desired", DESIRED),
    ("serving", SERVING),
    ("last_healthy", LAST_HEALTHY),
    ("stored_generation", GENERATION),
    ("retention_pin", RETENTION_PIN),
];

#[derive(Debug, Default, Serialize)]
pub struct ArtifactRoleCensus {
    pub links: u64,
    pub manifests: usize,
    pub payloads: usize,
    pub payload_bytes: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct ArtifactFootprint {
    pub files: usize,
    pub file_bytes: u64,
    pub allocated_bytes: Option<u64>,
}

impl ArtifactFootprint {
    fn empty() -> Self {
        Self {
            allocated_bytes: cfg!(unix).then_some(0),
            ..Self::default()
        }
    }

    fn add(&mut self, item: &cap_std::fs::Metadata) -> io::Result<()> {
        self.files += 1;
        add_footprint(&mut self.file_bytes, item.len())?;
        #[cfg(unix)]
        {
            use cap_std::fs::MetadataExt;
            self.allocated_bytes = self
                .allocated_bytes
                .zip(item.blocks().checked_mul(512))
                .and_then(|(sum, bytes)| sum.checked_add(bytes));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct ArtifactCensus {
    pub manifest_observation: String,
    pub deep: bool,
    pub verification_byte_budget: Option<u64>,
    pub manifests: usize,
    pub output_paths: usize,
    pub logical_output_bytes: u64,
    pub distinct_payloads: usize,
    pub unique_payload_bytes: u64,
    pub roles: BTreeMap<String, ArtifactRoleCensus>,
    pub manifests_without_observed_role: usize,
    pub missing_referenced_manifests: usize,
    pub known_loose: ArtifactFootprint,
    pub unmanifested_loose: ArtifactFootprint,
    pub other_physical_entries: usize,
    pub unavailable_payloads: usize,
    pub damaged_payloads: usize,
    pub readable_packed_only_payloads: usize,
    pub sample_issues: Vec<ArtifactCensusIssue>,
    pub advisory: bool,
}

#[derive(Debug, Serialize)]
pub struct ArtifactCensusIssue {
    pub blob: String,
    pub status: &'static str,
}

#[derive(Default)]
struct ClaimBudget {
    total: u64,
    by_role: BTreeMap<u8, u64>,
}
impl ClaimBudget {
    fn claim(&mut self, mask: u8) -> io::Result<()> {
        self.total += 1;
        if self.total > CLAIMS {
            return Err(invalid("artifact census exceeds its runtime-claim budget"));
        }
        for (_, bit) in ROLES {
            if mask & bit != 0 {
                *self.by_role.entry(bit).or_default() += 1;
            }
        }
        Ok(())
    }
}

pub(crate) struct CensusObservation {
    report: ArtifactCensus,
    payloads: BTreeMap<ObjectId, (u64, u8)>,
}

impl RunStore {
    pub fn artifact_census(&self, deep: bool) -> io::Result<ArtifactCensus> {
        self.artifact_census_with_budget(deep, None)
    }
    pub fn artifact_census_with_budget(
        &self,
        deep: bool,
        body_budget: Option<u64>,
    ) -> io::Result<ArtifactCensus> {
        if !deep && body_budget.is_some() {
            return Err(invalid(
                "an artifact verification byte budget requires deep census",
            ));
        }
        let mut db = self.connection()?;
        let tx = db.transaction().map_err(sql_error)?;
        let verification = deep.then_some(body_budget.unwrap_or(DEFAULT_DEEP_PAYLOAD_BUDGET));
        let observation = CensusObservation::capture_with_budget(&tx, verification)?;
        tx.commit().map_err(sql_error)?;
        observation.finish(self.root())
    }
}

impl CensusObservation {
    pub(crate) fn capture(db: &Connection, deep: bool) -> io::Result<Self> {
        Self::capture_with_budget(db, deep.then_some(DEFAULT_DEEP_PAYLOAD_BUDGET))
    }
    fn capture_with_budget(db: &Connection, verification: Option<u64>) -> io::Result<Self> {
        let mut claims = BTreeMap::<ObjectId, u8>::new();
        let mut budget = ClaimBudget::default();
        for (table, role) in [
            ("artifact_provenance", RUN),
            ("artifact_retention_pins", RETENTION_PIN),
            ("isolated_actions", CACHE),
            ("oci_action_cache", CACHE),
            ("host_action_cache", CACHE),
            ("oci_projected_action_cache", CACHE),
        ] {
            if exists(db, table)? {
                collect_ids(
                    db,
                    &format!("SELECT artifact FROM {table} LIMIT {}", CLAIMS + 1),
                    role,
                    &mut claims,
                    &mut budget,
                    false,
                )?;
            }
        }
        if exists(db, "static_generations")? {
            collect_ids(
                db,
                &format!(
                    "SELECT artifact FROM static_generations LIMIT {}",
                    CLAIMS + 1
                ),
                GENERATION,
                &mut claims,
                &mut budget,
                false,
            )?;
            for (column, role) in [("desired", DESIRED), ("serving", SERVING)] {
                collect_ids(db,&format!("SELECT g.artifact FROM deployments d LEFT JOIN static_generations g
                    ON d.{column}=g.id AND g.deployment=d.name WHERE d.{column} IS NOT NULL LIMIT {}",CLAIMS+1),
                    role,&mut claims,&mut budget,false)?;
            }
        }
        if exists(db, "backend_generations")? {
            collect_ids(
                db,
                &format!(
                    "SELECT artifact FROM backend_generations LIMIT {}",
                    CLAIMS + 1
                ),
                GENERATION,
                &mut claims,
                &mut budget,
                true,
            )?;
            for (column, role) in [
                ("desired", DESIRED),
                ("serving", SERVING),
                ("last_healthy", LAST_HEALTHY),
            ] {
                collect_ids(
                    db,
                    &format!(
                        "SELECT g.artifact FROM backend_services d LEFT JOIN backend_generations g
                    ON d.{column}=g.id AND g.backend=d.id WHERE d.{column} IS NOT NULL LIMIT {}",
                        CLAIMS + 1
                    ),
                    role,
                    &mut claims,
                    &mut budget,
                    true,
                )?;
            }
        }
        if exists(db, "project_generations")? {
            project_roles(db, &mut claims, &mut budget)?;
        }
        let mut roles = ROLES
            .iter()
            .map(|(name, bit)| {
                (
                    String::from(*name),
                    ArtifactRoleCensus {
                        links: budget.by_role.get(bit).copied().unwrap_or(0),
                        ..Default::default()
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let mut payloads = BTreeMap::<ObjectId, (u64, u8)>::new();
        let mut observed = blake3::Hasher::new_derive_key("ravel artifact manifest census v1");
        let (mut manifests, mut paths, mut logical, mut unclaimed, mut manifest_bytes) =
            (0, 0, 0, 0, 0);
        if exists(db, "artifacts")? {
            let mut statement = db
                .prepare(
                    "SELECT id, length(CAST(manifest AS BLOB)),
                 CASE WHEN length(CAST(manifest AS BLOB))<=2097152 THEN manifest ELSE NULL END
                 FROM artifacts ORDER BY id LIMIT ?1",
                )
                .map_err(sql_error)?;
            let mut rows = statement.query([MANIFESTS + 1]).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                manifests += 1;
                add_footprint(&mut manifest_bytes, row.get(1).map_err(sql_error)?)?;
                if manifests > MANIFESTS || manifest_bytes > MANIFEST_BYTES {
                    return Err(invalid("artifact census exceeds its manifest budget"));
                }
                let id = artifact_key(row.get(0).map_err(sql_error)?)?;
                let text = row
                    .get::<_, Option<String>>(2)
                    .map_err(sql_error)?
                    .ok_or_else(|| invalid("artifact census manifest exceeds its byte limit"))?;
                let artifact = decode_record(id, &text)?;
                let role = claims.remove(&id).unwrap_or(0);
                observed.update(&id.0);
                observed.update(&[role]);
                if role == 0 {
                    unclaimed += 1;
                }
                for (name, bit) in ROLES {
                    if role & bit != 0 {
                        roles.get_mut(name).expect("fixed role").manifests += 1;
                    }
                }
                for row in artifact.entries {
                    paths += 1;
                    if paths > OUTPUTS {
                        return Err(invalid("artifact census exceeds its output-path budget"));
                    }
                    add_footprint(&mut logical, row.bytes)?;
                    let blob = row.blob.parse().map_err(io::Error::other)?;
                    let known = payloads.entry(blob).or_insert((row.bytes, 0));
                    if known.0 != row.bytes {
                        return Err(invalid(
                            "artifact manifests disagree about a payload length",
                        ));
                    }
                    known.1 |= role;
                }
            }
        }
        let mut unique = 0;
        for &(bytes, role) in payloads.values() {
            add_footprint(&mut unique, bytes)?;
            for (name, bit) in ROLES {
                if role & bit != 0 {
                    let totals = roles.get_mut(name).expect("fixed role");
                    totals.payloads += 1;
                    add_footprint(&mut totals.payload_bytes, bytes)?;
                }
            }
        }
        if verification.is_some_and(|budget| unique > budget) {
            return Err(invalid(
                "distinct artifact payloads exceed the deep census byte budget",
            ));
        }
        let report = ArtifactCensus {
            manifest_observation: observed.finalize().to_hex().to_string(),
            deep: verification.is_some(),
            verification_byte_budget: verification,
            manifests,
            output_paths: paths,
            logical_output_bytes: logical,
            distinct_payloads: payloads.len(),
            unique_payload_bytes: unique,
            roles,
            manifests_without_observed_role: unclaimed,
            missing_referenced_manifests: claims.len(),
            known_loose: ArtifactFootprint::empty(),
            unmanifested_loose: ArtifactFootprint::empty(),
            other_physical_entries: 0,
            unavailable_payloads: 0,
            damaged_payloads: 0,
            readable_packed_only_payloads: 0,
            sample_issues: Vec::new(),
            advisory: true,
        };
        Ok(Self { report, payloads })
    }

    pub(crate) fn finish(mut self, root: &Path) -> io::Result<ArtifactCensus> {
        scan(root, self.payloads, &mut self.report)?;
        Ok(self.report)
    }
}

pub(super) fn exists(db: &Connection, name: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1 AND type='table')",
        [name],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn collect_ids(
    db: &Connection,
    sql: &str,
    role: u8,
    claims: &mut BTreeMap<ObjectId, u8>,
    budget: &mut ClaimBudget,
    text: bool,
) -> io::Result<()> {
    let mut statement = db.prepare(sql).map_err(sql_error)?;
    let mut rows = statement.query([]).map_err(sql_error)?;
    while let Some(row) = rows.next().map_err(sql_error)? {
        budget.claim(role)?;
        let id = if text {
            row.get::<_, Option<String>>(0)
                .map_err(sql_error)?
                .ok_or_else(|| invalid("runtime points at a missing generation"))?
                .parse()
                .map_err(io::Error::other)?
        } else {
            artifact_key(
                row.get::<_, Option<Vec<u8>>>(0)
                    .map_err(sql_error)?
                    .ok_or_else(|| invalid("runtime points at a missing generation"))?,
            )?
        };
        *claims.entry(id).or_default() |= role;
    }
    Ok(())
}

fn project_roles(
    db: &Connection,
    claims: &mut BTreeMap<ObjectId, u8>,
    budget: &mut ClaimBudget,
) -> io::Result<()> {
    // The full release decoder includes feature-specific backend details.
    // Only its settled version and typed artifact selector fields matter here.
    #[derive(Deserialize)]
    struct Evidence {
        schema: u8,
        services: Vec<Service>,
    }
    #[derive(Deserialize)]
    struct Service {
        artifact: String,
    }
    let missing:bool=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM project_rollouts d WHERE
         (d.desired IS NOT NULL AND NOT EXISTS(SELECT 1 FROM project_generations g WHERE g.id=d.desired AND g.rollout=d.name)) OR
         (d.serving IS NOT NULL AND NOT EXISTS(SELECT 1 FROM project_generations g WHERE g.id=d.serving AND g.rollout=d.name)))",
        [],|row| row.get(0),
    ).map_err(sql_error)?;
    if missing {
        return Err(invalid(
            "Project runtime points at a missing rollout generation",
        ));
    }
    let mut stmt=db.prepare(
        "SELECT CASE WHEN length(CAST(g.evidence AS BLOB))<=65536 THEN g.evidence ELSE NULL END,
            g.id=d.desired, g.id=d.serving
         FROM project_generations g JOIN project_rollouts d ON d.name=g.rollout ORDER BY g.id LIMIT ?1",
    ).map_err(sql_error)?;
    let mut rows = stmt.query([RELEASES + 1]).map_err(sql_error)?;
    let mut releases = 0;
    while let Some(row) = rows.next().map_err(sql_error)? {
        releases += 1;
        if releases > RELEASES {
            return Err(invalid(
                "artifact census exceeds its Project-release budget",
            ));
        }
        let text = row
            .get::<_, Option<String>>(0)
            .map_err(sql_error)?
            .ok_or_else(|| invalid("Project rollout evidence exceeds its byte limit"))?;
        let evidence: Evidence = serde_json::from_str(&text).map_err(io::Error::other)?;
        if evidence.schema != 1 || !(1..=64).contains(&evidence.services.len()) {
            return Err(invalid("invalid Project rollout artifact inventory"));
        }
        let mut role = GENERATION;
        if row.get::<_, Option<bool>>(1).map_err(sql_error)? == Some(true) {
            role |= DESIRED;
        }
        if row.get::<_, Option<bool>>(2).map_err(sql_error)? == Some(true) {
            role |= SERVING;
        }
        for service in evidence.services {
            budget.claim(role)?;
            *claims
                .entry(service.artifact.parse().map_err(io::Error::other)?)
                .or_default() |= role;
        }
    }
    Ok(())
}

fn scan(
    runtime: &Path,
    payloads: BTreeMap<ObjectId, (u64, u8)>,
    result: &mut ArtifactCensus,
) -> io::Result<()> {
    let root = runtime.join("artifact-pool");
    let known = match Dir::open_ambient_dir(runtime, ambient_authority())?
        .open_dir_nofollow("artifact-pool")
    {
        Ok(root) => match root.open_dir_nofollow("objects") {
            Ok(objects) => Some(objects),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let pool = if known.is_some() {
        Some(LoosePool::open_existing(&root)?)
    } else {
        None
    };
    let mut seen = std::collections::BTreeSet::new();
    if let (Some(directory), Some(pool)) = (known, pool.as_ref()) {
        let mut count = 0;
        for shard in directory.entries()? {
            let shard = shard?;
            count += 1;
            if count > PHYSICAL_ENTRIES {
                return Err(invalid("artifact census exceeds its physical-entry budget"));
            }
            let name = shard.file_name();
            let Some(prefix) = name.to_str().filter(|x| hex(x, 2)) else {
                result.other_physical_entries += 1;
                continue;
            };
            if !shard.file_type()?.is_dir() {
                result.other_physical_entries += 1;
                continue;
            }
            let dir = directory.open_dir_nofollow(&name)?;
            for entry in dir.entries()? {
                let entry = entry?;
                count += 1;
                if count > PHYSICAL_ENTRIES {
                    return Err(invalid("artifact census exceeds its physical-entry budget"));
                }
                let leaf = entry.file_name();
                let Some(suffix) = leaf.to_str().filter(|x| hex(x, 62)) else {
                    result.other_physical_entries += 1;
                    continue;
                };
                let stat = dir.symlink_metadata(&leaf)?;
                if !stat.is_file() {
                    result.other_physical_entries += 1;
                    continue;
                }
                let id = format!("{prefix}{suffix}")
                    .parse::<ObjectId>()
                    .map_err(io::Error::other)?;
                if let Some(&(expected, _)) = payloads.get(&id) {
                    seen.insert(id);
                    result.known_loose.add(&stat)?;
                    let check = pool.blob_length(id).and_then(|len| {
                        if len != expected {
                            Err(invalid("artifact Blob declared length differs"))
                        } else if result.deep {
                            pool.verify_blob(id)
                        } else {
                            Ok(())
                        }
                    });
                    if let Err(error) = check {
                        match error.kind() {
                            io::ErrorKind::NotFound => issue(result, id, "unavailable"),
                            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => {
                                issue(result, id, "damaged")
                            }
                            _ => return Err(error),
                        }
                    }
                } else {
                    result.unmanifested_loose.add(&stat)?;
                }
            }
        }
    }
    for (&id, &(length, _)) in payloads.iter().filter(|(id, _)| !seen.contains(id)) {
        if let Some(pool) = &pool {
            let result_check = pool.blob_length(id).and_then(|actual| {
                if actual != length {
                    Err(invalid("artifact Blob declared length differs"))
                } else if result.deep {
                    pool.verify_blob(id)
                } else {
                    Ok(())
                }
            });
            match result_check {
                Ok(()) => result.readable_packed_only_payloads += 1,
                Err(e) if e.kind() == io::ErrorKind::NotFound => issue(result, id, "unavailable"),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    issue(result, id, "damaged")
                }
                Err(e) => return Err(e),
            }
        } else {
            issue(result, id, "unavailable");
        }
    }
    result.sample_issues.sort_by(|a, b| a.blob.cmp(&b.blob));
    Ok(())
}

fn issue(result: &mut ArtifactCensus, id: ObjectId, status: &'static str) {
    if status == "damaged" {
        result.damaged_payloads += 1;
    } else {
        result.unavailable_payloads += 1;
    }
    let blob = id.to_string();
    let issues = &mut result.sample_issues;
    if issues.len() < 16 {
        issues.push(ArtifactCensusIssue { blob, status });
    } else if let Some((index, prior)) = issues
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.blob.cmp(&b.blob))
    {
        if blob < prior.blob {
            issues[index] = ArtifactCensusIssue { blob, status };
        }
    }
}

fn hex(value: &str, width: usize) -> bool {
    value.len() == width
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rusqlite::params;

    fn sample(rows: &[(&str, &[u8])]) -> Artifact {
        let entries = rows
            .iter()
            .map(|(path, bytes)| ArtifactEntry {
                path: (*path).into(),
                bytes: bytes.len() as u64,
                mode: Mode::File as u8,
                blob: crate::object::blob_id(bytes).to_string(),
            })
            .collect::<Vec<_>>();
        Artifact {
            id: identity(&entries).unwrap().to_string(),
            entries,
        }
    }

    #[test]
    fn census_separates_live_roles_from_physical_payloads_and_preserves_runtime() {
        let temp = tempfile::tempdir().unwrap();
        let metadata = temp.path().join(".ravel");
        fs::create_dir(&metadata).unwrap();
        let store = RunStore::open(&metadata, true).unwrap();
        let pool = store.writable_artifact_pool().unwrap();
        let shared = b"shared across four independently named manifests";
        let broken = b"the original content to be damaged";
        let orphan = b"bytes without any captured manifest";
        let absent = b"known through a missing body";
        for bytes in [shared.as_slice(), broken.as_slice(), orphan.as_slice()] {
            pool.put_blob(bytes, bytes.len() as u64).unwrap();
        }
        let run = Uuid::new_v4();
        let current = Uuid::new_v4();
        let run_output = sample(&[("output", shared)]);
        let deployed = sample(&[("asset", broken), ("index.html", shared)]);
        let cached = sample(&[("expected", absent), ("same", shared)]);
        let detached = sample(&[("unclaimed", shared)]);
        store.create_deployment("site", 7654).unwrap();
        let mut db = store.connection().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute(
            "INSERT INTO runs(id,history,content,pipeline,config,definition,state)
             VALUES(?1,zeroblob(32),zeroblob(32),zeroblob(32),zeroblob(32),'','succeeded')",
            [run.to_string()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO attempts VALUES(?1,'build',0,1,'succeeded',0,NULL)",
            [run.to_string()],
        )
        .unwrap();
        for manifest in [&run_output, &deployed, &cached, &detached] {
            store_manifest(&tx, manifest.id.parse().unwrap(), manifest).unwrap();
        }
        let exported_id: ObjectId = run_output.id.parse().unwrap();
        tx.execute(
            "INSERT INTO artifact_provenance VALUES(?1,'build',1,?2)",
            params![run.to_string(), &exported_id.0[..]],
        )
        .unwrap();
        let deployed_id: ObjectId = deployed.id.parse().unwrap();
        tx.execute(
            "INSERT INTO static_generations VALUES(?1,'site',?2,NULL,?3,'build')",
            params![current.to_string(), &deployed_id.0[..], run.to_string()],
        )
        .unwrap();
        tx.execute(
            "UPDATE deployments SET serving=?1,desired=?1 WHERE name='site'",
            [current.to_string()],
        )
        .unwrap();
        crate::task_cache::ensure(&tx).unwrap();
        let cached_id: ObjectId = cached.id.parse().unwrap();
        tx.execute("INSERT INTO isolated_actions(action,producer,task,artifact) VALUES(zeroblob(32),?1,'build',?2)",
            params![run.to_string(),&cached_id.0[..]]).unwrap();
        tx.commit().unwrap();
        let damaged = crate::object::blob_id(broken).to_string();
        let stored = pool
            .root()
            .join("objects")
            .join(&damaged[..2])
            .join(&damaged[2..]);
        let mut wire = fs::read(&stored).unwrap();
        *wire.last_mut().unwrap() ^= 1;
        fs::write(&stored, &wire).unwrap();
        let snapshot = fs::read(store.root().join("state.sqlite")).unwrap();

        let readonly = RunStore::open_read_only(&metadata).unwrap();
        let light = readonly.artifact_census(false).unwrap();
        assert_eq!(light.damaged_payloads, 0);
        assert_eq!(light.verification_byte_budget, None);
        assert!(light.logical_output_bytes > light.unique_payload_bytes);
        let short = readonly
            .artifact_census_with_budget(true, Some(light.unique_payload_bytes - 1))
            .unwrap_err();
        assert!(short.to_string().contains("byte budget"));
        assert!(
            readonly
                .artifact_census_with_budget(false, Some(0))
                .is_err()
        );
        let report = readonly
            .artifact_census_with_budget(true, Some(light.unique_payload_bytes))
            .unwrap();
        assert_eq!(
            report.verification_byte_budget,
            Some(light.unique_payload_bytes)
        );
        assert_eq!(report.manifests, 4);
        assert_eq!(report.distinct_payloads, 3);
        assert_eq!(
            report.unique_payload_bytes,
            (shared.len() + broken.len() + absent.len()) as u64
        );
        assert_eq!(report.roles["serving"].manifests, 1);
        assert_eq!(report.roles["serving"].payloads, 2);
        assert_eq!(
            report.roles["serving"].payload_bytes,
            (shared.len() + broken.len()) as u64
        );
        assert_eq!(report.roles["desired"].payloads, 2);
        assert_eq!(report.roles["run"].payloads, 1);
        assert_eq!(report.roles["cache"].payloads, 2);
        assert_eq!(report.roles["run"].links, 1);
        assert_eq!(report.roles["serving"].links, 1);
        assert_eq!(report.manifest_observation, light.manifest_observation);
        assert_eq!(report.manifests_without_observed_role, 1);
        assert_eq!(report.known_loose.files, 2);
        assert_eq!(report.unmanifested_loose.files, 1);
        assert_eq!(report.unavailable_payloads, 1);
        assert_eq!(report.damaged_payloads, 1);
        assert_eq!(report.sample_issues.len(), 2);
        assert!(report.advisory);
        let doctor = crate::runtime_doctor::RuntimeDiagnosis::inspect_with_artifacts(
            temp.path(),
            false,
            Some(true),
        )
        .unwrap();
        assert_eq!(doctor.deployments[0].serving, Some(current));
        assert_eq!(
            doctor.artifacts.unwrap().manifest_observation,
            report.manifest_observation
        );

        assert_eq!(
            fs::read(store.root().join("state.sqlite")).unwrap(),
            snapshot
        );
        assert_eq!(store.deployment("site").unwrap().serving, Some(current));
    }
}
