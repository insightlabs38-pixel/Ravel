//! Research-only depth-one deltas with actual durable file framing and exact reassembly.
use ravel::object::{ObjectId, blob_id};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

#[cfg(unix)]
use std::{fs, path::PathBuf, time::Instant};

const MAGIC: &[u8; 8] = b"RVDL-E01";
const MAX: usize = 32 << 20;
const HEADER: u64 = 49;
const WHOLE: u32 = u32::MAX;

#[derive(Clone, Copy)]
enum Strategy {
    Whole,
    Endpoints,
    Spans,
}
impl Strategy {
    #[cfg(unix)]
    fn name(self, newest: bool) -> &'static str {
        match (self, newest) {
            (Self::Whole, _) => "whole-zstd3",
            (Self::Endpoints, false) => "endpoints",
            (Self::Endpoints, true) => "endpoints-newest",
            (Self::Spans, false) => "content-spans",
            (Self::Spans, true) => "content-spans-newest",
        }
    }
}

#[derive(Clone)]
struct Body {
    id: ObjectId,
    len: usize,
    base: Option<usize>,
    codec: u8,
    data: Vec<u8>,
}
impl Body {
    fn bytes(&self) -> u64 {
        HEADER + self.data.len() as u64
    }
}

enum Op<'a> {
    Copy(usize, usize),
    Add(&'a [u8]),
}
fn endpoints<'a>(base: &[u8], next: &'a [u8]) -> Vec<Op<'a>> {
    let prefix = base.iter().zip(next).take_while(|(a, b)| a == b).count();
    let suffix = base[prefix..]
        .iter()
        .rev()
        .zip(next[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut ops = Vec::new();
    if prefix != 0 {
        ops.push(Op::Copy(0, prefix));
    }
    if prefix != next.len() - suffix {
        ops.push(Op::Add(&next[prefix..next.len() - suffix]));
    }
    if suffix != 0 {
        ops.push(Op::Copy(base.len() - suffix, suffix));
    }
    ops
}

fn chunks(input: &[u8]) -> Vec<(usize, usize)> {
    const MIN: usize = 1024;
    const MAX_CHUNK: usize = 8192;
    let mut out = Vec::new();
    let mut hash = 0u64;
    let mut start = 0;
    for (index, byte) in input.iter().enumerate() {
        let step = (u64::from(*byte) + 0x5b).wrapping_mul(0x9e3779b97f4a7c15);
        hash = (hash << 1).wrapping_add(step ^ step.rotate_right(17));
        let end = index + 1;
        let span = end - start;
        if span == MAX_CHUNK || (span >= MIN && (hash & 2047 == 0)) {
            out.push((start, end));
            start = end;
            hash = 0;
        }
    }
    if start != input.len() {
        out.push((start, input.len()));
    }
    out
}

fn spans<'a>(base: &[u8], next: &'a [u8]) -> Vec<Op<'a>> {
    let locations: HashMap<_, _> = chunks(base)
        .into_iter()
        .map(|(s, e)| (blob_id(&base[s..e]), s))
        .collect();
    let mut ops = Vec::new();
    let mut literal = 0;
    for (s, e) in chunks(next) {
        let data = &next[s..e];
        let Some(&offset) = locations.get(&blob_id(data)) else {
            continue;
        };
        if base.get(offset..offset + data.len()) != Some(data) {
            continue;
        }
        if literal != s {
            ops.push(Op::Add(&next[literal..s]));
        }
        if let Some(Op::Copy(old, len)) = ops.last_mut() {
            if *old + *len == offset {
                *len += data.len();
                literal = e;
                continue;
            }
        }
        ops.push(Op::Copy(offset, data.len()));
        literal = e;
    }
    if literal != next.len() {
        ops.push(Op::Add(&next[literal..]));
    }
    ops
}

fn u32_bytes(n: usize) -> [u8; 4] {
    u32::try_from(n).unwrap().to_le_bytes()
}
fn script(ops: Vec<Op<'_>>) -> Vec<u8> {
    let mut result = Vec::new();
    result.extend_from_slice(&u32_bytes(ops.len()));
    for op in ops {
        match op {
            Op::Copy(offset, len) => {
                result.push(0);
                result.extend_from_slice(&u32_bytes(offset));
                result.extend_from_slice(&u32_bytes(len));
            }
            Op::Add(bytes) => {
                result.push(1);
                result.extend_from_slice(&u32_bytes(bytes.len()));
                result.extend_from_slice(bytes);
            }
        }
    }
    result
}

fn encode(input: &[u8], coder: &mut zstd::bulk::Compressor<'_>) -> (u8, Vec<u8>) {
    let compressed = coder.compress(input).unwrap();
    if compressed.len() < input.len() {
        (1, compressed)
    } else {
        (0, input.to_vec())
    }
}

