//! A compact archive is a single Zstd frame. Two bounded forward passes
//! avoid whole decoded archive staging or re-decoding per selected file.
use super::*;

type Limits = bundle::compact::Limits;
type Input = bundle::compact::Input;

struct Counted {
    reader: Input,
    bytes: u64,
}
impl Counted {
    fn new(file: &File, limits: Limits) -> io::Result<Self> {
        let mut pass = file.try_clone()?;
        pass.rewind()?;
        let reader = Input::open(pass, limits)?;
        if !matches!(reader, Input::Compact(_)) {
            return Err(invalid(
                "Project bundle is no longer its original compact representation",
            ));
        }
        Ok(Self { reader, bytes: 0 })
    }
}

impl Read for Counted {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.reader.read(out)?;
        self.bytes += n as u64;
        Ok(n)
    }
}

#[derive(Clone, Copy)]
struct Record {
    kind: Kind,
    id: ObjectId,
    len: u64,
}

fn scan(
    input: &mut Counted,
    owners: Vec<Uuid>,
    mut remaining: BTreeSet<Uuid>,
    object_budget: usize,
    mut chosen: impl FnMut(Uuid, &mut Counted, Record) -> io::Result<bool>,
) -> io::Result<usize> {
    let mut admitted = 0;
    let mut scanned = 0;
    for owner in owners {
        if Uuid::from_bytes(read(input)?) != owner {
            return Err(invalid(
                "Project bundle repository records are missing or unordered",
            ));
        }
        let count = u32::from_le_bytes(read(input)?) as usize;
        admitted = admit_objects(admitted, count, object_budget)?;
        let selected = remaining.remove(&owner);
        let mut last = None;
        for _ in 0..count {
            let id = ObjectId(read(input)?);
            let kind = Kind::try_from(read::<1>(input)?[0]).map_err(io::Error::other)?;
            let len = u64::from_le_bytes(read(input)?);
            if last.is_some_and(|before| id <= before) {
                return Err(invalid("bundle object order is not strictly canonical"));
            }
            last = Some(id);
            scanned += 1;
            if selected {
                if chosen(owner, input, Record { id, kind, len })? {
                    return Ok(scanned);
                }
            } else {
                skip(input, len)?;
            }
        }
        if remaining.is_empty() {
            return Ok(scanned);
        }
    }
    Err(invalid(
        "Project archive lacks the selected repository section",
    ))
}

fn skip(input: &mut Counted, len: u64) -> io::Result<()> {
    if io::copy(&mut input.take(len), &mut io::sink())? != len {
        return Err(invalid("compact Project archive record is truncated"));
    }
    Ok(())
}

fn charge(total: &mut u64, amount: u64, limit: u64, reason: &'static str) -> io::Result<()> {
    *total = total
        .checked_add(amount)
        .filter(|&n| n <= limit)
        .ok_or_else(|| invalid(reason))?;
    Ok(())
}

struct MetadataPlan {
    bytes: u64,
    rows: BTreeMap<(Uuid, ObjectId), (Kind, Vec<u8>)>,
    limit: u64,
}

impl MetadataPlan {
    fn collect(
        &mut self,
        owner: Uuid,
        source: &mut Counted,
        row: Record,
        commits: &BTreeSet<ObjectId>,
    ) -> io::Result<bool> {
        if row.kind == Kind::Tree || (row.kind == Kind::Commit && commits.contains(&row.id)) {
            if row.len > bundle::MAX_METADATA {
                return Err(invalid(
                    "compact archive record metadata exceeds decoded limit",
                ));
            }
            charge(
                &mut self.bytes,
                row.len,
                self.limit,
                "compact archive planning metadata exceeds its retained byte budget",
            )?;
            let mut bytes = vec![0; usize::try_from(row.len).map_err(io::Error::other)?];
            source.read_exact(&mut bytes)?;
            self.rows.insert((owner, row.id), (row.kind, bytes));
        } else {
            skip(source, row.len)?;
        }
        Ok(false)
    }

    fn get(
        &self,
        owner: Uuid,
        id: ObjectId,
        kind: Kind,
        checked: &mut u64,
        body_budget: u64,
    ) -> io::Result<MetadataObject> {
        let (_, body) = self
            .rows
            .get(&(owner, id))
            .filter(|(actual, _)| *actual == kind)
            .ok_or_else(|| invalid("compact archive lacks exact selected typed metadata"))?;
        charge(
            checked,
            body.len() as u64,
            body_budget,
            "selected archive bodies exceed the approved byte budget",
        )?;
        decode_exact_metadata(id, kind, body)
    }
}

type PrivatePlan = crate::materialize::PrivatePathPlan;
type ScopePart<'a> = (&'a SelectedComponent, Option<&'a [RepoPath]>);
type OwnerObject = (Uuid, ObjectId);

