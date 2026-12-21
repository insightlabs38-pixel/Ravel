# Platforms, packages, and operating limits

Start with the release manifest for the exact revision you are installing.
It lists the platform target, package profile, source revision, and hash
of each shipped executable archive. A platform mentioned in the
development matrix is not necessarily present in every release.
`ravel build-info` reports the actual built profile; prefer that to
guessing from the filename of an unpacked binary.

## Select a package profile

The release workflow qualifies Linux x86-64 static full as its essential
package. It can also qualify native Linux ARM64 core, Windows x64 full,
Windows ARM64 core, macOS Apple Silicon full, and macOS Intel core.
An optional package is only part of a particular release when the
published manifest lists that exact successful build. Check it before
sharing a download URL or assuming a compiled feature is present.

For `v0.2.0`, release publication requires all six profile checks and
rejects any archive whose source, version, target, capabilities, or
checksums disagree. The manifest describes what was actually published.

Core builds cover the native CLI and local tools without compiling
every optional provider. Full builds choose platform-appropriate
features such as S3, native signatures, the optional Windows process
owner, and the optional Linux restricted static runner. A feature
flag signals that the executable can offer the capability, not that
the external provider, kernel, image, or data format required by
a given command is available or has been granted authority. Docker,
for example, is not installed by unpacking a Ravel executable.

The [installation guide](../guides/getting-started.md) shows file
verification on Linux, macOS and Windows, and the
[qualification guide](qualification.md) distinguishes ordinary local
checks from dedicated native-provider checks. A successful cross-build
does not replace exercising platform-native filesystem and process
behavior.

## Filesystems and portable names

A native history may preserve metadata that is not safe to materialize
on a given filesystem. This includes some names imported from Git
and symlink semantics not uniformly supported on every host. The
materializer checks a portable path model and refuses ambiguous aliases,
unqualified topology, or existing destinations where it cannot make a
checked transition. It does not silently rewrite the names to something
that happens to work on one machine.

- On Linux and macOS, supported checked symbolic links may be restored
  in fresh exports and used in eligible in-place history transitions.
  A portable link projection has explicit target restrictions.
- Windows qualifies selected ordinary native checkout, archive, Git
  bridge, and Project workflows. On native NTFS, tracked files can
  become tracked subtrees, and the inverse transition can collapse
  an exact subtree into a file. Ravel uses a handle-relative,
  no-replace operation and the exact worktree journal. It refuses
  unknown entries, read-only files, aliases and locked descendants
  rather than discarding or replacing them. The
  [native qualification](../internal/development/planning/research/vcs/WINDOWS_TOPOLOGY_QUALIFICATION.md)
  covers resuming after process exit, not filesystem power loss.
  Ordinary branch switches can also change a tracked file's basename
  by ASCII case alone within the same parent. The journal verifies the
  exact physical spelling before moving the old file and preserves any
  unexpected third spelling instead of overwriting it. The same
  checked pair is recoverable during native fast-forward, Undo and Redo.
  Undo and Redo append to history. See the
  [native process-cut record](../internal/development/planning/research/vcs/WINDOWS_CASE_LEAF_CHECKOUT.json).
  On Windows, explicit `materialize --safe-links` can also create
  checked file and directory links in a **fresh** destination when
  the OS allows link creation. The
  [native link proof](../internal/development/planning/research/exchange/WINDOWS_DETACHED_LINK_EXPORT.json)
  covers standalone and explicitly bound Gitlink output, as well as an
  explicit fresh checked checkout during Git import. The
  [native archive fixture](../internal/development/planning/research/exchange/REPOSITORY_LINK_ARCHIVE_RIPGREP.json)
  also restored checked links from an offline named-ref backup. Native
  Windows can observe relative NTFS links in status and diff,
  and stage them explicitly with `add --safe-links`. Recursive
  staging treats directory links as leaves. Missing checked links can
  be restored from either committed source or the exact staged index.
  Scoped local Project exports preserve both physical link kinds when
  the same selected owner supplies the full target. These features do
  not add in-place link retargeting or Unix tooling on Windows.
- On Windows, full trusted-host task sources can retain checked links
  when the OS permits their creation. The
  [native qualification](../internal/development/planning/qualification/WINDOWS_CHECKED_RUN_LINKS.json)
  covers serial and full isolated Project worktrees. Declared-only
  tasks still use ordinary selected paths and will not follow a
  symbolic link as a substitute for a declared file. A Windows
  development Run does not acquire protected publication authority.
- For portable inspection of stored link text without creating a link,
  select `materialize --literal-links` from a supported fresh output
  path. A faithful bare Git history can be reviewed even when its full
  tree is not a valid working tree on the receiving host.

Keep real backups and drill recovery on the target filesystem. A test
on one native volume does not automatically qualify network shares,
removable filesystems, cross-device renames, filesystem case options,
or all possible junctions. If publication requires an atomic new
directory, keep its prepared workspace on the supported target
filesystem and choose an unused destination.

## Execution and operational scope

| Capability | Platform considerations |
| --- | --- |
| Ordinary trusted task execution | Host authority is explicit. Windows uses the optional native host runner and native process ownership; the same CLI is not proof that every Unix runner feature is enabled there. |
| Optional OCI workflow | Requires a compatible host provider and available digest-pinned images. Container tooling is distinct from core CLI portability. |
| Restricted static runner | A Linux x86-64 build and qualifying enforcing kernel are required. Refusal is not an instruction to fall back to an unconfined program. |
| S3 and ZeroS3 operations | Require the appropriate compiled adapter and operation-specific provider qualification. Immutable mirror reads do not imply conditional-write support. |
| Local previews and rollouts | Available profiles serve on loopback; they are not public managed hosts. Consult exact provider qualification before relying on process ownership or restart behavior. |
| Guarded maintenance | Tools identify their specific physical format and platform prerequisites. Do not treat ordinary pool inspection as safe live reclamation. |

Native qualification includes cases that a happy-path demo would miss:
concurrent metadata users, process owner disappearance, effective
resource limits, a failed deployment that keeps prior output serving,
and interrupted restores into new directories. A claimed pass should
identify the native target and exact source revision. Results for
stock commands must not stand in for real Docker, object-store,
Windows, or enforcing-kernel evidence.
