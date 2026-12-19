# Local Git exchange baseline

Use `ravel git import SOURCE --into NEW_DIRECTORY`, then `ravel --at NEW_DIRECTORY verify --deep`. Import stores complete selected local branch and tag histories and their exact SHA-1 to native object map; `git map FULL_SHA1` displays a mapping. It does not populate the working tree. Use `ravel --at NATIVE git export --into NEW_BARE_DIRECTORY` for the reverse direction. Both destination paths must be new. To export only one Commit and its reachable ancestry as a new branch, use `git export --from REV --branch handoff --into NEW_DIRECTORY`. The default branch for this mode is `main`. It omits other branches, tag refs and dirty working bytes; an invalid revision refuses before creating a destination.

The Rust Gitoxide adapter operates on objects and refs locally and does not run Git, checkout, hooks, filters, fetches, or submodules. It handles canonical trees, ordinary and executable files, symlink objects (not symlink materialization), binary blobs, branch refs, unsigned annotated/lightweight tags of Commits, ordered merge parents, exact identity fields, and canonical timezone/date encodings. Nonlocal refs are counted as ignored. The initial adapter accepts complete SHA-1 histories only, up to 64 MiB per decoded object and bounded ref/graph counts. Linked worktrees, detached/unborn HEAD, shallow/partial repos, alternates, history replacement refs, Git links, signed or unrepresentable metadata, and nonportable entry names are rejected. This is not a remote bridge. The adapter does not claim byte-reproducing Git pack compression or persistent Git reflogs.

Import publishes refs and mappings in one SQLite transaction. If decoding fails after the destination is initialized it keeps an otherwise empty repository with no imported refs; it does not silently overwrite it on retry. Export keeps an explicit incomplete marker on an interrupted destination and never overwrites a previously existing destination. Re-run with a new destination after inspecting a failure.

The independent packed fixture tests exact Git refs on both sides, a real two-parent merge, annotated and lightweight tags, differing timezone offsets, executable mode, binary bytes and `git fsck --full --strict`. The separate fixture removes Git from PATH and still round-trips through the Rust adapter.

## Local performance receipts

Rust 1.85.1 optimized binary on the Linux x86-64 development runner, Git 2.56.1, three independent fresh destinations per corpus. All exports matched selected ref IDs and passed strict Git verification. These are small-corpus receipts, not platform-wide expectations.

| Corpus | Selected commits / mapped objects | Import median / max RSS | Export median / max RSS |
|---|---:|---:|---:|
| Seeded 16-file history | 96 / 303 | 0.086 s / 11.7 MiB | 0.181 s / 10.8 MiB |
| [µEmacs](https://github.com/torvalds/uemacs) master `325a8e97973729da7d288e6deb49b36afa0b252a`, two local branches | 245 / 1,620 | 0.250 s / 16.8 MiB | 0.349 s / 10.3 MiB |

The real input pack was approximately 1,000 KiB; its 58 nonlocal refs were counted but not imported. Measured RSS is OS per-child high-water accounting and includes startup. Reproduce with `python3 tests/bench/git_roundtrip.py --ravel target/release/ravel`, adding `--git-source PATH` for a local real corpus.

### Selected branch and disposable compatibility check

Use `ravel git import SOURCE --branch portable/topic --into NATIVE` to select exactly one local branch and its complete history. The native default branch adopts that name, and unrelated branch and tag objects are not imported. This can import an ordinary branch even if an unselected side branch has unsupported Git objects; it does not relax the rules for the selected history or allow unsupported Git administrative layouts.

`ravel git check SOURCE [--branch NAME] [--scratch DIRECTORY]` performs actual import, deep native verification, and reverse export, comparing the exact Git HEAD and selected branch/tag IDs. The disposable check accepts up to 65,536 translated objects and 512 MiB of decoded input; the ordinary import's existing bounds are unchanged. Scratch is removed afterward on success or refusal. No existing checkout, ref, or destination is changed. The adapter still uses its local Rust implementation without launching Git or contacting a remote.
