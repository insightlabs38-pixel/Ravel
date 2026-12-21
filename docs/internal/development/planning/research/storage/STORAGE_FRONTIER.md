# Storage frontier: chunking must pay for its layout

**Decision:** keep the native format unchanged. Packed content-defined chunks are worth a second pass for retained source and binaries. Neither one fixed chunk size nor loose chunk files justify a production default.

Three versioned SQLite amalgamations, three official Go compiler ELF binaries, the SQLite ZIPs, and independently generated binary data were compared. Six profiles combine whole-object raw/Zstd-3, fixed 8/32 KiB chunks, and independent Gear-style normalized 8/32 KiB chunks. Every profile rebuilt every file and verified its object IDs and 48 sampled 4 KiB reads per family/run. Results: three rotated memory runs plus a real ext4 allocation pass for the packed accounting layout. Raw chunks/objects use already-verified bytes for ranges; the experiment does not qualify unverified partial reads.

| Family | Whole Zstd ext4 bytes | Best Gear ext4 bytes | Change |
|---|---:|---:|---:|
| SQLite source | 6,967,296 | 5,574,656 (8 KiB) | −20.0% |
| Go ELF | 16,789,504 | 15,949,824 (32 KiB) | −5.0% |
| SQLite ZIP holdout | 8,306,688 | 8,331,264 (32 KiB) | +0.3% |
| Independent binary | 6,295,552 | 6,316,032 (32 KiB) | +0.3% |

The same favorable source/binary chunk profiles **lose** if each chunk is a separately allocated loose object: 7,766,016 and 17,780,736 modeled bytes. For the sampled ranges, compressed whole objects decoded 436.8/687.1 MB, versus 1.11/2.70 MB for their best packed Gear alternatives. Whole raw reads decoded only 196,608 bytes but occupied much more space on source/binaries. These are warm-memory codec measurements, not a physical random-read or crash-recovery qualification. No default is inferred from four families.

The [FastCDC paper](https://www.usenix.org/system/files/conference/atc16/atc16-paper-xia.pdf) motivates normalized Gear boundaries; this probe is a separate simplified implementation. [RubikFS at FAST ’26](https://www.usenix.org/conference/fast26/presentation/huang) suggests examining similarity grouping and read locality next. Its read-only workload is not evidence that its layout wins for mutable revision retention. Next: qualify real indexed pack recovery and physical read locality, add exact mixed-history/pruned holdouts, and compare whole compressed records against size-adaptive layouts before touching the native store.

Reproduce: `bash scripts/storage-corpus.sh NEW_DIRECTORY`, then `RAVEL_STORAGE_CORPUS=NEW_DIRECTORY cargo test --locked --test storage_frontier -- --ignored --nocapture`. Set `RAVEL_STORAGE_WRITE_ROOT` to an ext4 scratch directory and `RAVEL_STORAGE_REPS=1` for the allocation pass. Keep `STORAGE_FRONTIER_INPUTS.sha256` alongside the pinned [SQLite](https://sqlite.org/amalgamation.html) and [Go](https://go.dev/dl/) source assets. Raw memory and ext4 receipts are adjacent CSVs.