fn build(input: &[Vec<u8>], strategy: Strategy) -> Vec<Body> {
    let mut coder = zstd::bulk::Compressor::new(3).unwrap();
    let mut bodies: Vec<Body> = Vec::with_capacity(input.len());
    for (index, data) in input.iter().enumerate() {
        let id = blob_id(data);
        let (codec, compressed) = encode(data, &mut coder);
        let mut selected = Body {
            id,
            len: data.len(),
            base: None,
            codec,
            data: compressed,
        };
        let full_size = selected.bytes();
        if !matches!(strategy, Strategy::Whole) {
            for anchor in index.saturating_sub(4)..index {
                if bodies[anchor].base.is_some() {
                    continue;
                }
                let delta = match strategy {
                    Strategy::Whole => unreachable!(),
                    Strategy::Endpoints => endpoints(&input[anchor], data),
                    Strategy::Spans => spans(&input[anchor], data),
                };
                let (codec, data) = encode(&script(delta), &mut coder);
                let proposal = Body {
                    id,
                    len: selected.len,
                    base: Some(anchor),
                    codec,
                    data,
                };
                if proposal.bytes() * 100 <= full_size * 90 && proposal.bytes() < selected.bytes() {
                    selected = proposal;
                }
            }
        }
        bodies.push(selected);
    }
    bodies
}

fn materialized(records: &[Body], roots: &BTreeSet<usize>) -> BTreeSet<usize> {
    let mut indices = roots.clone();
    for i in roots {
        if let Some(anchor) = records[*i].base {
            indices.insert(anchor);
        }
    }
    indices
}

fn write_pack(path: &Path, records: &[Body], selected: &BTreeSet<usize>) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(MAGIC)?;
    file.write_all(&u32_bytes(selected.len()))?;
    for i in selected {
        let r = &records[*i];
        file.write_all(&u32_bytes(*i))?;
        file.write_all(&r.base.map_or(WHOLE.to_le_bytes(), u32_bytes))?;
        let canonical = blake3::Hash::from_hex(r.id.to_string()).map_err(io::Error::other)?;
        file.write_all(canonical.as_bytes())?;
        file.write_all(&u32_bytes(r.len))?;
        file.write_all(&u32_bytes(r.data.len()))?;
        file.write_all(&[r.codec])?;
        file.write_all(&r.data)?;
    }
    file.sync_all()
}

#[derive(Clone)]
struct Entry {
    pos: u64,
    stored: usize,
    logical: usize,
    codec: u8,
    id: ObjectId,
    base: Option<usize>,
}

fn read_n<const N: usize>(source: &mut impl Read) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    source.read_exact(&mut b)?;
    Ok(b)
}
fn read_u32(source: &mut impl Read) -> io::Result<u32> {
    Ok(u32::from_le_bytes(read_n(source)?))
}
fn bad(s: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, s)
}

struct Reader {
    file: File,
    entries: BTreeMap<usize, Entry>,
    first_read_bytes: u64,
}
impl Reader {
    fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        if &read_n::<8>(&mut file)? != MAGIC {
            return Err(bad("bad experiment header"));
        }
        let count = read_u32(&mut file)?;
        if count > 1024 {
            return Err(bad("too many experiment rows"));
        }
        let mut entries: BTreeMap<usize, Entry> = BTreeMap::new();
        for _ in 0..count {
            let i = read_u32(&mut file)? as usize;
            let raw = read_u32(&mut file)?;
            let base = (raw != WHOLE).then_some(raw as usize);
            let raw_id = blake3::Hash::from_bytes(read_n(&mut file)?);
            let id = raw_id.to_hex().as_str().parse().map_err(io::Error::other)?;
            let logical = read_u32(&mut file)? as usize;
            let stored = read_u32(&mut file)? as usize;
            let [codec] = read_n(&mut file)?;
            let pos = file.stream_position()?;
            if logical > MAX
                || stored > MAX * 2
                || pos + (stored as u64) > size
                || codec > 1
                || entries.last_key_value().is_some_and(|(seen, _)| *seen >= i)
                || base.is_some_and(|b| entries.get(&b).is_none_or(|entry| entry.base.is_some()))
            {
                return Err(bad("bad experiment row"));
            }
            entries.insert(
                i,
                Entry {
                    pos,
                    stored,
                    logical,
                    codec,
                    id,
                    base,
                },
            );
            file.seek(SeekFrom::Current(stored as i64))?;
        }
        if file.stream_position()? != size {
            return Err(bad("data after experiment rows"));
        }
        Ok(Self {
            file,
            entries,
            first_read_bytes: 0,
        })
    }
    fn verify(&mut self, index: usize) -> io::Result<Vec<u8>> {
        let entry = self
            .entries
            .get(&index)
            .ok_or_else(|| bad("missing experiment row"))?
            .clone();
        self.file.seek(SeekFrom::Start(entry.pos))?;
        let mut payload = vec![0_u8; entry.stored];
        self.file.read_exact(&mut payload)?;
        self.first_read_bytes += entry.stored as u64;
        let limit = if entry.base.is_some() {
            MAX * 2
        } else {
            entry.logical
        };
        if entry.codec == 1 {
            payload = zstd::bulk::decompress(&payload, limit)?;
        }
        let output = if let Some(i) = entry.base {
            let base = self.verify(i)?;
            apply(&base, &payload, entry.logical)?
        } else {
            payload
        };
        if output.len() != entry.logical || blob_id(&output) != entry.id {
            return Err(bad("exact Blob mismatch"));
        }
        Ok(output)
    }
}

