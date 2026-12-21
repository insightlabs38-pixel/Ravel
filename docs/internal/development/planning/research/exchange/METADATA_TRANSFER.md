# Held: copy the existing physical metadata envelope

Local exchange currently decodes and re-encodes native Commit/Tree metadata
when it populates the independent destination. The candidate preserved the
original bounded loose envelope instead, read and accounted for decoded size
before copy, rejected short/trailing physical data, synced the separate
staged file, and verified its complete native identity and canonical logical
encoding before using the same immutable publication path. This was not a
linked file or a checksum-only shortcut.

On the real 3,221-object clone fixture (1,506 metadata records), eight
alternating tmpfs pairs reduced median CPU from 0.367 to 0.330 s, with wall
time 213.70 → 211.42 ms. The separate six-pair ext4 confirmation reversed:
real history 2.54 → 3.20 s wall and 0.971 → 1.081 s CPU; the mixed control
also went from 668 → 731 ms and 0.195 → 0.205 s CPU. The tmpfs gain does
not justify making this the production copy path. Exact receipts, checkout
bytes/modes and native deep verification matched throughout. Focused cases
also checked raw and compressed physical records, trailing data, corrupted
source bytes and wide-clone process cuts. Existing production code is unchanged.

The [experimental patch](metadata-transfer-experiment.patch) applies to
`1cfdc51111066ffacbdaf26bce87e8f1f2eca3ec97fd5c1b891f1c0fc14c9d90`
in a disposable checkout. Compile before and after with
`cargo build --release --locked --all-features --bin ravel`. Use
`scripts/clone-population-holdout.py SOURCE b2e5797 FULL_BASE FULL_TRIAL SCRATCH`
with the full source pin below: `--family actual --rounds 8` on tmpfs, and
`--family actual --family mixed --rounds 6` on ext4.

Source pin: `b2e5797f6ebdac9998c35459681d4671c3276e8465bbc37a7386a55e833a7428`.
Measured binaries:
`b6c974b83a835edf31857dc89e9a97fea7736ae1d22283035636f315712b9fe3`
and `cff5c5cfa3379fb453d0ca7bfe99306fa4547ad65f48f87bc37ad1c9fbeebe84`.
Raw [tmpfs](METADATA_TRANSFER_TMPFS.csv) and [ext4](METADATA_TRANSFER_EXT4.csv)
pairs are retained. No storage-format change or weaker verification.
