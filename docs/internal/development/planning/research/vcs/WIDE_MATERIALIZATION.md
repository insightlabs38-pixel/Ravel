# Avoid redundant work for wide materialization

A large directory of strictly ordered, distinct and already folded ASCII
names can prove the same collision rule without a second name set. All
other directories still use the portable Unicode/case spelling set. The
visitor also borrows a root child spelling and reuses one nested path
buffer, rather than allocating a path for each omitted entry. All visited
entries, aliases, budgets, exact typed source and selected bytes are still
checked. Even a sibling omitted from export can trigger alias refusal.

Six rotated optimized Linux/ext4 pairs per case used a real Ravel Git
history plus distinct controlled wide directories. All 60 receipt and
materialized file/mode/path checks agreed. The baseline was the verified
extracted full build; the candidate was an optimized all-feature executable.

| Scope | Median wall, ms | Median CPU, ms |
| --- | ---: | ---: |
| Selected real source | 8.65→8.03 | 5.05→4.35 |
| One of 8,192 folded ASCII files | 11.50→8.97 | 7.42→5.40 |
| One of 8,192 upper/Unicode mixed files | 12.57→12.25 | 8.27→7.52 |
| One of 8,193 files, Unicode last | 11.41→12.02 | 7.44→7.03 |
| Dense 192-file selection | 164.67→169.15 | 26.21→25.28 |

The folded case improved both wall and CPU in all six pairs. Late Unicode
and dense wall measurements won three pairs each, so this is not a blanket
latency claim. The tests independently check duplicate, unsorted and mixed
spellings and reject case/composition aliases in omitted siblings.
Reproduce with `python3 scripts/materialize-wide-holdout.py OLD_RAVEL NEW_RAVEL SOURCE_GIT SOURCE_COMMIT EXT4_SCRATCH`.
[Raw rows](WIDE_MATERIALIZATION_EXT4.csv) and [binary/source record](WIDE_MATERIALIZATION_EXT4.meta).
