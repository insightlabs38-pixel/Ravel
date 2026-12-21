# Local Linux build candidate

An installed native executable can run the portable branch, clone, and
two-repository offline restore demonstration without rebuilding:
`python scripts/portable_demo.py PATH_TO_RAVEL --json`. It creates only
disposable local fixtures and does not require Docker or a remote provider.

`bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz [core|full] [--static-musl]` builds the selected profile from the exact committed source, never from dirty checkout bytes. It records source revision, host target, compiler and per-file checksums, normalizes archive metadata, extracts the archive into scratch, rechecks those bytes and runs the protected two-repository Change Set, static rollout and restore dogfood using the extracted binary. Only after those checks does it publish the new local file without overwriting any destination.

The default `core` profile does not enable optional features. `full` includes backend, S3, and signing, and includes the optional restricted static policy on eligible Linux x86-64 revisions that declare it. The extracted executable must expose the requested feature set and pass the core dogfood. Installed providers, kernel permissions, credentials, and trust inputs still belong to their individual workflows.

The driver uses Linux, Rust/Cargo, Bash, Python 3, curl, and GNU tar/coreutils. It defaults to the native host target. This makes a local candidate only. It does not tag, upload, open a release, or submit anything.


The package script now requires the executable itself to report the selected
source revision and compiled feature list, both before sealing and after
unpacking. This catches a stale binary even when two source checkouts reuse
the same Cargo output directory. `ravel --json build-info` reports these
compile-time properties without looking for a repository; an ordinary
unstamped build reports no package revision. The embedded revision is not a
signature. For a historical revision that predates this check, use the package
script from that revision rather than expect an unstamped binary to qualify.

## Linux x86-64 without a glibc requirement

On a Linux x86-64 build host with `musl-gcc`, `readelf`, and the
`x86_64-unknown-linux-musl` Rust target installed, run:

```sh
bash scripts/package-local.sh REV NEW_ARCHIVE.tar.gz core --static-musl
```

Set `RAVEL_MUSL_CC` if the musl compiler is not named `musl-gcc`. Both
the compiled and independently unpacked ELF must lack a dynamic
interpreter and shared-library dependencies. The manifest records the
target and `static-musl` linkage. The package still runs the extracted
Project dogfood. Individual workflows may require external tools.

Exact core source `0419d9f`: archive 8,507,453 bytes, SHA-256
`23eab94efa6dc77fb8ed23043eb9e504860dc1ad427a5aaeec5ec9bb5adb0bf5`.
An independent extraction repeated the ELF and exact revision checks,
1 MiB gate, protected Project reconciliation and offline historical
preview. Core does not include backend, S3, or signing. The default
package and the exact optional-provider qualification remain separate.

The full static profile at exact `42ee235` used 12,506,443 bytes
(SHA-256 `33449db1f73789e4c10eaf71197354446f6f18597c362b730cfaa1827a0a2eb6`).
The unpacked binary passed the same static ELF and 1 MiB checks, an
exact push-and-clone against real loopback RustFS, and native signing
with explicit repository scope. It validated backend configuration
and status without starting Docker. This is a private candidate.

## Private static Linux candidate at fde2889

Exact full source `fde2889`, 13,244,922 bytes, SHA-256
`5f8f899a1fa5c94e5c9444cfe21ed297b50c112dc5179d041639bc8440f0a801`.
The integrated Linux gate passed 825 tests including both reftable
cases. An independent unpack verified the exact compiled revision, four
optional features, no ELF interpreter or shared-library dependency,
the 1 MiB gate, and offline two-repository recovery. The archive and
checksum were sent privately to the owner.

## Private static Linux candidate at 7d249b4

Exact full source `7d249b4`, 12,766,502 bytes, SHA-256
`45f9c6d8e81db1c9f896a64f4126815e45578664e358f05d8eca8b47b32bd4f7`.
The independent unpack checked that there was no ELF interpreter or
shared library requirement, verified the exact four-feature profile,
and passed the unchanged 1 MiB stack gate, portable demo, protected
two-owner workflow and real RustFS backup resume in both Runtime scopes.
The same binary and a real QOI result came back byte-for-byte with the
originals offline; the read-only replay used five parts and fetched none.
This is not the earlier video build or a public release.

## Integrated private static fallback