struct CompactBudget {
    records: usize,
    limits: Limits,
    metadata: u64,
    bodies: u64,
}

impl CompactBudget {
    fn new(records: usize, limits: Limits, metadata: Option<u64>, bodies: Option<u64>) -> Self {
        Self {
            records,
            limits,
            metadata: metadata.unwrap_or(bundle::stream_verify::DEFAULT_METADATA_BUDGET),
            bodies: bodies.unwrap_or(bundle::MAX_BYTES),
        }
    }
}

enum Scope<'a> {
    One(SelectedComponent, &'a [RepoPath]),
    Workspace(SelectedBankWorkspace),
}

impl Scope<'_> {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        match self {
            Self::One(component, paths) => vec![(component, Some(*paths))],
            Self::Workspace(workspace) => workspace
                .components
                .iter()
                .map(|row| (&row.component, row.paths.as_deref()))
                .collect(),
        }
    }

    fn matches(&self, next: &Self) -> bool {
        let workspace_matches = match (self, next) {
            (Self::One(..), Self::One(..)) => true,
            (Self::Workspace(a), Self::Workspace(b)) => {
                a.content == b.content
                    && a.selected_paths == b.selected_paths
                    && a.components
                        .iter()
                        .map(|m| &m.mount)
                        .eq(b.components.iter().map(|m| &m.mount))
            }
            _ => false,
        };
        fn pin(part: ScopePart<'_>) -> (Uuid, ObjectId, Uuid, Uuid, ObjectId, ObjectId) {
            let row = part.0;
            (
                row.project,
                row.snapshot,
                row.component,
                row.repository,
                row.commit,
                row.tree,
            )
        }
        workspace_matches
            && self
                .parts()
                .into_iter()
                .map(pin)
                .eq(next.parts().into_iter().map(pin))
    }
}

struct RecoveryPlan {
    spool: File,
    blobs: BTreeMap<OwnerObject, (u64, u64)>,
    plans: BTreeMap<Uuid, PrivatePlan>,
    scanned_records: usize,
    verified_payload_bytes: u64,
    decoded_compact_bytes: u64,
}

impl RecoveryPlan {
    fn place(
        &mut self,
        component: SelectedComponent,
        into: &Path,
    ) -> io::Result<ComponentPathExport> {
        let plan = self
            .plans
            .remove(&component.component)
            .ok_or_else(|| invalid("compact workspace lacks a verified component plan"))?;
        let materialized = bundle::restore_new(
            into,
            |private| {
                plan.materialize(private, |id, output| {
                    let &(offset, len) =
                        self.blobs.get(&(component.repository, id)).ok_or_else(|| {
                            invalid("verified compact path spool lacks selected Blob")
                        })?;
                    self.spool.seek(SeekFrom::Start(offset))?;
                    if io::copy(&mut (&mut self.spool).take(len), output)? != len {
                        return Err(invalid("verified compact path spool was truncated"));
                    }
                    Ok(())
                })
            },
            || {},
        )?;
        Ok(component.path_receipt(materialized))
    }
}

