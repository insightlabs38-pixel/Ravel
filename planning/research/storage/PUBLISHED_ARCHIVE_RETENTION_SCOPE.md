# Published archives are not a live shared-pool backup

Two independent repositories in one shared physical pool published one
Project Snapshot, then each staged one unrelated file. The deep frozen
advisory capture added two retained roots and objects in both overlap
and disjoint controls; every ordinary repository archive and the exact
Project archive remained byte-identical before and after that staging.
An offline fresh Project restored the exact Snapshot and all 98 expected
mounted files, not the staged-only state.

| Owned ext4 fixture | Retained objects before / after staging | Loose allocated bytes before | Compact Project archive |
| --- | ---: | ---: | ---: |
| Reused 48 actual Ravel source files across two repos | 54 / 56 | 3,039,232 | 2,274,969 bytes |
| Disjoint 48-file sets from the same source revision | 102 / 104 | 4,001,792 | 2,457,616 bytes |

Each repo also retained an independent 1 MiB opaque file. These are
different layouts and scopes: the loose counts cover shared native
records while the archive covers a published Snapshot and portable
metadata, not the live pool. A smaller archive is not proof of safe
replacement, staged-index recovery, or reclaimable bytes. The experiment
made no changes to live owner storage and enabled no new format or
default.

[Exact installed-build evidence](PUBLISHED_ARCHIVE_RETENTION_SCOPE.json).
Run `python3 scripts/published-archive-retention-scope.py RAVEL RAVEL_GIT EXT4_SCRATCH`.