Exact full source `f5b92ec`, 12,741,817 bytes, SHA-256
`6414ef65e18ba4b7c1d8422aafb593f240189ccd59e4516743a861642c20da93`.
Independent unpacking verified the embedded revision, all four features,
static ELF and the unchanged 1 MiB stack. The packaged binary passed
protected two-repository reconciliation, rollout and thin restore.
It also independently backed up and recovered a 34,904,048-byte copy of
the packaged engine plus an exact QOI output after moving both original
Runtime directories offline. The native enforcing-policy proof is
separate. This did not replace the video build.

## Current private full build

Exact Linux x86-64 source `c117053`; archive 12,421,129 bytes, SHA-256
`7bd54670d8c7294b8214bd10752d8919385101f5d9ab6f190066e13a0e73645c`.
The executable needs glibc 2.39 or later. Its source passed 767 tests
with no failures, and the unpacked package independently recovered and
rebound a packed 32-owner pool. No public artifact or release.

## Earlier private full build

Linux x86-64, exact source `8e84d382c52f5c51e728d262a9cc000898a55c63a0665519c6527c57ebd43718`.
The archive has 11,899,361 bytes and SHA-256
`420bd2c18abc1e717b08a33d069df46288023da3a0ea18df71c69c59ae6d8ecc`.
The exact full Linux suite passed 676 tests, zero failures, 88 dedicated
ignores, the 1 MiB CLI gate and protected reconciliation/rollout dogfoods.
The independently extracted binary reported the exact embedded revision,
then rehearsed a reviewed QOI SHA-1 ref set with the original remote offline.
It also rebuilt QOI from an archived two-repository release: the stable
outputs matched, process-dependent differences were identified, and
selective rebuild succeeded with an unneeded executable offline.
No public package, native Windows package, or public release is implied.

## Previous video fallback

Linux x86-64, exact source `e3c0bd593fb26a21b9c0bb448822bde0777eb90e54678164ce86ed15a8a18cb4`.
The archive has 11,646,958 bytes and SHA-256
`951c5f7d665529c2db7ed1922fa0f54d9f5dd5bc927fae8042d7b95f83af15ae`.
The exact full suite passed 659 tests, zero failures, 88 dedicated ignores,
the 1 MiB CLI gate and the protected local workflows. A first parallel
run hit the existing shared-pool observation timeout; all assertions passed
with two test harness workers without changing the runtime limit or coverage.
The unpacked build separately passed the moved QOI worktree's exact offline
Git round-trip and the last-healthy and offline historical rollout exercise.
This is a private Linux candidate, not a native Windows package or public release.

## Earlier full build and self-hosting witness

Linux x86-64, exact source `7482c0a81af9ffdf15b5d927186ce247681dda4617aa13b98d825887a193dbc1`.
The archive has 11,586,268 bytes and SHA-256
`13f26ad64caff41576161e3ef272789f9b5caaa88c602de86a4c10ef80e002ee`.
Exact source passed 654 tests, zero failures, 87 dedicated ignores and the
1 MiB CLI gate. The installed build passed packed Git ancestry/fsck,
thin Project replay, offline release source recovery, output-level
rebuild checks, protected reconciliation and last-healthy restart.
Separate [self-hosting evidence](../research/ci/SELF_HOST_RAVEL_QOI.md)
rebuilt this exact revision with a real QOI companion. No public release.

## Previous integrated shared-pool and thin Archive build

Linux x86-64, exact source `cf2e9bd32a9c300a188f20597d5ab3b645a09ba9867d87c963ee0d79acd555db`.
The archive has 11,505,448 bytes and SHA-256
`af68f3c03612b30cac5baa64bb023a4b0780c7a1fe9c16125c658c3e8e3142ef`.
Exact source passed 649 tests, zero failures, 86 dedicated ignores and the
1 MiB CLI gate. The extracted binary recovered and rebound a two-member
shared pool offline, replayed an exact thin Project archive, compared
recorded releases, and passed protected reconciliation and last-healthy
deployment restart. The multi-gigabyte and real-history scale receipts
come from their dedicated subsystem runs, not this repeat qualification.
Private candidate only; no public release.

## Previous paged S3 candidate

Linux x86-64, exact source `b2a60721c1fbb338a2a6aedf76274b224be56eebd65a24234a56594bf5c9b6f7`.
The archive has 11,485,966 bytes and SHA-256
`e69bf9f5a777efa2c7a94e0bfb24e47a94aa81fa532057459bdc6d5530aa5c39`.
Exact source passed 641 tests, zero failures, 85 dedicated ignores and the
1 MiB CLI gate. The installed build independently verified a real paged
RustFS Project, a two-ref offline Project archive and exact checkout, and
the protected reconciliation and healthy deployment restart workflows.
The full 132,003-object provider holdout is separately reported in the
[S3 subsystem evidence](../subsystems/exchange/S3_REMOTE.md).
This candidate was delivered privately, not publicly released.

