# R38: bounded private archive ingestion

Only full archives restoring into a new private pool use the fast path. At 512 records and at least three available CPUs, up to four writers receive small records from the serial parser. Queues hold at most 16 records of 64 KiB or less, in addition to the records actively processed. Larger bodies stay on the streaming path. Workers verify the same physical bytes and canonical IDs; the coordinator joins them and syncs the union of touched shards before footer, closure and publication checks. Live receiver behavior is unchanged.

Alternating pairs on ext4; identical inputs, restore receipts, exact head and separate deep verification on every trial. Actual input was pinned Ravel Git history at `b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428`, imported once per family. Named archive included a branch and tag. These are restore timings, not archive creation or wire throughput.

| Input | Median wall before → after | Paired wins | CPU before → after | RSS before → after |
|---|---:|---:|---:|---:|
| Actual raw | 4.683 → 2.330 s | 6/6 | 0.972 → 1.129 s | 12.8 → 12.9 MiB |
| Actual compact | 4.924 → 2.236 s | 6/6 | 0.894 → 0.944 s | 19.1 → 21.0 MiB |
| Actual named compact | 5.304 → 2.040 s | 6/6 | 0.823 → 0.984 s | 19.4 → 21.3 MiB |
| Mixed 528-file compact | 465 → 270 ms | 6/6 | 0.109 → 0.135 s | 19.2 → 20.2 MiB |
| Six large files, compact | 57.6 → 58.0 ms | 2/6 | 35.7 → 36.5 ms | 18.8 → 19.0 MiB |

Few-large never starts workers; measured medians are near flat, with slower worst observation (73 vs 65 ms). Wide win is specific to this filesystem and corpus, trading more CPU and modest extra memory for latency. See `PARALLEL_RESTORE_RESULTS.csv` and `scripts/parallel-restore-holdout.py`. Full Linux release benchmark binaries SHA-256: baseline `377d5bf54ed0223d14331b2ee45275b5d92e06792f54c2b76f22488eaf64ce8d`, candidate `ca45474658fe4757d18e722946288083098eb0ca6562f711631c89bf3e7a1311`. Candidate source diff SHA-256 `e6838ad201824628188c2bde1e82a90fe29284d39208d58e0ed58d29ee9d7626`.

Focused Linux tests cover forced parallel mixed sizes, wrong body bytes, compact footer failure, and an actual child exit after worker join before READY with no final destination. Separate bundle, named archive, snapshot, pool and live local transfers passed; strict full-feature Clippy passed.
