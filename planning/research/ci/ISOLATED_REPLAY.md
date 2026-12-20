# Avoiding the second isolated checkout on exact cache replay

Linux/ext4, matched all-feature debug builds and alternating order. The source
is an actual Ravel tree or a previously built 14.8 MB Ravel ELF, not a repeated
test pattern. The task hashes its input files to a tiny receipt; every replay
matches the exact original task producer and artifact and remains non-full.
Warm misses use a changed input and independently reset the action store.

| Input and outcome | Median elapsed ms, old → candidate | Median CPU ms | Median filesystem output blocks |
|---|---:|---:|---:|
| Ravel tree, replay | 178.65 → 182.42 | 62.39 → 56.73 | 14,880 → 8,040 |
| Ravel ELF, replay | 75.51 → 69.31 | 52.29 → 46.06 | 59,040 → 30,136 |
| Ravel tree, warm miss | 184.42 → 191.08 | 71.30 → 74.84 | 15,032 → 15,032 |
| Ravel ELF, warm miss | 118.40 → 117.53 | 87.99 → 86.50 | 59,144 → 59,144 |

Eight pairs per row. The filesystem reduction is consistent; a wall-clock
win is not universal, and misses with prior evidence can pay for an extra
read. These samples precede the additional all-replay capture cleanup. They
measure complete CLI Runs, including the one shared exact source capture,
not just the projection. Filesystem output is Linux `wait4` accounting;
it is not the persistent-retention count or a device durability guarantee.

Use `python3 tests/bench/isolated_replay_holdout.py BASE CANDIDATE GIT_CHECKOUT RAVEL_ELF EXT4_SCRATCH --pairs 8`.
The script checks distinct binaries, matching compiled features, identical
artifact IDs, exact replay provenance, and ordinary successful warm misses.
[Raw pairs](ISOLATED_REPLAY_RESULTS.jsonl) preserve individual observations.

The complete candidate also discarded **3,506,176 B** of retained source per
fully replayed tree Run and **14,815,232 B** per ELF Run on ext4. Fresh warm
misses retained their source as before. [Physical receipts](ISOLATED_REPLAY_RETENTION.jsonl).