## Previous wide shared-pool build

Linux x86-64, exact source `32b881cf24f997e1744dfda659d6d4482e2cbbf0638415739297db5b2aff5f76`.
The archive has 11,412,622 bytes and SHA-256
`a2cc011a0917fe622eb5d49cc6310fe595fc7c34291b282557385f6f1d01bfee`.
Exact source passed 634 tests, zero failures, 85 dedicated ignores and the
1 MiB CLI gate. The unpacked executable independently checked exact QOI
Git pack objects and parents, ran the protected reconciliation and restart
workflows, and completed a two-member offline shared-pool restore and rebind.
This is a private candidate, not a public release.

## Earlier qualified private builds

Exact Linux x86-64 source `37b65600d75b93f5ece348156eb3e23c708750e37aa738dc179232b02beffb92`:
10,217,114 bytes, SHA-256 `e11e48b9470d132aa3464df019e585ad556cefac7826cad9621eed349c8a9f9e`.
Full Linux qualification passed **534 tests, zero failures**, with
66 dedicated ignores, strict lint, a 1 MiB CLI stack check and the
protected Project workflow. The independently unpacked binary refused
a stale exact pull with the source payload withheld, then applied the
pinned 356-Commit revision and deeply verified its checkout. It also
matched an independent Git census across the full 2,381-Commit ripgrep
history without changing selected refs, verifying Blob contents, or treating
signature metadata as trusted.
[Exact installed receipts](PINNED_PULL_AND_GIT_CENSUS_INSTALLED_PROOF.json).
Private build only; no public release.

## Previous ancestry and shared-retention build

Exact Linux x86-64 source `05c48454cd87d4fe73af0103a218cc7f8b8b47237dcb0813daeb9cb21424eb37`:
10,219,978 bytes, SHA-256 `ca7ebbbd05470e0fe6c27c11fc04efe7dc30834170e9500b9ea505a247d4c461`.
Full Linux qualification passed **532 tests, zero failures**, with
66 dedicated ignores, strict lint and the 1 MiB CLI stack check.
The unpacked build verified a 242-commit remote comparison, preserved
the exact shared-pool root receipt over an offline move, and distinguished
a published Project archive from staged retention in two independent
fixtures. The ordinary protected Project workflow passed.
[Exact installed receipt](ANCESTRY_AND_RETENTION_INSTALLED_PROOF.json).
Private build only; no public release.

## Previous workspace and physical pool build

Exact Linux x86-64 source `3c812b67316455098f02a8fd0a7a95a6e5489a523f4fe3f7b387951ad9537600`:
10,209,439 bytes, SHA-256 `90852bcf5449712bc63bd8c7a32ed7d875d69c5543b476acaa7d2173a94184cd`. Full Linux qualification passed
**530 tests, zero failures**, with 66 dedicated ignores.
The unpacked binary reproduced two independently writable workspaces,
a two-physical-pool inventory with partial bindings, and all 335 draft
files with the original sources offline. Strict lint, no-default checks,
the protected Project workflow and 1 MiB CLI smoke passed.
[Installed receipts](WORKSPACE_AND_STORAGE_INSTALLED_PROOF.json).
[Hosted fast CI](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50563683490)
and [OCI qualification](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50563683444)
passed on this source. This is a private package, not a public release.

## Previous offline draft transport and materialization build

Exact Linux x86-64 source `1d7b2e5006c9a4e0a71105707f1dbedbf596156ff811220ee5fc7294c6f510f4`:
10,160,366 bytes, SHA-256 `008a2345649e268a5556438892160f81b3587988af6b198d4c6032812fd34544`.
Full qualification passed **526 tests, zero failures**, with 66 dedicated
ignores, strict lint and a 1 MiB main-stack check. The unpacked build repeated
the protected Project workflow and the manifest-only bisect regression.
With its prior capsule, a 6,666-byte draft update rebuilt the exact
28,544,189-byte full capsule. A separate fixture materialized 335 matching
files and executable modes across three offline repositories, including
an unchanged component. No Snapshot or Ref was published.
[Installed receipt](OFFLINE_VIEW_INSTALLED_PROOF.json).
[Hosted fast CI](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50561254383)
passed. This is a private package, not a release.

## Previous portable draft review build

