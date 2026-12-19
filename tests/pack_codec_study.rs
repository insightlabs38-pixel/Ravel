//! Opt-in research harness: durable physical size and warm verified reads.
//! The compact format here is experimental, not a supported exchange format.
#![cfg(unix)]
use ravel::{
    blob_pack::BlobPack,
    object::{ObjectId, blob_id},
    pool::LoosePool,
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    time::Instant,
};

struct Encoded {
    key: [u8; 32],
    header: u64,
    decoded: usize,
    stored: usize,
}

struct Physical {
    file: BufReader<File>,
    index: BTreeMap<ObjectId, Encoded>,
    scratch: Vec<u8>,
    decoded: Vec<u8>,
    decompressor: zstd::bulk::Decompressor<'static>,
}

impl Physical {
    fn write(
        path: &Path,
        inputs: &BTreeMap<ObjectId, Vec<u8>>,
        ceiling: usize,
        level: i32,
    ) -> io::Result<(Self, usize)> {
        let mut out = BufWriter::new(File::create_new(path)?);
        let mut index = BTreeMap::new();
        let mut encoded = 0;
        let mut offset = 12;
        let mut compressor = zstd::bulk::Compressor::new(level)?;
        out.write_all(b"RVTRIAL\x01")?;
        out.write_all(&(inputs.len() as u32).to_le_bytes())?;
        for (&id, bytes) in inputs {
            let len = bytes.len();
            let compressed = if (256..=ceiling).contains(&len) {
                let stored = compressor.compress(bytes)?;
                (stored.len().saturating_add(32).saturating_mul(100) <= len.saturating_mul(95))
                    .then_some(stored)
            } else {
                None
            };
            encoded += usize::from(compressed.is_some());
            let stored = compressed.as_deref().unwrap_or(bytes);
            let key = hex(id);
            index.insert(
                id,
                Encoded {
                    key,
                    header: offset,
                    decoded: len,
                    stored: stored.len(),
                },
            );
            out.write_all(&key)?;
            out.write_all(&(len as u64).to_le_bytes())?;
            out.write_all(&(stored.len() as u64).to_le_bytes())?;
            out.write_all(&[u8::from(compressed.is_some())])?;
            out.write_all(stored)?;
            offset += 49 + stored.len() as u64;
        }
        let mut index_hash = blake3::Hasher::new();
        for (&id, row) in &index {
            let key = hex(id);
            let offset = row.header.to_le_bytes();
            out.write_all(&key)?;
            out.write_all(&offset)?;
            index_hash.update(&key);
            index_hash.update(&offset);
        }
        out.write_all(index_hash.finalize().as_bytes())?;
        out.write_all(&offset.to_le_bytes())?;
        out.flush()?;
        out.get_ref().sync_all()?;
        Ok((
            Self {
                file: BufReader::new(File::open(path)?),
                index,
                scratch: Vec::new(),
                decoded: Vec::new(),
                decompressor: zstd::bulk::Decompressor::new()?,
            },
            encoded,
        ))
    }

    fn read(&mut self, id: ObjectId, mut out: impl Write) -> io::Result<()> {
        let row = &self.index[&id];
        self.file.seek(SeekFrom::Start(row.header))?;
        let mut header = [0; 49];
        self.file.read_exact(&mut header)?;
        assert_eq!(header[..32], row.key);
        assert_eq!(
            u64::from_le_bytes(header[32..40].try_into().unwrap()),
            row.decoded as u64
        );
        assert_eq!(
            u64::from_le_bytes(header[40..48].try_into().unwrap()),
            row.stored as u64
        );
        self.scratch.resize(row.stored, 0);
        self.file.read_exact(&mut self.scratch)?;
        let bytes = match header[48] {
            0 => self.scratch.as_slice(),
            1 => {
                self.decoded.resize(row.decoded, 0);
                let decoded = self
                    .decompressor
                    .decompress_to_buffer(&self.scratch, self.decoded.as_mut_slice())?;
                assert_eq!(decoded, row.decoded);
                self.decoded.as_slice()
            }
            _ => return Err(io::Error::other("invalid experiment codec")),
        };
        assert_eq!(bytes.len(), row.decoded);
        assert_eq!(blob_id(bytes), id);
        out.write_all(bytes)
    }
}

fn hex(id: ObjectId) -> [u8; 32] {
    let hex = id.to_string();
    std::array::from_fn(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
}

fn visit(dir: &Path, out: &mut BTreeMap<ObjectId, Vec<u8>>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            visit(&entry.path(), out)?;
        } else if entry.file_type()?.is_file() {
            let file = entry.path();
            let bytes = fs::read(&file)?;
            out.insert(blob_id(&bytes), bytes);
        }
    }
    Ok(())
}

fn allocated(path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).unwrap().blocks() * 512
}

