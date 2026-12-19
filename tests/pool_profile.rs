#![cfg(target_os = "linux")]
// Build the same test against both source revisions; run both executables in
// alternating order with RAVEL_POOL_BENCH_DIR on the same filesystem.
use ravel::{object::blob_id, pool::LoosePool};
use std::{collections::BTreeSet, fs, path::PathBuf, time::Instant};

fn io_count(field: &str) -> u64 {
    fs::read_to_string("/proc/self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}
fn bytes(size: usize, ordinal: usize, source: bool) -> Vec<u8> {
    let corpus = include_bytes!("../src/path.rs");
    let mut seed = (ordinal as u64 + 1) * 0x123456789;
    let mut result = Vec::with_capacity(size);
    for i in 0..size {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        result.push(if source {
            corpus[(i + ordinal * 107) % corpus.len()]
        } else {
            seed as u8
        });
    }
    // Make distinct fixture ordinals exact even in the tiny/source cases.
    result[..8].copy_from_slice(&(ordinal as u64).to_le_bytes());
    result
}
#[test]
#[ignore = "performance fixture; choose a filesystem explicitly"]
fn loose_pool_write_profile() {
    let path =
        PathBuf::from(std::env::var_os("RAVEL_POOL_BENCH_DIR").expect("set RAVEL_POOL_BENCH_DIR"));
    println!("size,case,operations,unique,new_ns,wchar,write_bytes");
    for size in [64, 1024, 4096, 8192] {
        for (name, unique, source) in [
            ("all-hit-source", 16, true),
            ("mixed-source", 128, true),
            ("miss-binary", 512, false),
        ] {
            let temp = tempfile::Builder::new()
                .prefix("ravel-pool-profile")
                .tempdir_in(&path)
                .unwrap();
            let store = LoosePool::open(temp.path()).unwrap();
            let data: Vec<_> = (0..512).map(|i| bytes(size, i, source)).collect();
            let ids: Vec<_> = data.iter().map(|blob| blob_id(blob)).collect();
            if name.starts_with("all-hit") {
                for sample in data.iter().take(unique) {
                    store.put_blob(sample.as_slice(), size as u64).unwrap();
                }
            }
            let start_wchar = io_count("wchar:");
            let start_physical = io_count("write_bytes:");
            let start = Instant::now();
            let mut seen = BTreeSet::new();
            for offset in 0..512 {
                let i = offset % unique;
                let id = store.put_blob(data[i].as_slice(), size as u64).unwrap();
                assert_eq!(id, ids[i]);
                seen.insert(id);
            }
            let ns = start.elapsed().as_nanos();
            let wchar = io_count("wchar:") - start_wchar;
            let physical = io_count("write_bytes:") - start_physical;
            assert_eq!(seen.len(), unique);
            for id in seen {
                store.verify_blob(id).unwrap();
            }
            println!("{size},{name},512,{unique},{ns},{wchar},{physical}");
        }
    }
}