Exact Linux x86-64 source `68543efdd2137736188392c9dac1025f0d6eec0a1751d9f8e2d133a022b1cd86`:
10,139,433 bytes, SHA-256
`07a68832a2715130e9ffcbb1c272c8fed60f8b2db833da84a99769342949d819`.
Full qualification passed **523 tests, zero failed**, with 66 dedicated
ignores. The unpacked build repeated the protected Project workflow and
read back an exact two-repository offline draft review.
[Installed receipt](OFFLINE_DRAFT_INSTALLED_PROOF.json).
[Hosted fast CI](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50559858365)
passed. The macOS portability run of this source failed to create a
non-UTF-8 test file on APFS. The subsequent fixture-only commit
`1bf9719` keeps the Unix alias test and the Linux invalid-byte test
separate, without changing runtime behavior.

## Previous Project regression build

Exact Linux x86-64 source `3d77288511661080dd923e842fa8c9301b6dce4d4b861c6d1f125c95c2b6f969`:
10,097,357 bytes, SHA-256
`fed7df97bbc4a67cfa286c35c226bd8ab23b09d5c5047aed56e701ab1d43fc49`.
Full qualification passed **519 tests, zero failed**, with 66 dedicated
ignores; format, strict lint, no-default check, 1 MiB CLI stack and the
protected Project workflow passed. The first run exhausted temporary
space in simultaneous storage fixtures. The same full gate passed
with independent tests serialized and no assertion or selection change.

The extracted binary replayed the protected Project workflow and
independently reproduced a mount-only CI regression with unchanged
native pins. [Installed receipt](PROJECT_BISECT_INSTALLED_PROOF.json).
[Hosted fast CI](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50557435029)
passed on the same source. No public release.

## Previous storage diagnosis build

Exact Linux x86-64 source `a4e31e9a5a6552d26849a177295e9d4d470ab1bfb862b5e5ae0c3f2294ccf0e4`:
10,079,309 bytes, SHA-256
`1cbe41d6906036247fa6b38edb0ed778d48535909b4318547adb8c21a6932b29`.
Full qualification passed **511 tests, zero failed**, with 65 dedicated
ignores; strict lint, format, 1 MiB CLI stack and protected Project
dogfood passed. The unpacked binary independently made an exact packed
clone of the Ravel 355-commit fixture, observed all storage groups
without changing objects or refs, and distinguished the three new
ordinary loose records after a successor Commit.
[Installed receipt](BOUND_STORAGE_INSTALLED_PROOF.json).
The [separate exact hosted RustFS lane](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50554922048/job/155992090089)
passed all eight actual provider tests. No public release.

## Earlier private full build: 46eb0b9

Exact Linux x86-64 source `46eb0b98f7d323942a7e84855649d34555fb262f3b6156e9c0619d318c9710e5`:
10,074,486 bytes, SHA-256
`de4119c858186ccd5603f57e775810b9fe9f742afffa63b8cd8ae9416dd45b23`.
Full qualification passed **509 tests, zero failed** with 65 dedicated
ignores; strict lint, format, 1 MiB CLI stack and protected native
Project dogfood passed. The unpacked binary independently used a
grouped packed clone as one of two component repositories, committed
an ordinary loose successor and restored all 571 exact files from a
45,427,847-byte base plus 3,485-byte thin increment while both
originals were offline. [Installed receipt](GROUPED_CLONE_INSTALLED_PROJECT.json).
The [same-source hosted RustFS lane](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50551736327/job/155982134208)
separately passed all eight real-provider tests. No public release.

## Earlier private full build: a977bce

Exact Linux x86-64 source `a977bce72150074e35bfb0131dde34652f4e80809cb7d94e940539f6227a0048`: 10,076,253 bytes;
SHA-256 `07653a1ebbe4b29c544d6336518510bb8d70fc23c17b4281b72570ea2ddbad04`. Full qualification passed **506 tests, zero
failed**, with 65 dedicated ignores. Strict lint, formatting,
1 MiB stack and protected Project verification passed. The unpacked
build reproduced byte-exact large and small selected exports on RustFS.
It also exercised the explicit ZeroS3 command adapter against stock
ZeroS3, checking conditional Repository updates, stale refusal, and a
deep two-component Project restore. These are private candidate tests,
not a public release or a provider-wide compatibility claim.

## Earlier private full build: b9904bf

Exact Linux x86-64 source `b9904bf91e271ff87a66ac05cfb5cd4f0467b16b1dcde4d2664b7a820642915f`: 10,059,436 bytes;
SHA-256 `abe1d6d63199c9d240cf38ce8b858560a12f3cc9980b240042f39a4217641bdd`. Full qualification passed **504 tests, zero
failed**, with 65 dedicated ignores. Strict lint, formatting,
1 MiB stack and protected Project verification passed. The unpacked
build captured and exported both large and many-small exact CI artifact
fixtures. Atomic publication and per-record provenance checks are covered
in the native gate.

