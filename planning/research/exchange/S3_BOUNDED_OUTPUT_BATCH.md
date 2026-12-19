# Hold bounded S3 output coalescing

The raw selected export already streams with low memory. This trial
coalesced the destination writes for bodies ≥1 MiB with a 256 KiB
buffer, keeping the small path unbuffered and the same length,
identity, and atomic directory publication. It was not admitted.

Six rotated local RustFS 1.1.0/ext4 pairs for every scope/size verified
identical selected bytes and receipts after removing the source.
Median CPU/RSS did not show a consistent win: measured process RSS
stayed at 15.3 MiB in every family. Repository 12 MiB wall improved
29.6→25.9 ms (5/6); at 63 MiB it improved by median but lost four
pairs. Project 63 MiB wall moved 108.6→117.6 ms (3/6 improved),
with CPU 51→56 ms. The 16 KiB controls were mixed. This does not
remove a dependable latency cost, so the original streaming path stays.

[Patch](S3_BOUNDED_OUTPUT_BATCH.patch),
[paired receipts](S3_BOUNDED_OUTPUT_BATCH_EXT4.csv), and
[build pins](S3_BOUNDED_OUTPUT_BATCH_EXT4.meta). Use the existing
`scripts/s3-sparse-memory-holdout.py` with the original streaming
binary as the baseline; the CSV's historical `buffered` label refers
to that already-streaming baseline in this experiment.
