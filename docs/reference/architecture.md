# Architecture and trust

## Different IDs answer different questions

| Identifier | What it binds | What it does not authorize |
| --- | --- | --- |
| Native Blob or Tree | Canonical content, or a directory's modes and children | A branch update |
| Commit | Exact Tree, ordered parents and Commit metadata | The current contents of your working directory |
| Project Snapshot | Exact Manifest and every component's repository, Commit, Tree and mount | Source authority for another Project |
| Run and its output artifact | A particular execution record and immutable output content | A protected update without the matching qualifying relationship |
| Release and rollout generation | Service configuration, validation evidence and selected outputs | Database or application-data rollback |

Immutable objects and packed storage do not own branch names. SQLite
metadata owns mutable references, binding state, and publication intents.
A format-aware reader checks the identities represented by storage.
Repositories and Projects remain independently reopenable, and a verified
Snapshot coordinates their choices without manufacturing cross-repository
Commit parentage.

Fresh multi-file receivers prepare verified state before publishing a
destination. In-place operations instead use their own constrained
journals and recovery checks. A local reference update rechecks its
expected state before publication. These boundaries are intentionally
different: a successfully verified object is not proof that a mutable
reference or rollout has been committed.

## Execution profiles

- **Trusted host:** explicitly selected; tasks have the granted host
  authority. Native Windows trusted execution depends on platform-specific
  process ownership and cancellation, and a build that includes it.
- **OCI:** pin an image and use supported local Docker configuration.
  Native scope includes exact source views, read-only policy, bounded
  resources, and verified output adoption. The daemon and host are trusted.
- **Restricted static Linux:** an optional narrower profile with actual
  enforcing-kernel qualification. Unsupported hosts refuse the profile
  rather than silently substitute unconfined execution.
- **Local hosting:** loopback listeners are not public endpoints. A local
  process under the same user, container daemon access, and private key
  custody remain outside ordinary Ravel isolation promises.

Signatures and provenance are tied to exact objects or attestations and
use explicit key policy. Preserving imported Git signature bytes is not
validation of those signatures. Trust a key only through an independent
decision. Recovered content without original Run and policy relationships
cannot approve a protected update.

[Architecture decisions](../internal/development/planning/decisions/ARCHITECTURE.md)
and [signature verification](../internal/development/planning/subsystems/exchange/SIGNATURES.md)
contain the more detailed invariants and exact qualification.