## Earlier private full build: 5e730c9

Exact Linux x86-64 source `5e730c97e9691524877ce32ee0e2415c24b9523d5a09c5708d5f5da5ebfd7eba`: 10,042,138 bytes; SHA-256
`779a1f10ff31d2a469896b5edce5e4885888ac133a74cc754cc7603df9aa1810`. The combined all-feature gate passed **501 tests, zero
failed**, with 65 dedicated ignores. Strict lint, formatting, the
1 MiB CLI stack and the protected Project workflow passed. The installed
binary independently pushed, reconciled and deep-restored segmented
and many-small-object Repository fixtures on RustFS. It also matched
actual pack file allocation and exported only exact requested Project
paths with an unrelated owner offline. This is a private candidate,
not a release.

## Earlier private full build: d69d06c

Exact Linux x86-64 source `d69d06c261e6acfe43ee646db2bae33c0c6f851cfaa9cabc492be0c27799d960`: 10,027,534 bytes; SHA-256
`47b2f0e46bf21a7a78ea15bf01af313bd20b14545c7ff1d487fe8d13a8c3ad29`. The combined all-feature gate passed **498 tests,
zero failed**, with 65 dedicated ignores. Strict lint, formatting,
the 1 MiB CLI stack and the protected Project workflow passed.
The independently unpacked Linux executable published two full Project
fixtures to disposable loopback RustFS, reconciled their exact refs,
then cloned and deep-verified the large segmented and 512-small-body
controls. The [exact hosted RustFS workflow](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50540728813/job/155947746169)
passed all eight provider exercises. No public release was created.

## Earlier private full build: ef76527

Exact Linux x86-64 source `ef765274b7d55371ed102cd0a8a64d53d9ac055918475454f0cdfb4e98d94eda`: 10,020,737 bytes; SHA-256
`2e38338d2e26afe4496add50d5984885d6fbde357ee573b2aa501bfb2df7cf27`. The combined all-feature gate passed **496 tests,
zero failed**, with 64 dedicated ignores. Strict lint, formatting,
the 1 MiB CLI stack and the protected Project workflow passed.
Independently unpacked Linux checks verified detached-source Git import,
atomic whole and selected Project materialization, exact workspace
catalogs, and published Change Set queries with the owning repositories
offline. This is a private build, not a release.

## Earlier private full build: dd9cfe6

Exact Linux x86-64 source `dd9cfe6a66185aa0eaac8802447ec47bb1399468e9f95ccfca33a70a036b12e6`: 10,022,948 bytes; SHA-256
`1a542f588a74c92becfcf7ea366acecd52084b6fe5659a85508585f0b32e78ee`. The combined all-feature gate passed **492 tests,
zero failed**, with 64 dedicated ignores. Strict lint, formatting,
the 1 MiB CLI stack and the protected Project workflow passed.
Independently unpacked Linux checks verified a direct packed clone, exact
guarded standalone transfer, read-only Git inspection and guarded pack
repack. The [exact hosted RustFS lane](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50535644361)
passed separately. This is a private build, not a release.

## Earlier private full build: 08fd0d4

Exact Linux x86-64 source `08fd0d437f66d28221009ab4e9128855fb7b6ae865976f3b3e107ddc91c3f9f5`: 9,988,049 bytes; SHA-256
`e7d9b42fd966563498af9727c6249a98029df3268a270d76565a460f11ec0bdc`. The combined all-feature gate passed **488 tests,
zero failed**, with 64 dedicated ignores. Strict lint, formatting,
the 1 MiB CLI stack, and the protected Project workflow passed. The
unpacked exact CLI also verified cross-mount sparse filesystem export,
typed environment merges through an actual C build, and read-only
pack-size previews against both real raw and compact replacements.
The [hosted RustFS lane](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50532929222) and ordinary CI passed this exact source.
This is a private build, not a release.

## Earlier private full build: 295de28

Exact Linux x86-64 source `295de284157f513991d98ec2f93b4e9af6593f63d263a65849caa57b26c41293`: 9,976,655 bytes; SHA-256
`4048b3e547a6df0bef02a4b838944260f714426b0909767022152e88de3901a9`. The combined all-feature gate passed **484 tests,
zero failed**, with 64 dedicated ignores. Strict lint, formatting,
the 1 MiB stack, protected CI, watch, coherent rollout, and exact thin
restore passed. The unpacked CLI independently proved dependency-aware
plain Project export, damaged-chain diagnostics and intact retry,
managed Change query anchors, and equal exact Project bisect receipts
across 8 and 320 published Snapshots. The package is private, not a release.

