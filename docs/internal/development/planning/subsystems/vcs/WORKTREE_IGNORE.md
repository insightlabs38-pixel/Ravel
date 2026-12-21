# Native working-tree ignore rules

Put a regular UTF-8 `.ravelignore` file at the repository root:

```text
# One literal path or basename rule per line
build/
.cache
/logs/run.log
**/target/
**/.DS_Store
```

A trailing slash matches only a real directory; a bare literal can match a file or a directory. Matched directories suppress untracked descendants without walking them. An optional leading slash is root anchoring, which is also the default. Lines are trimmed, and blank lines and whole-line comments are skipped. Matching uses exact spelling. Before one literal name, `**/` matches that complete name at any depth, including the root. In the example, any real `target` directory is ignored, but an ordinary file named `target` is not. Other globbing, negation, compound `**/a/b` patterns and nested ignore files are refused or not part of the native profile.

`ravel status --ignored` shows ignored files and directory roots, not every hidden descendant. Tracked modifications and staged entries always remain visible, and explicit staging is unchanged. `ravel status --tracked-only` does not read the ignore file. Root ignore files are never followed through symlinks.

Tracked status reads resolve real directory handles without following links, then open only the ordinary leaf under that anchored parent. Replacing a tracked file or directory with a link is reported as a type change, even if the link target happens to contain identical bytes.

## Monorepo holdout

On a disposable checkout of the selected real ripgrep history plus 96 generated
component output directories, eight alternating CLI pairs matched every status
row byte-for-byte and kept tracked modifications visible. The one basename rule
also matched all 1,100 independently enumerated output roots on the wider
fixture, where individual entries exceeded the existing 1,024-rule limit.
The no-match control varied; this is a rule-coverage and convenience improvement,
not a general latency claim. The fixture leaves Git's original symlink in place
and does not imply native symlink checkout support.

[Raw paired receipts](../../research/vcs/BASENAME_IGNORE_RESULTS.csv).
Run `python3 scripts/basename-ignore-holdout.py OLD NEW RIPGREP_BARE SCRATCH`
with the pinned `compat-holdout` ref. Tested Linux binaries:
`e38e9cfd53eda424cdb8f000eff36cb1545cffe51fc3812fe28b35cbad61b753` and
`5a9746011dc94964b2f32e69c3c1d9c25dfd9bab3a873665feaa5960e30fe9b4`.

### Include untracked files in a literal status scope

`ravel status --path src --path notes.txt` inspects tracked and
untracked changes within those exact paths or directory prefixes.
The root ignore rules still apply. Add `--ignored` to show selected
ignored entries, or `--tracked-only` to be independent of the ignore
file. The scan does not descend into unrelated sibling subtrees or
symlink aliases. A clean selection is not a clean working tree.

Twelve rotated ext4 runs matched the corresponding rows of full status
including tracked edits, untracked rows and ignored roots. For the real
Ravel file tree, median went from 14.20 ms full to 6.74 ms scoped. The
wide grouped fixture was 24.61→5.66 ms and the larger-file control
9.48→5.04 ms. These are narrower queries, not a speedup claim for full
status. Ordinary full results were byte-identical; the final default
path had no median regression in these cohorts.

The first shared scan was exact but raised full-status medians on the
real and wide trees. Specializing the scope checks away from the
ordinary scan avoided that cost. [Final pairs](../../research/vcs/STATUS_SELECTED_UNTRACKED_PAIRS.csv),
[first pairs](../../research/vcs/STATUS_SELECTED_UNTRACKED_FIRST.csv),
and [first-variant source patch](../../research/vcs/STATUS_SELECTED_UNTRACKED_FIRST.patch).
Reproduce with `python3 scripts/status-untracked-scope-holdout.py OLD NEW RAVEL_ROOT SCRATCH REV`.

### Common filename suffixes

A single leading star before a literal filename suffix is supported:
`*.log` and `**/*.log` match at any depth, `/*.bak` only at the root,
and `logs/*.json` only under the literal parent `logs`. A trailing
slash limits the match to directories and their descendants.
These rules are case-sensitive. General wildcard expressions, bracket
classes and negation remain unsupported.

Matches affect untracked discovery and recursive add. A tracked edit
remains visible, and an explicit add can still select an ignored file.
Native tests cover both nested and rooted names, directory-only
inheritance, tracked edits, recursive add, and explicit add.

## Explicit Git ignore interoperability

Add the single line `:gitignore` to the root `.ravelignore` to use
worktree-local Git patterns in addition to native rules. Root and nested
`.gitignore` files use case-sensitive Git matching, including anchored and
directory patterns, wildcards, and negation. Deeper/last matching Git
rules win, but a file cannot re-include an already excluded parent.
Existing native rules still exclude paths. Tracked paths remain visible
and explicitly adding a path retains its existing behavior.

Only ordinary files under the worktree participate; symbolic
`.gitignore` files and user/ancestor Git configuration are not used.
Without the directive, status and recursive staging are unchanged.
See the [Git pattern specification](https://git-scm.com/docs/gitignore).

Scoped status now shares verified ancestor Tree reads across literal
selectors. Windows staging uses the same exact projection to retain
tracked executable modes without rereading a wide directory for each file.
It still prefers an existing staged mode. The
[Ravel holdout](../../research/vcs/SCOPED_TREE_BATCH_RAVEL.json) matched all
32 edited path rows byte for byte in seven alternating Linux runs.
Reproduce with `python3 scripts/scope-tree-holdout.py BASE NEW RAVEL_GIT`.

`ravel add --recursive` accepts `--discovery-entries` and
`--discovery-path-bytes` for wider trusted scopes. The defaults remain
262,144 visited entries and 32 MiB of visited path names, including ignored
entries. A budget refusal leaves the index unchanged. A
[262,145-entry run](../../research/vcs/RECURSIVE_STAGE_DISCOVERY.json)
refused the default, then staged just the one nonignored file at the exact
entry budget. Reproduce with `python3 scripts/recursive-stage-wide-holdout.py RAVEL`.

Use `ravel status --paths-from paths.txt` (or `--paths-from -` for standard
input) to check larger lists in one index and Commit snapshot. Give one
literal root-relative UTF-8 path or directory per line. LF and CRLF both
work; empty lists and nonportable paths are rejected. The default manifest
byte budget is 1 MiB; use `--paths-byte-budget` to change it. In the
[ripgrep-derived checkout](../../research/vcs/STATUS_MANIFEST_RIPGREP.json),
the 115 selected paths matched full status filtered to that same set.
The source snapshot excluded the original symbolic link, which native
working checkout still does not install. Reproduce with
`python3 scripts/status-manifest-ripgrep-holdout.py BASE NEW RIPGREP_GIT`.
