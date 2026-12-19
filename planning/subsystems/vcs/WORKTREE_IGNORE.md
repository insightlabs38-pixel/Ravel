# Native working-tree ignore rules

Put a regular UTF-8 `.ravelignore` file at the repository root:

```text
# One literal, portable root-relative path per line
build/
.cache
/logs/run.log
```

A trailing slash matches only a real directory; a bare literal can match a file or a directory. Matched directories suppress untracked descendants without walking them. An optional leading slash is root anchoring, which is also the default. Lines are trimmed, and blank lines and whole-line comments are skipped. Matching uses exact spelling. Git globbing, negation and nested ignore files are not part of this profile; unsupported rules are refused rather than misinterpreted.

`ravel status --ignored` shows ignored files and directory roots, not every hidden descendant. Tracked modifications and staged entries always remain visible, and explicit staging is unchanged. `ravel status --tracked-only` does not read the ignore file. Root ignore files are never followed through symlinks.

Tracked status reads resolve real directory handles without following links, then open only the ordinary leaf under that anchored parent. Replacing a tracked file or directory with a link is reported as a type change, even if the link target happens to contain identical bytes.