## Earlier private full build: 5684fc7

Exact Linux x86-64 source `5684fc79a5e26b8875ccec2c800d527be3de0b01b22617342b161945aa788167`:
9,944,719 bytes; SHA-256
`3cc0ddf1ab398b5a6391080a4f65a4a61d51742747915880e7f3bbfe290e03ff`.
The combined all-feature gate passed **477 tests, zero failed**, with
63 dedicated ignores. Strict lint, formatting, 1 MiB main-stack proof,
protected CI, watch, coherent rollout, and thin restore passed.
The extracted executable matched its manifest/source stamp and
independently refused stale selections, read verified Project pins with
the object bank offline, and deeply verified an exact guarded full
restore of both repositories after reopening the bank. [Hosted RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50528388577)
passed at this exact source. This is a private build, not a release.

## Earlier private full build: 2a9a31a

Exact Linux x86-64 source `2a9a31ac97d81ba98c824e007594b2c60f3a7e97d40d53120dc887ec29454c57`:
9,924,645 bytes; SHA-256
`6a9d027f5fc9480607e2b7619553719887af7d466decb8931e0b000840cb1741`.
The combined all-feature gate passed **476 tests, zero failed**, with
63 dedicated ignores. Strict lint, format, the 1 MiB main-stack smoke,
protected CI, watch, coherent rollout, and exact thin restore passed.
The unpacked executable matched its manifest and embedded source.
Independent native CLI checks applied the exact real preset insertion
through a merge, then matched six partition receipts including file,
hunk, and tiny control splits. The first extraction fixture hit local
ENOSPC; rerun on separate writable scratch without changing any check.
This is a private build, not a release.

## Earlier private full build: 71018a3

Exact Linux x86-64 source `71018a3e02d402313719e7084872696acadbfc46275ba58c91722aa4f68102f9`:
9,920,146 bytes; SHA-256
`7e10894cead336312fba94bd76f47cf79e15a7574e536f13780cf0e3cd5e5bfa`.
The clean combined all-feature gate passed **474 tests, zero failed**,
with 62 dedicated provider or measurement ignores. Strict lint, formatting,
the 1 MiB main-stack check, protected CI, watch, coherent rollout, and
exact thin restore passed. The unpacked executable matched its manifest
and embedded revision; a separate restore deep-verified all 1,728
Snapshots and exact refs from a 16-repository archive.
This is a private build, not a release.

## Earlier private full build: 0b4cc19

Exact Linux x86-64 source `0b4cc1940b7b6b305b20f2eef0be5512ecf6311fec8e9d9d624f568057e777e5`:
9,923,515 bytes; SHA-256
`1e659814998bea0a6b8e96d84f80cf447659aca61bd06b613d09c36a1363dc0e`.
The clean combined all-feature gate passed **469 tests, zero failed**,
with 61 dedicated provider or measurement ignores. Strict lint, formatting,
the 1 MiB main-stack proof, protected CI, watch, coherent rollout, and
exact thin restore passed. The unpacked binary carried the exact source
stamp, matched all 40 retained task-log suffixes from the native CLI
fixture, and exposed the new populated Git and Project S3 routes.
The independent [Windows Git mode qualification](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50518711725/job/155878982366)
passed both Git input formats; structural worktree transitions are still
not qualified on Windows. This is a private Linux candidate, not a release.

## Earlier private full build: 1564fbf

Exact Linux x86-64 source `1564fbfa3bd57e2ae24d46fd9fed7c5ef1889a5bb95b4d49c5025bdc88f0d75f`:
9,885,891 bytes; SHA-256
`6ecd57d81835d45b178d70e3f0a3c19c7897918ff94643e4b5c0396b3ff3f523`.
The clean combined all-feature gate passed **460 tests, zero failed**,
with 61 dedicated provider or measurement ignores. Strict lint, formatting,
the 1 MiB main-stack proof, and protected CI, watch, coherent rollout and
exact thin restore passed. The extracted executable matched its manifest
and embedded revision and repeated all 80 exact Project history rows on
the real 320-Snapshot holdout. [Hosted RustFS](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50516668284/job/155872603886)
passed the provider lane. This is a private candidate, not a release.

## Earlier private full build: 38902e1

