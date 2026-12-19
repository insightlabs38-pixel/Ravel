//! A live pack keeps the buffered single-reader path. A contended Unix
//! reader may use the same immutable file and index with its own offset
//! and one bounded spare decoder. The spare never opens a pathname.
use super::{BlobPack, ObjectId};
use std::{
    io::{self, Write},
    sync::{Mutex, MutexGuard},
};

#[cfg(unix)]
use super::{Decoder, Entry, Frame, PackEncoding, checked_frame, copy_frame};
#[cfg(unix)]
use std::{
    fs::File,
    io::Read,
    os::unix::fs::FileExt,
    sync::{Arc, TryLockError},
};

pub(crate) struct LivePack {
    normal: Mutex<BlobPack>,
    #[cfg(unix)]
    spare: Option<PositionalPack>,
}

impl LivePack {
    pub(crate) fn new(pack: BlobPack) -> Self {
        #[cfg(unix)]
        let spare = pack
            .file
            .get_ref()
            .try_clone()
            .ok()
            .map(|file| PositionalPack {
                file,
                entries: Arc::clone(&pack.entries),
                data_end: pack.data_end,
                encoding: pack.encoding,
                scratch: Mutex::default(),
            });
        Self {
            normal: Mutex::new(pack),
            #[cfg(unix)]
            spare,
        }
    }

    fn serial(&self) -> io::Result<MutexGuard<'_, BlobPack>> {
        self.normal.lock().map_err(|_| poisoned())
    }

    #[cfg(unix)]
    fn try_serial(&self) -> io::Result<Option<MutexGuard<'_, BlobPack>>> {
        match self.normal.try_lock() {
            Ok(reader) => Ok(Some(reader)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Poisoned(_)) => Err(poisoned()),
        }
    }

    pub(crate) fn record_length(&self, id: ObjectId) -> io::Result<u64> {
        #[cfg(unix)]
        {
            if let Some(mut reader) = self.try_serial()? {
                return reader.record_length(id);
            }
            if let Some(spare) = &self.spare {
                return Ok(spare.frame(id)?.0.decoded);
            }
        }
        self.serial()?.record_length(id)
    }

    pub(crate) fn feed_record<T>(
        &self,
        id: ObjectId,
        consume: impl FnOnce(u64, &mut dyn io::Read) -> io::Result<T>,
    ) -> io::Result<T> {
        // Provisional population consumes the original decoded stream.
        self.serial()?.feed_record(id, consume)
    }

    pub(crate) fn copy_blob(&self, id: ObjectId, mut output: impl Write) -> io::Result<()> {
        self.copy_framed(id, &mut output, |_, _| Ok(()))
    }

    pub(crate) fn copy_framed<W: Write>(
        &self,
        id: ObjectId,
        output: &mut W,
        prefix: impl FnOnce(u64, &mut W) -> io::Result<()>,
    ) -> io::Result<()> {
        #[cfg(unix)]
        if let Some(mut reader) = self.try_serial()? {
            return reader.copy_framed(id, output, prefix);
        } else if let Some(spare) = &self.spare {
            let scratch = match spare.scratch.try_lock() {
                Ok(state) => Some(state),
                Err(TryLockError::WouldBlock) => None,
                Err(TryLockError::Poisoned(_)) => return Err(poisoned()),
            };
            if let Some(mut scratch) = scratch {
                let (frame, mut body) = spare.frame(id)?;
                // A held large compact buffer remains confined to the
                // original reader. Raw bodies already stream in bounded memory.
                if !frame.compressed || frame.decoded <= 256 << 10 {
                    prefix(frame.decoded, output)?;
                    let Scratch { raw, decoder } = &mut *scratch;
                    return copy_frame(&mut body, frame, output, raw, decoder);
                }
            }
        }
        self.serial()?.copy_framed(id, output, prefix)
    }
}

fn poisoned() -> io::Error {
    io::Error::other("Blob pack reader lock poisoned")
}

