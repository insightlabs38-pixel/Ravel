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