Exact Linux x86-64 source `38902e1677b7484a8ff7b4c14a4036fa6764699cda709c2c9d1beee52c1a3258`:
9,836,858 bytes; SHA-256
`b438771d75b86becabf872fb5c3ca63a080c8277c058ca87dead7ef199191a66`.
The clean all-feature gate passed **454 tests, zero failed**, with
57 dedicated provider or measurement ignores. Strict lint, formatting,
the 1 MiB main-stack proof and the protected Project workflow passed.
Running the suite serially on cleared scratch addressed an earlier ENOSPC
from overlapping large fixtures without changing any assertion or coverage.
The unpacked executable independently matched the 294-commit structural
merge against Git, preserved all 35 real CMake preset rows in order,
and passed the protected workflow. This is a private candidate, not a release.

## Earlier private full build: 62cf38e

Exact Linux x86-64 source `62cf38e2406edba7099e0b68a37cf13685d072e2d693e1eb643ea353b218c1e3`:
9,797,564 bytes; SHA-256
`635dd4916d2a769a0bde6fe03e76e51010af04186e8215a91b524a2b1cb61131`.
The clean combined all-feature gate passed 445 tests, no failures,
56 dedicated ignores, formatting, strict lint, 1 MiB CLI and protected
Project dogfood. Extraction repeated the protected workflow and the
reversible topology fixture over 322 Git commits. Actual v16 refused
verification and writes on both packed v17 receivers while still
accepting ordinary restores. This is a private candidate, not a release.

## Earlier private full build: c331ea2

Exact Linux x86-64 source `c331ea2c52e1aff127f793b0d763221d786eba38da7f7039d00057c9aaebd381`:
9,794,207 bytes; SHA-256
`5f9bd8fb8cf7c47527064380e194dec9e8c91ef71bc59b1db822ba7b5b049a6b`.
The combined all-feature gate passed 436 tests with no failures (56 dedicated
or measurement-only ignores), formatting, strict lint, the 1 MiB main-stack
smoke, and the protected Project workflow. The extracted executable repeated
the protected workflow and both directions of a real Git topology switch
under a 96-descriptor limit. The actual v16 executable independently refused
verification and writes on both packed v17 restore modes, while accepting the
ordinary receiver. No tag, public release or submission was made.

## Independent build roots

The `stable-linux-paths-v1` recipe remaps Rust source, registry and generated
target paths before compiling. Its package cache is namespaced by recipe and
revision, not shared with ordinary developer builds. This addresses a real
test failure: the previous warm and independently clean packages passed the
same workflow, but diagnostics embedded distinct extraction directories.

At exact source `f287a487b8c3e3b481c4b106de21ed4b8e3f31b827a56e1030df9e0c1763432b`,
two clean `full` builds on Linux x86-64, Rust 1.85.1, with different source
and target roots both passed the extracted-binary dogfood and produced 9,397,213
identical bytes. Archive SHA-256:
`db26e449e6e1c666c64cf4a8022da7ee40c30a86cc6ff7bbd1810b75ab953f99`.
This is a same-host/toolchain result, not a claim across linkers, compilers,
dependency configurations, or other platforms.

```sh
scratch="$(mktemp -d)"
mkdir "$scratch/short" "$scratch/independent-longer-root"
CARGO_TARGET_DIR="$scratch/short/target" bash scripts/package-local.sh REV "$scratch/short/ravel.tar.gz" full
CARGO_TARGET_DIR="$scratch/independent-longer-root/target" bash scripts/package-local.sh REV "$scratch/independent-longer-root/ravel.tar.gz" full
cmp "$scratch/short/ravel.tar.gz" "$scratch/independent-longer-root/ravel.tar.gz"
```

## Native ZIP smoke outside Linux

`python scripts/package-portable.py REV NEW_ARCHIVE.zip [core|full]`
builds an exact native ZIP on the host, without requiring Bash or GNU tar.
It requires Git, Python 3.12 and the pinned Rust toolchain. It checks the
stamped revision/profile and manifest after unpacking, then runs a regular-file
switch in both directions and an exact local transfer and deep-verify.
The output needs a filesystem supporting an atomic same-volume hard link.
An occupied or concurrently created output is never replaced.