#[cfg(unix)]
struct PositionalPack {
    file: File,
    entries: Arc<Vec<Entry>>,
    data_end: u64,
    encoding: PackEncoding,
    scratch: Mutex<Scratch>,
}

#[cfg(unix)]
#[derive(Default)]
struct Scratch {
    raw: Vec<u8>,
    decoder: Decoder,
}

#[cfg(unix)]
impl PositionalPack {
    fn frame(&self, id: ObjectId) -> io::Result<(Frame, Positioned<'_>)> {
        let index = self
            .entries
            .binary_search_by_key(&id, |entry| entry.id)
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "Blob is absent from pack"))?;
        let row = self.entries[index];
        let end = self
            .entries
            .get(index + 1)
            .map_or(self.data_end, |next| next.offset);
        let mut reader = Positioned {
            file: &self.file,
            position: row.offset,
            end,
        };
        let mut header = [0u8; 49];
        let header = &mut header[..self.encoding.header_bytes() as usize];
        reader.read_exact(header)?;
        let frame = checked_frame(&mut &header[..], self.encoding, row, end)?;
        Ok((frame, reader))
    }
}

#[cfg(unix)]
struct Positioned<'a> {
    file: &'a File,
    position: u64,
    end: u64,
}

#[cfg(unix)]
impl Read for Positioned<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let length = output
            .len()
            .min((self.end - self.position).try_into().unwrap_or(usize::MAX));
        if length == 0 {
            return Ok(0);
        }
        let read = self.file.read_at(&mut output[..length], self.position)?;
        self.position += read as u64;
        Ok(read)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{object::blob_id, pool::LoosePool};
    use std::{sync::mpsc, time::Duration};

    struct PausedSink {
        started: Option<mpsc::Sender<()>>,
        resume: mpsc::Receiver<()>,
        written: usize,
    }
    impl Write for PausedSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if let Some(started) = self.started.take() {
                started.send(()).unwrap();
                self.resume.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            self.written += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn another_blob_verifies_while_the_same_pack_has_a_paused_output() {
        for encoding in [PackEncoding::Raw, PackEncoding::Compact] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let pool = LoosePool::open(root).unwrap();
            let large = vec![b'L'; 3 << 20];
            let small = vec![b'S'; 32 << 10];
            let ids = [large.as_slice(), small.as_slice()].map(|body| {
                let inserted = pool.put_blob(body, body.len() as u64).unwrap();
                assert_eq!(inserted, blob_id(body));
                inserted
            });
            let input = root.join("input.pack");
            BlobPack::write_encoded(&pool, ids.to_vec(), &input, encoding).unwrap();
            pool.attach_blob_pack(&input).unwrap();
            for id in ids {
                let hex = id.to_string();
                std::fs::remove_file(root.join("objects").join(&hex[..2]).join(&hex[2..])).unwrap();
            }
            pool.verify_blob(ids[1]).unwrap(); // Both lookups now use the same hot file.
            std::thread::scope(|scope| {
                let (ready, inside) = mpsc::channel();
                let (continue_output, resume) = mpsc::channel();
                let (done, result) = mpsc::channel();
                let pool = &pool;
                let large_len = large.len();
                scope.spawn(move || {
                    let mut sink = PausedSink {
                        started: Some(ready),
                        resume,
                        written: 0,
                    };
                    pool.copy_blob(ids[0], &mut sink).unwrap();
                    assert_eq!(sink.written, large_len);
                });
                inside.recv_timeout(Duration::from_secs(5)).unwrap();
                scope.spawn(move || {
                    let mut output = Vec::new();
                    let len = pool.blob_length(ids[1]).unwrap();
                    pool.copy_blob(ids[1], &mut output).unwrap();
                    done.send((len, output)).unwrap();
                });
                let received = result.recv_timeout(Duration::from_secs(3));
                continue_output.send(()).unwrap();
                assert_eq!(received.unwrap(), (small.len() as u64, small));
            });
        }
    }
    #[test]
    #[ignore = "paired same-binary packed-reader I/O measurement"]
    fn positional_pack_contention_holdout() {
        use std::{hint::black_box, path::Path, sync::Barrier, time::Instant};

        struct Arm {
            serial: Mutex<BlobPack>,
            live: LivePack,
        }
        impl Arm {
            fn new(path: &Path) -> Self {
                Self {
                    serial: Mutex::new(BlobPack::open(path).unwrap()),
                    live: LivePack::new(BlobPack::open(path).unwrap()),
                }
            }
            fn read(&self, spare: bool, id: ObjectId, output: impl Write) {
                if spare {
                    self.live.copy_blob(id, output).unwrap();
                } else {
                    self.serial.lock().unwrap().copy_blob(id, output).unwrap();
                }
            }
        }
        const LARGE: usize = (33 << 20) + 17;
        let temp = tempfile::tempdir().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut sources: Vec<_> = std::fs::read_dir(source)
            .unwrap()
            .filter_map(|row| {
                let path = row.unwrap().path();
                let bytes = path.metadata().ok()?.len();
                (path.extension().is_some_and(|ext| ext == "rs")
                    && (4 << 10..128 << 10).contains(&bytes))
                .then_some(path)
            })
            .collect();
        sources.sort_unstable();
        let pool = LoosePool::open(temp.path()).unwrap();
        let control = pool
            .put_blob(io::repeat(42).take(LARGE as u64), LARGE as u64)
            .unwrap();
        let files: Vec<_> = sources
            .iter()
            .step_by(3)
            .take(24)
            .map(|path| {
                let body = std::fs::read(path).unwrap();
                let id = pool.put_blob(body.as_slice(), body.len() as u64).unwrap();
                (id, body)
            })
            .collect();
        assert!(files.len() >= 16);
        let selected: Vec<_> = files.iter().map(|entry| entry.0).collect();
        let same = temp.path().join("mixed.pack");
        let separated = temp.path().join("source.pack");
        BlobPack::write_encoded(
            &pool,
            selected.iter().copied().chain([control]).collect(),
            &same,
            PackEncoding::Compact,
        )
        .unwrap();
        BlobPack::write_encoded(&pool, selected, &separated, PackEncoding::Compact).unwrap();
        let same = Arm::new(&same);
        let separated = Arm::new(&separated);
        for spare in [false, true] {
            same.read(spare, control, io::sink());
            separated.read(spare, files[0].0, io::sink());
        }
        let trials = |spare: bool, small: &Arm, concurrent: bool| {
            let gate = Barrier::new(if concurrent { 2 } else { 1 });
            let elapsed = Instant::now();
            let mut samples = std::thread::scope(|scope| {
                if concurrent {
                    scope.spawn(|| {
                        gate.wait();
                        for _ in 0..8 {
                            same.read(spare, control, io::sink());
                        }
                    });
                }
                gate.wait();
                let mut timings = Vec::new();
                let mut output = Vec::new();
                for i in 0..768 {
                    let (id, expected) = &files[i % files.len()];
                    output.clear();
                    let start = Instant::now();
                    small.read(spare, *id, &mut output);
                    timings.push(start.elapsed().as_nanos());
                    assert_eq!(&output, expected);
                    black_box(&output);
                }
                timings
            });
            let runtime = elapsed.elapsed().as_nanos();
            samples.sort_unstable();
            (samples[383], samples[728], samples[759], runtime)
        };
        println!("family,pair,variant,median_ns,p95_ns,p99_ns,total_ns");
        for (name, small, concurrent) in [
            ("same-pack", &same, true),
            ("disjoint-pack", &separated, true),
            ("serial", &same, false),
        ] {
            for pair in 0..8 {
                for spare in if pair % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    let (md, p95, p99, total) = trials(spare, small, concurrent);
                    println!(
                        "{name},{pair},{},{md},{p95},{p99},{total}",
                        if spare { "bounded-spare" } else { "serialized" }
                    );
                }
            }
        }
    }
}
