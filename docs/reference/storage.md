# Storage, exchange, and recovery

Use an ordinary repository for independent local work. The default store
is simple, with immutable content and separate reference metadata. Packed
and grouped layouts store the same native identities while reducing file
count and allocated space in supported workloads. Reader requirements are
part of a repository’s format; an old binary is not assumed to understand
a newer packed layout.

## Choose the right recovery operation

| Need | Use | Authority boundary |
| --- | --- | --- |
| A full independent repository or Project | Native filesystem clone or verified archive restore | A new directory or exact published reference, not a rewrite of arbitrary working files |
| A few historical files | Pinned archive or supported offsite projection | Selected bodies verified; do not infer the entire backup is intact |
| A retained historical output | Artifact backup, selective recovery, or content-only Runtime import | Output content only, not CI approval |
| Fast repeat recovery across S3 parts | Verified segmented transfer and an exact checked seed where supported | A read-only seed is not a writable resume cache |
| Candidate local cleanup | Guarded pool inspection and explicit maintenance | Advisory reachability alone never grants deletion authority |

S3-compatible exchange distinguishes immutable reads from conditional
reference publication. RustFS and the isolated ZeroS3 provider cover
supported conditional paths in the documented fixtures. A Garage mirror
can serve independently verified immutable data where its conditional
write behavior does not qualify for publication. Provider support is
specific to the operations and tested conditions, not general AWS
coverage or remote fault-in.

An explicit budget can admit large verified objects or a wider archive.
The ordinary budget continues to protect unrequested work. A complete
archive requires more evidence than a selected recovery: an incomplete
mirror may still supply one exact file, and the full restore must still
refuse.

Guarded maintenance can preserve a verified independent backup before
releasing explicitly selected local copies. It is not general background
GC of Runtime artifacts or arbitrary unreachable packed data. Check
repository ownership and participating retention roots before planning
maintenance. Keep a verified off-store restore path for important data.

See [packs](../internal/development/planning/subsystems/storage/BLOB_PACK.md),
[shared pools](../internal/development/planning/subsystems/storage/SHARED_POOL.md),
[backup verification](../internal/development/planning/subsystems/exchange/BACKUP_VERIFY.md),
and [S3 provider behavior](../internal/development/planning/subsystems/exchange/S3_REMOTE.md).
