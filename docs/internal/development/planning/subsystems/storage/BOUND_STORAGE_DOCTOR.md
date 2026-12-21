# Observe the bound object pool

`ravel doctor --storage` reports local physical observations alongside
ordinary verification. Add `--deep` to verify the reachable content
bytes as usual. The storage report separates ordinary canonically named
loose files, the existing Blob pack and catalogue observations, and
the declared grouped metadata file. It reports both file and allocated
bytes where the host provides the latter. It does not assign files to
particular owners, sum overlapping storage claims, or identify data
eligible for deletion. In particular, a bound *shared* pool may include
many repositories; use its separate audit to inspect captured roots.

The report uses a bounded no-follow loose scan and the existing checked
Blob catalogue inventory rather than admitting unlisted files. The
group observation uses the already opened and declared file. Physical
counts and verified logical counts remain distinct. Neither the
default `doctor` nor `verify` reply changes.

In the real 355-commit Ravel packed clone, the report found 2,400
grouped metadata records in 2,764,311 file bytes, 2,407 packed Blobs,
and no loose objects. One normal successor Commit added three loose
files (766 file bytes and 12,288 allocated on the tested ext4 mount)
without altering either immutable pack. Both native deep inventories
and exact snapshot identity were rechecked. The ordinary attachment
test also verifies a loose/packed duplicate is shown in both physical
observations. [Real command receipt](../../qualification/BOUND_STORAGE_DOCTOR_PROOF.json).
Reproduce with `python3 scripts/bound-storage-observation-proof.py RAVEL RAVEL_GIT EXT4_SCRATCH`.

## Pools behind one published Project Snapshot

`ravel project doctor [SNAPSHOT] --storage` groups bound components by
the verified physical directory, not by UUID alone. It observes each
physical pool once, with separate loose, packed Blob and grouped metadata
figures. The report covers up to 32 physical pools for an exact published
Snapshot, not every pool on the system. Unavailable bindings are named
and make the result incomplete. It does not freeze concurrent storage,
verify all reachable payloads, assign ownership, or authorize removal.
Use ordinary `project doctor --deep` for content verification.

A Project combined two owners of one shared loose pool with a grouped
receiver of 355 actual Ravel Git commits. Both rows matched independent
standalone observations, including 2,400 grouped metadata records and
2,407 packed Blobs. With one shared owner offline, the known physical
observation stayed the same and the missing binding was marked. A
separate native test counted two physical copies with the same pool UUID
separately. [Exact receipt](../../qualification/PROJECT_POOL_STORAGE_PROOF.json).
Reproduce with `python3 scripts/project-pool-storage-dogfood.py RAVEL RAVEL_GIT EXT4_SCRATCH`.
