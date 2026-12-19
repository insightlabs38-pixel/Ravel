//! Non-production storage profile. Reconstructs every byte; evaluates payload,
//! index and block allocation costs, not just compression ratios.
use ravel::object::{ObjectId, blob_id};
#[cfg(unix)]
use std::io::Write;
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

#[derive(Clone, Copy)]
enum Cut {
    Whole,
    Fixed(usize),
    Gear(usize),
}
#[derive(Clone, Copy)]
struct Mode {
    name: &'static str,
    cut: Cut,
    compress: bool,
}
const MODES: [Mode; 6] = [
    Mode {
        name: "whole-raw",
        cut: Cut::Whole,
        compress: false,
    },
    Mode {
        name: "whole-zstd3",
        cut: Cut::Whole,
        compress: true,
    },
    Mode {
        name: "fixed-8k-zstd3",
        cut: Cut::Fixed(8192),
        compress: true,
    },
    Mode {
        name: "gear-8k-zstd3",
        cut: Cut::Gear(8192),
        compress: true,
    },
    Mode {
        name: "fixed-32k-zstd3",
        cut: Cut::Fixed(32768),
        compress: true,
    },
    Mode {
        name: "gear-32k-zstd3",
        cut: Cut::Gear(32768),
        compress: true,
    },
];
struct Record {
    bytes: Vec<u8>,
    decoded: usize,
    zstd: bool,
}
struct Span {
    id: ObjectId,
    start: usize,
    end: usize,
}
struct Archive {
    mode: Mode,
    records: BTreeMap<ObjectId, Record>,
    files: Vec<Vec<Span>>,
}