#[test]
#[ignore = "physical compressed-pack research; see pack codec holdout script"]
fn compressed_pack_holdout() {
    use std::time::Duration;
    let parent = std::env::var_os("RAVEL_CODEC_SCRATCH").expect("explicit physical scratch");
    let corpus = std::env::var_os("RAVEL_CODEC_CORPUS").expect("pinned input directory");
    let t = tempfile::tempdir_in(parent).unwrap();
    println!(
        "family,profile,objects,encoded,raw_bytes,candidate_bytes,raw_blocks_bytes,candidate_blocks_bytes,round,raw_us,candidate_us"
    );
    for (family, directory) in [
        ("source", Path::new(&corpus).join("source")),
        ("compressed", Path::new(&corpus).join("compressed")),
        ("executables", Path::new(&corpus).join("executables")),
        ("random", Path::new(&corpus).join("random")),
    ] {
        if !directory.is_dir() {
            continue;
        }
        let mut inputs = BTreeMap::new();
        visit(&directory, &mut inputs).unwrap();
        assert!(!inputs.is_empty());
        let group = tempfile::tempdir_in(t.path()).unwrap();
        let pool_dir = group.path().join("loose");
        fs::create_dir(&pool_dir).unwrap();
        let pool = LoosePool::open(&pool_dir).unwrap();
        let ids: Vec<_> = inputs.keys().copied().collect();
        for (id, file) in &inputs {
            assert_eq!(
                pool.put_blob(file.as_slice(), file.len() as u64).unwrap(),
                *id
            );
        }
        let raw = group.path().join("raw.pack");
        BlobPack::write(&pool, ids.clone(), &raw).unwrap();
        let mut raw_reader = BlobPack::open(&raw).unwrap();
        for (label, ceiling, level) in [
            ("bounded-8m-l1", 8 << 20, 1),
            ("bounded-8m-l3", 8 << 20, 3),
            ("bounded-32m-l1", 32 << 20, 1),
        ] {
            let path = group.path().join(label);
            let (mut reader, encoded) = Physical::write(&path, &inputs, ceiling, level).unwrap();
            for (id, expected) in &inputs {
                let mut bytes = Vec::new();
                reader.read(*id, &mut bytes).unwrap();
                assert_eq!(&bytes, expected);
            }
            let mut order = ids.clone();
            let raw_bytes = fs::metadata(&raw).unwrap().len();
            let coded_bytes = fs::metadata(&path).unwrap().len();
            for round in 0..8 {
                let mut baseline = || -> Duration {
                    let start = Instant::now();
                    for id in &order {
                        raw_reader.copy_blob(*id, io::sink()).unwrap();
                    }
                    start.elapsed()
                };
                let mut alternate = || -> Duration {
                    let start = Instant::now();
                    for id in &order {
                        reader.read(*id, io::sink()).unwrap();
                    }
                    start.elapsed()
                };
                let (a, b) = if round % 2 == 0 {
                    (baseline(), alternate())
                } else {
                    let b = alternate();
                    (baseline(), b)
                };
                println!(
                    "{family},{label},{},{encoded},{raw_bytes},{coded_bytes},{},{},{round},{},{}",
                    ids.len(),
                    allocated(&raw),
                    allocated(&path),
                    a.as_micros(),
                    b.as_micros()
                );
                let shift = (order.len() / 3 + 1) % order.len();
                order.rotate_left(shift);
                order.reverse();
            }
        }
    }
}

#[test]
#[ignore = "physical v1/v2 interchange comparison; see pack codec holdout script"]
fn production_pack_holdout() {
    use ravel::blob_pack::PackEncoding;
    let parent = std::env::var_os("RAVEL_CODEC_SCRATCH").expect("explicit physical scratch");
    let corpus = std::env::var_os("RAVEL_CODEC_CORPUS").expect("pinned input directory");
    let t = tempfile::tempdir_in(parent).unwrap();
    println!(
        "family,objects,raw_blocks_bytes,compact_blocks_bytes,round,raw_write_us,compact_write_us,raw_read_us,compact_read_us"
    );
    for family in ["source", "compressed", "executables", "random"] {
        let directory = Path::new(&corpus).join(family);
        if !directory.is_dir() {
            continue;
        }
        let mut inputs = BTreeMap::new();
        visit(&directory, &mut inputs).unwrap();
        assert!(!inputs.is_empty());
        let group = tempfile::tempdir_in(t.path()).unwrap();
        let pool_dir = group.path().join("loose");
        fs::create_dir(&pool_dir).unwrap();
        let pool = LoosePool::open(&pool_dir).unwrap();
        for (&id, file) in &inputs {
            assert_eq!(
                pool.put_blob(file.as_slice(), file.len() as u64).unwrap(),
                id
            );
        }
        let ids: Vec<_> = inputs.keys().copied().collect();
        let a = group.path().join("raw.pack");
        let b = group.path().join("compact.pack");
        let write = |encoding, path: &Path| {
            if path.exists() {
                fs::remove_file(path).unwrap();
            }
            let start = Instant::now();
            BlobPack::write_encoded(&pool, ids.clone(), path, encoding).unwrap();
            start.elapsed().as_micros()
        };
        let mut order = ids.clone();
        for round in 0..8 {
            let (raw_write, compact_write) = if round % 2 == 0 {
                (
                    write(PackEncoding::Raw, &a),
                    write(PackEncoding::Compact, &b),
                )
            } else {
                let compact = write(PackEncoding::Compact, &b);
                (write(PackEncoding::Raw, &a), compact)
            };
            let mut a_reader = BlobPack::open(&a).unwrap();
            let mut b_reader = BlobPack::open(&b).unwrap();
            let read = |pack: &mut BlobPack| {
                let start = Instant::now();
                for id in &order {
                    pack.copy_blob(*id, io::sink()).unwrap();
                }
                start.elapsed().as_micros()
            };
            // Initialize buffer tiers once, then keep the order paired.
            read(&mut a_reader);
            read(&mut b_reader);
            let (raw_read, compact_read) = if round % 2 == 0 {
                (read(&mut a_reader), read(&mut b_reader))
            } else {
                let compact = read(&mut b_reader);
                (read(&mut a_reader), compact)
            };
            if round == 0 {
                for (id, body) in &inputs {
                    let mut output = Vec::new();
                    b_reader.copy_blob(*id, &mut output).unwrap();
                    assert_eq!(&output, body);
                }
            }
            println!(
                "{family},{},{},{},{round},{raw_write},{compact_write},{raw_read},{compact_read}",
                ids.len(),
                allocated(&a),
                allocated(&b)
            );
            let shift = (order.len() / 3 + 1) % order.len();
            order.rotate_left(shift);
            order.reverse();
        }
    }
}
