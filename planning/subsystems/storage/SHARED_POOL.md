# Independent local object pools

```sh
ravel pool init /absolute/path/to/storage
ravel --at first-repo init --pool /absolute/path/to/storage
ravel --at second-repo init --pool /absolute/path/to/storage
ravel pool status /absolute/path/to/storage
```

Each repository still has independent metadata, branches, policy, and working bytes. Only verified immutable native objects share physical storage. Repository readiness follows durable enrollment. If initialization is interrupted after enrollment, repeating `init` at that repository recovers the same logical identity and binding.

Pool and repository roots must be independent directories. Both existing ordinary repositories and fresh paths without `--pool` retain their original private object stores. Ravel refuses a missing or differently identified pool rather than silently opening an empty private store. The compact enrollment registry is machine-local and binds repository identities to exact paths. Existing-repository pool migration, relocation/rebinding, detach, and destructive reclamation are not implemented in this profile. Treat enrolled objects as local shared data, not as cross-user isolation.

`ravel pool audit PATH [--deep]` reports physical object files and bytes, optional Unix allocated bytes, and a union of roots observed from repository metadata (including staged entries, pending operations and retained Project pins). Each repository is read in its own transaction; the pool is not globally frozen. Missing members or unexpected objects suppress the unseen-object count. The report is advisory and never reclaims data.

### Inventory parsing evidence

The advisory inventory decodes the two-digit shard once and the 62-digit leaf directly into one Object ID. It no longer allocates a concatenated filename for each physical object. Lowercase and exact-length validation, physical/allocated byte counts, retained-object checks, and the rule that unexpected entries suppress unseen-object estimates are unchanged.

`python3 tests/bench/pool_audit.py --baseline OLD_RAVEL --candidate NEW_RAVEL [--tmpdir PATH]` compares full report equality on every timed pass. In eight alternating pairs over 65,539 physical entries (three real retained objects and 65,536 synthetic unretained inventory names), Linux median was 110.0 → 99.6 ms on tmpfs and 168.9 → 137.7 ms on the local ext4 workspace. This is inventory-only evidence, not a format change, general storage speedup, or reclamation permission.

The inventory now opens and checks the expected pool ID before scanning, then holds no-follow directory handles for the objects directory and each shard. An old pool handle rejects a replacement pool at the same path. The root-union budget also refuses before growing beyond its distinct-object limit. This is still advisory, not an atomic snapshot of active writers. On an additional same-report ext4 comparison against the allocation-free decoder alone, the anchored path's median was 131.9 ms versus 123.4 ms (about 7% more); the added checks are kept for directory and identity safety, not advertised as another speedup.

An explicitly attached native Blob pack is shared by enrolled repositories, but the advisory inventory counts loose object files only. When a pack layout is present the UI flags it and suppresses unseen estimates instead of treating unscanned pack records as reclaimable. There is no deletion path.