fn apply(base: &[u8], payload: &[u8], logical: usize) -> io::Result<Vec<u8>> {
    let mut remaining = payload;
    let count = read_u32(&mut remaining)?;
    if count > 65536 {
        return Err(bad("too many delta commands"));
    }
    let mut result = Vec::with_capacity(logical);
    for _ in 0..count {
        let [opcode] = read_n(&mut remaining)?;
        let first = read_u32(&mut remaining)? as usize;
        let source = match opcode {
            0 => {
                let count = read_u32(&mut remaining)? as usize;
                base.get(
                    first
                        ..first
                            .checked_add(count)
                            .ok_or_else(|| bad("bad anchor offset"))?,
                )
                .ok_or_else(|| bad("bad anchor range"))?
            }
            1 => {
                let found = remaining
                    .get(..first)
                    .ok_or_else(|| bad("bad literal range"))?;
                remaining = &remaining[first..];
                found
            }
            _ => return Err(bad("unknown trial opcode")),
        };
        if source.len() > logical.saturating_sub(result.len()) {
            return Err(bad("delta output exceeds length"));
        }
        result.extend_from_slice(source);
    }
    if result.len() != logical || !remaining.is_empty() {
        return Err(bad("bad delta end"));
    }
    Ok(result)
}

#[cfg(unix)]
fn allocated(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    path.metadata().unwrap().blocks() * 512
}

#[cfg(unix)]
struct Row<'a> {
    family: &'a str,
    policy: &'a str,
    retention: &'a str,
}

#[cfg(unix)]
fn exercise(
    row: Row<'_>,
    dir: &Path,
    bodies: &[Body],
    roots: &BTreeSet<usize>,
    input: &[Vec<u8>],
    encode_time: f64,
) {
    let physical = materialized(bodies, roots);
    let path = dir.join("trial.pack");
    let start = Instant::now();
    write_pack(&path, bodies, &physical).unwrap();
    let write_ms = start.elapsed().as_secs_f64() * 1000.0;
    let mut read_ms = 0.0;
    let mut read_bytes = 0;
    let mut expected_len = 0usize;
    let mut order: Vec<_> = roots.iter().copied().collect();
    for _ in 0..3 {
        let start = Instant::now();
        let mut reader = Reader::open(&path).unwrap();
        for &root in &order {
            let result = reader.verify(root).unwrap();
            assert_eq!(result, input[root]);
        }
        order.reverse();
        read_ms += start.elapsed().as_secs_f64() * 1000.0;
        read_bytes = reader.first_read_bytes;
    }
    for root in roots {
        expected_len += input[*root].len();
    }
    println!(
        "{},{},{},{},{},{},{},{},{},{:.3},{:.3},{:.3}",
        row.family,
        row.policy,
        row.retention,
        roots.len(),
        physical.len() - roots.len(),
        path.metadata().unwrap().len(),
        allocated(&path),
        read_bytes,
        expected_len,
        encode_time,
        write_ms,
        read_ms / 3.0
    );
    fs::remove_file(path).unwrap();
}