impl Archive {
    fn build(mode: Mode, inputs: &[Vec<u8>]) -> Self {
        let mut records = BTreeMap::new();
        let mut files = Vec::new();
        for data in inputs {
            let mut spans = Vec::new();
            let mut start = 0;
            for end in boundaries(data, mode.cut) {
                let raw = &data[start..end];
                let id = blob_id(raw);
                records.entry(id).or_insert_with(|| {
                    let encoded = mode.compress.then(|| zstd::bulk::compress(raw, 3).unwrap());
                    if let Some(bytes) = encoded.filter(|c| c.len() < raw.len()) {
                        Record {
                            bytes,
                            decoded: raw.len(),
                            zstd: true,
                        }
                    } else {
                        Record {
                            bytes: raw.to_vec(),
                            decoded: raw.len(),
                            zstd: false,
                        }
                    }
                });
                spans.push(Span { id, start, end });
                start = end;
            }
            assert_eq!(start, data.len());
            files.push(spans);
        }
        Self {
            mode,
            records,
            files,
        }
    }
    fn verify_exact(&self, originals: &[Vec<u8>]) {
        for (spans, expected) in self.files.iter().zip(originals) {
            let mut out = Vec::with_capacity(expected.len());
            for span in spans {
                let r = &self.records[&span.id];
                let bytes = if r.zstd {
                    zstd::bulk::decompress(&r.bytes, r.decoded).unwrap()
                } else {
                    r.bytes.clone()
                };
                assert_eq!(blob_id(&bytes), span.id);
                out.extend_from_slice(&bytes);
            }
            assert_eq!(&out, expected);
        }
    }
    fn costs(&self) -> (usize, usize, usize, usize) {
        let payload = self.records.values().map(|r| r.bytes.len()).sum();
        let refs: usize = self.files.iter().map(Vec::len).sum();
        // Whole objects need no per-file chunk manifest. Per packed record pays
        // a 48 B header and 40 B locator; loose records retain the 24 B header.
        let manifest = if matches!(self.mode.cut, Cut::Whole) {
            0
        } else {
            self.files.len() * 48 + refs * 36
        };
        let packed = block(payload + self.records.len() * 88 + manifest + 64);
        let loose = self
            .records
            .values()
            .map(|r| block(r.bytes.len() + 24))
            .sum::<usize>()
            + if manifest == 0 {
                0
            } else {
                self.files
                    .iter()
                    .map(|f| block(f.len() * 36 + 48))
                    .sum::<usize>()
            };
        (payload, refs, packed, loose)
    }
    fn read_ranges(&self, originals: &[Vec<u8>]) -> (usize, u128) {
        let mut bytes_decoded = 0;
        let start = Instant::now();
        for (file, data) in self.files.iter().zip(originals) {
            let size = 4096.min(data.len());
            for i in 0..16 {
                let at = (i * 1_139_391 + 137) % ((data.len() - size) + 1);
                let end = at + size;
                let index = file.partition_point(|span| span.end <= at);
                let mut output = Vec::with_capacity(size);
                for span in file.iter().skip(index).take_while(|span| span.start < end) {
                    let l = at.max(span.start) - span.start;
                    let h = end.min(span.end) - span.start;
                    let record = &self.records[&span.id];
                    if record.zstd {
                        let bytes = zstd::bulk::decompress(&record.bytes, record.decoded).unwrap();
                        bytes_decoded += bytes.len();
                        output.extend_from_slice(&bytes[l..h]);
                    } else {
                        bytes_decoded += h - l;
                        output.extend_from_slice(&record.bytes[l..h]);
                    }
                }
                assert_eq!(&output, &data[at..end]);
            }
        }
        (bytes_decoded, start.elapsed().as_nanos())
    }
}
#[cfg(unix)]
fn allocate_pack(archive: &Archive, root: &Path) -> usize {
    use std::os::unix::fs::MetadataExt;
    let mut pack = tempfile::NamedTempFile::new_in(root).unwrap();
    // Physical accounting probe, not a decoder or production file contract.
    pack.write_all(&[0; 64]).unwrap();
    for record in archive.records.values() {
        pack.write_all(&[0; 48]).unwrap();
        pack.write_all(&record.bytes).unwrap();
    }
    for _ in archive.records.keys() {
        pack.write_all(&[0; 40]).unwrap();
    }
    if !matches!(archive.mode.cut, Cut::Whole) {
        for file in &archive.files {
            pack.write_all(&[0; 48]).unwrap();
            for _ in file {
                pack.write_all(&[0; 36]).unwrap();
            }
        }
    }
    pack.as_file().sync_all().unwrap();
    let observed = pack.as_file().metadata().unwrap();
    assert_eq!(block(observed.len() as usize), archive.costs().2);
    observed.blocks() as usize * 512
}
fn block(bytes: usize) -> usize {
    bytes.div_ceil(4096) * 4096
}
fn boundaries(input: &[u8], cut: Cut) -> Vec<usize> {
    match cut {
        Cut::Whole => vec![input.len()],
        Cut::Fixed(size) => (size..input.len())
            .step_by(size)
            .chain([input.len()])
            .collect(),
        Cut::Gear(avg) => {
            let table = gear_table();
            let mut result = Vec::new();
            let mut start = 0;
            while start < input.len() {
                let end_limit = (start + 4 * avg).min(input.len());
                let min = (start + avg / 4).min(end_limit);
                let mut pos = min;
                let mut key = 0u64;
                while pos < end_limit {
                    key = key.wrapping_shl(1).wrapping_add(table[input[pos] as usize]);
                    pos += 1;
                    let mask = if pos - start < avg {
                        (2 * avg - 1) as u64
                    } else {
                        (avg / 2 - 1) as u64
                    };
                    if key & mask == 0 {
                        break;
                    }
                }
                result.push(pos);
                start = pos;
            }
            result
        }
    }
}
fn gear_table() -> [u64; 256] {
    let mut data = [0; 256];
    let mut state = 0xd6e8feb86659fd93u64;
    for slot in &mut data {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *slot = state;
    }
    data
}
fn read_family(path: &Path, names: &[&str]) -> Vec<Vec<u8>> {
    names
        .iter()
        .map(|name| fs::read(path.join(name)).unwrap_or_else(|e| panic!("fixture {name}: {e}")))
        .collect()
}
fn independent_binary() -> Vec<Vec<u8>> {
    (0..3)
        .map(|ordinal| {
            let mut seed = 0xf19b53512c09fe4d_u64 + ordinal;
            (0..(2 << 20))
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as u8
                })
                .collect()
        })
        .collect()
}
#[test]
#[ignore = "performance experiment requires pinned public corpus; never runs in default CI"]
fn storage_frontier_profile() {
    let base = std::path::PathBuf::from(
        std::env::var_os("RAVEL_STORAGE_CORPUS").expect("set RAVEL_STORAGE_CORPUS"),
    );
    #[cfg(unix)]
    let physical = std::env::var_os("RAVEL_STORAGE_WRITE_ROOT");
    let repetitions =
        std::env::var("RAVEL_STORAGE_REPS").map_or(3, |v| v.parse::<usize>().unwrap());
    assert!((1..=3).contains(&repetitions));
    println!(
        "family,rep,mode,input_bytes,records,payload_bytes,refs,packed_bytes,loose_bytes,allocated_pack_bytes,encode_ns,verify_ns,range_bytes,range_ns"
    );
    let families = [
        (
            "sqlite-source",
            read_family(
                &base,
                &["sqlite-3450000.c", "sqlite-3460000.c", "sqlite-3470000.c"],
            ),
        ),
        (
            "go-elf",
            read_family(&base, &["go1.24.0.bin", "go1.24.1.bin", "go1.24.2.bin"]),
        ),
        (
            "zip-holdout",
            read_family(
                &base,
                &[
                    "sqlite-3450000.zip",
                    "sqlite-3460000.zip",
                    "sqlite-3470000.zip",
                ],
            ),
        ),
        ("independent-binary", independent_binary()),
    ];
    for rep in 0..repetitions {
        for (family, inputs) in &families {
            let input: usize = inputs.iter().map(Vec::len).sum();
            for offset in 0..MODES.len() {
                let mode = MODES[(rep + offset) % MODES.len()];
                let start = Instant::now();
                let archive = Archive::build(mode, inputs);
                let encode = start.elapsed().as_nanos();
                let verify = Instant::now();
                archive.verify_exact(inputs);
                let verify = verify.elapsed().as_nanos();
                let (range, range_ns) = archive.read_ranges(inputs);
                let (payload, refs, packed, loose) = archive.costs();
                #[cfg(unix)]
                let allocated = physical
                    .as_ref()
                    .map(|root| allocate_pack(&archive, Path::new(root)).to_string())
                    .unwrap_or_default();
                #[cfg(not(unix))]
                let allocated = String::new();
                println!(
                    "{family},{rep},{},{input},{},{payload},{refs},{packed},{loose},{allocated},{encode},{verify},{range},{range_ns}",
                    mode.name,
                    archive.records.len()
                );
            }
        }
    }
}