This is a package and installability smoke, not an authorization to publish,
a package signature, a cross compiler, or a byte-for-byte reproducibility
claim. Use the path-normalized Linux tar recipe for the tested Linux
reproduction procedure. Optional compiled features do not make unsupported
runtime providers available on that host. The scoped hosted ZIP smoke uses
the [GitHub setup-python action](https://docs.github.com/en/actions/tutorials/build-and-test-code/python)
on native Windows and macOS and does not upload the generated files.

The first exact local ZIP used source `0986b93`, Linux x86-64 and Rust
1.85.1. All extracted checks passed. The 6,133,548-byte core archive was
`b19b897ea0775144c4db350aedc918048790ac04c1b235443105c7f19cd97002`
(SHA-256). An occupied filename was also refused without changing its bytes.

The exact recipe checkpoint `644c341` passed both hosted native core
package jobs (50488365907). macOS produced 5,366,874 bytes (SHA-256
`990ae5c4806b873bf2fbe64f8026f99256c588247894991301a70064b0f2a33b`);
Windows produced 4,995,835 bytes (SHA-256
`fb27f8f3e74a7ffdda33d3908792ff4581e596173e64c28377bf9ed685feaf34`).
Both verified and executed their unpacked archives; neither was published
or retained as a public workflow artifact.

## Integrated checkpoint: 19 December 2026

Exact source `5d2ba2b3f2516ba436555c6ad38256cc446b8f96bfa2a9f4ea201ec9232bc840`
passed the clean Linux x86-64 full gate: **421 passed, zero failed,
53 dedicated ignores**, including the protected Project dogfood and 1 MiB
CLI stack checks. Its full archive was **9,709,442 bytes**, with SHA-256
`90d26e940384ffd3ae89a9f8bff988ef5df681c077d983ded60e385af3192b05`.
The extracted binary identified the exact revision and passed the
protected workflow independently. Version 16 at `000316f` reopened
ordinary restores but refused both read verification and attempted
staging on packed single-revision and named-ref v17 receivers.
The refusal left each database unchanged; the new binary verified each
closure and found no staged change. The build was a private test candidate,
not a tag, public archive, or submission.

## Optional warm dependency cache

When packaging several different revisions on one Linux host, set
`RAVEL_PACKAGE_REUSE_DEPENDENCIES=1` and an explicit `CARGO_TARGET_DIR`
to reuse Cargo dependencies for the same toolchain and profile. A
separate advisory writer lease protects this cache. Each build cleans
the Ravel crate before compiling the selected source, verifies its
embedded revision before and after extraction, and runs the same
protected Project dogfood. The archive retains the selected commit's
timestamp. With no explicit cache, or without `flock`, the earlier
revision-private recipe remains available and no shared cache is used.

Observed on one Linux x86-64 toolchain, with the two complete checked
revisions built in opposite order in independent cache roots:

| Revision | Cold | With dependencies warm | Archive |
| --- | ---: | ---: | ---: |
| `4d5971e` | 306.6 s | 92.7 s / 95.0 s | 9,658,044 B |
| `5d2ba2b` | 293.4 s | 103.9 s | 9,709,442 B |

The warm archives matched both their cold counterparts and the
earlier revision-private builds byte-for-byte. Each cache occupied
633.0–633.9 MB, rather than retaining
a separate dependency tree for each checked revision. A competing lock
attempt was refused while an independent package writer held the lease.
This is a repeated-revision caching option; a cold build still pays
dependency compilation and warm builds still rebuild the application.
[Raw proof](PACKAGE_CACHE_LINUX.csv).

Reproduce the two cache-root comparison with
`bash scripts/package-cache-holdout.sh RAVEL_GIT_ROOT REV_A REV_B DISPOSABLE_SCRATCH`.
The package driver refuses a linked cache lease before building. The
separate RustFS fixture verifies usable extraction space and the exact
expanded size before executing a pinned download; a short extraction
refuses instead of launching an incomplete binary.

## Static Linux checkpoint: e3ade72

Exact source `e3ade724d95e1850582ac795d8c4bd87a3e89c5c295edbe08fa0a1dc2601c09e`
passed the combined native gate (798 passed, zero failures, 97 dedicated
ignores), both explicit reftable cases, the unchanged 1 MiB main stack,
and protected two-owner dogfoods.

The private Linux x86-64 full archive is **12,856,381 bytes**, SHA-256
`3e2dceca4285a96548fcdb0e94b81d7036cdda32f886012d6d673c2384c8080b`.
Its extracted binary identified that exact revision and four compiled
options: backend, S3, signing and Linux restricted-static. ELF inspection
found neither a program interpreter nor needed dynamic libraries. The
fresh installation passed the portable demo, independent 1 MiB gate,
and exact compact archive path recovery on the pinned Ravel/QOI histories.
It is a private test build, not a provider installation, earlier video
candidate, tag or release.
