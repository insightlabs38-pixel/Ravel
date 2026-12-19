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