#[test]
fn depth_one_experiment_reassembles_from_its_own_framing() {
    let tmp = tempfile::tempdir().unwrap();
    use std::fmt::Write as _;
    let mut text = String::new();
    for i in 0..2000 {
        writeln!(text, "exact baseline line {:08} {i}", i * i).unwrap();
    }
    let base = text.into_bytes();
    let mut next = base.clone();
    next.splice(1024..1234, b"small insertion".iter().copied());
    for kind in [Strategy::Whole, Strategy::Endpoints, Strategy::Spans] {
        let derived = match kind {
            Strategy::Endpoints => endpoints(&base, &next),
            Strategy::Spans => spans(&base, &next),
            Strategy::Whole => vec![Op::Add(&next)],
        };
        assert_eq!(apply(&base, &script(derived), next.len()).unwrap(), next);
        let data = vec![base.clone(), next.clone()];
        let collection = build(&data, kind);
        let roots = BTreeSet::from([1]);
        let file = tmp.path().join("trial.pack");
        write_pack(&file, &collection, &materialized(&collection, &roots)).unwrap();
        assert_eq!(Reader::open(&file).unwrap().verify(1).unwrap(), next);
        let frame_start = Reader::open(&file).unwrap().entries[&1].pos;
        let mut data = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file)
            .unwrap();
        data.seek(SeekFrom::Start(frame_start)).unwrap();
        let [byte] = read_n(&mut data).unwrap();
        data.seek(SeekFrom::Start(frame_start)).unwrap();
        data.write_all(&[byte ^ 0x40]).unwrap();
        data.sync_all().unwrap();
        drop(data);
        assert!(Reader::open(&file).unwrap().verify(1).is_err());
    }
    assert!(apply(b"abc", &[0, 0, 0, 0, 255], 0).is_err());
}

#[cfg(unix)]
#[test]
#[ignore = "requires the exact public/owner version-history corpus and scratch ext4"]
fn compare_retained_delta_profiles() {
    let root =
        PathBuf::from(std::env::var_os("RAVEL_DELTA_CORPUS").expect("select the exact corpus"));
    let target =
        PathBuf::from(std::env::var_os("RAVEL_DELTA_SCRATCH").expect("select an ext4 directory"));
    let scratch = tempfile::tempdir_in(target).unwrap();
    let mut families: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    families.sort();
    println!(
        "family,strategy,retention,roots,extra_anchors,file_bytes,allocated_bytes,warm_stored_read_bytes,returned_bytes,encode_ms,write_ms,verify_ms"
    );
    for family in families {
        let name = family.file_name().unwrap().to_str().unwrap();
        let mut files: Vec<_> = fs::read_dir(&family)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "blob"))
            .collect();
        files.sort();
        let mut input: Vec<_> = files.iter().map(|p| fs::read(p).unwrap()).collect();
        assert!(input.len() >= 2 && input.len() <= 32);
        assert!(input.iter().all(|b| b.len() <= MAX));
        assert_eq!(
            input
                .iter()
                .map(|b| blob_id(b))
                .collect::<BTreeSet<_>>()
                .len(),
            input.len()
        );
        let rotation = std::env::var("RAVEL_DELTA_ROTATION")
            .ok()
            .map(|value| value.parse::<usize>().expect("rotation is a number"))
            .unwrap_or(0);
        let mut policies = [
            (Strategy::Whole, false),
            (Strategy::Endpoints, false),
            (Strategy::Spans, false),
            (Strategy::Endpoints, true),
            (Strategy::Spans, true),
        ];
        let positions = policies.len();
        policies.rotate_left(rotation % positions);
        for (policy, newest) in policies {
            if newest {
                input.reverse();
            }
            let start = Instant::now();
            let future = build(&input, policy);
            let encode_time = start.elapsed().as_secs_f64() * 1000.0;
            for (label, amount) in [
                ("all", input.len()),
                ("last-four", input.len().min(4)),
                ("last", 1),
            ] {
                let from = if newest { 0 } else { input.len() - amount };
                let selected = &input[from..from + amount];
                let roots = (from..from + amount).collect();
                exercise(
                    Row {
                        family: name,
                        policy: policy.name(newest),
                        retention: label,
                    },
                    scratch.path(),
                    &future,
                    &roots,
                    &input,
                    encode_time,
                );
                if amount < input.len() {
                    let start = Instant::now();
                    let new = build(selected, policy);
                    let label = format!("{label}-repacked");
                    let roots = (0..new.len()).collect();
                    exercise(
                        Row {
                            family: name,
                            policy: policy.name(newest),
                            retention: &label,
                        },
                        scratch.path(),
                        &new,
                        &roots,
                        selected,
                        start.elapsed().as_secs_f64() * 1000.0,
                    );
                }
            }
            let middle = input.len() / 2;
            let same_middle = if newest {
                input.len() - 1 - middle
            } else {
                middle
            };
            let mixed = BTreeSet::from([0, same_middle, input.len() - 1]);
            exercise(
                Row {
                    family: name,
                    policy: policy.name(newest),
                    retention: "mixed-pins",
                },
                scratch.path(),
                &future,
                &mixed,
                &input,
                encode_time,
            );
            if newest {
                input.reverse();
            }
        }
    }
}