fn prepare<'a>(
    file: File,
    budget: CompactBudget,
    scope: impl Fn(&mut Counted) -> io::Result<(Scope<'a>, Vec<Uuid>)>,
) -> io::Result<(Scope<'a>, RecoveryPlan)> {
    let mut first = Counted::new(&file, budget.limits)?;
    let (selected, owners) = scope(&mut first)?;
    let parts = selected.parts();
    let mut commits = BTreeMap::<_, BTreeSet<_>>::new();
    for (part, _) in &parts {
        commits
            .entry(part.repository)
            .or_default()
            .insert(part.commit);
    }
    let mut metadata = MetadataPlan {
        bytes: 0,
        rows: BTreeMap::new(),
        limit: budget.metadata,
    };
    let scanned = scan(
        &mut first,
        owners,
        commits.keys().copied().collect(),
        budget.records,
        |owner, source, row| metadata.collect(owner, source, row, &commits[&owner]),
    )?;
    let first_bytes = first.bytes;
    drop(first);

    let mut verified = 0;
    let mut plans = BTreeMap::new();
    let mut pending = BTreeMap::<OwnerObject, u64>::new();
    for (part, paths) in parts {
        let owner = part.repository;
        let MetadataObject::Commit(commit) = metadata.get(
            owner,
            part.commit,
            Kind::Commit,
            &mut verified,
            budget.bodies,
        )?
        else {
            return Err(invalid(
                "compact Project recovery needs an exact native Commit",
            ));
        };
        if commit.root != part.tree {
            return Err(invalid(
                "compact Project Commit disagrees with its Snapshot pin",
            ));
        }
        let reader = |id| metadata.get(owner, id, Kind::Tree, &mut verified, budget.bodies);
        let plan = if let Some(paths) = paths {
            crate::materialize::private_path_plan(part.commit, part.tree, paths, reader)?
        } else {
            crate::materialize::private_tree_plan(part.commit, part.tree, false, reader)?
        };
        for id in plan.blobs() {
            let count = pending.entry((owner, id)).or_default();
            *count = count
                .checked_add(1)
                .ok_or_else(|| invalid("compact archive selected path count overflow"))?;
        }
        plans.insert(part.component, plan);
    }
    drop(metadata);

    let mut second = Counted::new(&file, budget.limits)?;
    let (confirmation, owners) = scope(&mut second)?;
    if !selected.matches(&confirmation) {
        return Err(invalid("compact Project scope changed between passes"));
    }
    drop(confirmation);
    let mut spool = tempfile::tempfile()?;
    let mut blobs = BTreeMap::new();
    let mut body_charged = verified;
    let second_scanned = scan(
        &mut second,
        owners,
        commits.keys().copied().collect(),
        budget.records,
        |owner, source, row| {
            let key = (owner, row.id);
            if let Some(copies) = pending.remove(&key) {
                if row.kind != Kind::Blob {
                    return Err(invalid(
                        "compact archive selected file is not a native Blob",
                    ));
                }
                let count = row
                    .len
                    .checked_mul(copies)
                    .ok_or_else(|| invalid("compact archive selected file byte count overflow"))?;
                charge(
                    &mut body_charged,
                    count,
                    budget.bodies,
                    "selected archive bodies exceed the approved byte budget",
                )?;
                let offset = spool.stream_position()?;
                copy_exact_blob(source, &mut spool, row.id, row.len)?;
                blobs.insert(key, (offset, row.len));
                verified += row.len;
            } else {
                skip(source, row.len)?;
            }
            Ok(pending.is_empty())
        },
    )?;
    if !pending.is_empty() {
        return Err(invalid(
            "compact Project archive lacks a selected native Blob",
        ));
    }
    let decoded_compact_bytes = first_bytes
        .checked_add(second.bytes)
        .ok_or_else(|| invalid("compact Project archive total decoded byte count overflow"))?;
    let scanned_records = scanned
        .checked_add(second_scanned)
        .ok_or_else(|| invalid("compact Project archive total scanned count overflow"))?;
    Ok((
        selected,
        RecoveryPlan {
            spool,
            blobs,
            plans,
            scanned_records,
            verified_payload_bytes: verified,
            decoded_compact_bytes,
        },
    ))
}

pub(super) fn recover(
    file: File,
    into: &Path,
    request: ArchivePathSelection<'_>,
    object_budget: usize,
    limits: Limits,
) -> io::Result<ProjectArchivePathExport> {
    let budget = CompactBudget::new(
        object_budget,
        limits,
        request.metadata_budget,
        request.byte_budget,
    );
    let (Scope::One(component, _), mut prepared) = prepare(file, budget, |source| {
        let (component, owners) = path_scope(source, &request)?;
        Ok((Scope::One(component, request.paths), owners))
    })?
    else {
        return Err(invalid("missing compact component recovery scope"));
    };
    Ok(ProjectArchivePathExport {
        selection: prepared.place(component, into)?,
        scanned_records: prepared.scanned_records,
        skipped_earlier_repository_bytes: 0,
        verified_payload_bytes: prepared.verified_payload_bytes,
        decoded_compact_bytes: Some(prepared.decoded_compact_bytes),
        family_frame_work: None,
        full_archive_verified: false,
    })
}

pub(super) fn recover_workspace(
    file: File,
    into: &Path,
    request: ArchiveWorkspaceSelection<'_>,
    object_budget: usize,
    limits: Limits,
) -> io::Result<ArchiveWorkspacePathExport> {
    let budget = CompactBudget::new(
        object_budget,
        limits,
        request.metadata_budget,
        request.byte_budget,
    );
    let (Scope::Workspace(workspace), mut prepared) = prepare(file, budget, |source| {
        let (workspace, owners) = workspace_scope(source, &request)?;
        Ok((Scope::Workspace(workspace), owners))
    })?
    else {
        return Err(invalid("missing compact workspace recovery scope"));
    };
    let workspace = export_banked_workspace(workspace, into, |component, _, path| {
        prepared.place(component, path)
    })?;
    Ok(ArchiveWorkspacePathExport {
        workspace,
        scanned_records: prepared.scanned_records,
        skipped_unselected_owner_bytes: 0,
        verified_payload_bytes: prepared.verified_payload_bytes,
        decoded_compact_bytes: Some(prepared.decoded_compact_bytes),
        family_frame_work: None,
        full_archive_verified: false,
    })
}
