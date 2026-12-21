# Held: alternate exact alignment for three-way text merges

The current engine allows adjacent non-overlapping replacements. Treating
Git disagreements as bugs would silently change that policy. This experiment
instead asks a narrower question: after Ravel reports a conflict, can an
equivalent alignment across repeated lines recover a reliably corroborated
exact result?

The test-only [candidate patch](EXACT_ALIGNMENT_EXPERIMENT.patch) rotates
single-side hunks without changing either input's bytes, admits only a
bounded number of alternatives, checks a proposed combination in both
orientations, and refuses when successful placements produce different
results. The existing engine is always evaluated first. A result from the
experiment cannot change a prior clean result, checkout, proposal, or ref.

| Independent corpus | Exact file triples | Current Ravel clean | Git clean, either tested algorithm | Current Ravel byte matches | Newly clean candidate | Candidate exact Git matches |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| zlib-ng against 2.1.x | 160 | 74 | 67 | 66 | 3 | 0 |
| Older ripgrep destination against current pin | 160 | 83 | 79 | 79 | 4 | 0 |

The extra zlib-ng successes cluster in one upstream change. Real control
files included repeated declarations, changelog prose, shell completion
and package metadata. Git 2.56.1 was run read-only using both Myers and
histogram, and every candidate gain also recorded both merge orientations.
An independent merger is not an oracle of author intent. In this case,
however, the absence of any exact corroboration is a clear reason to leave
the ordinary resolver alone. Neither a lower conflict count nor a symmetric
result is sufficient evidence of a safe default. The
[zlib-ng evidence](EXACT_ALIGNMENT_ZLIB_NG.json) and
[ripgrep evidence](EXACT_ALIGNMENT_RIPGREP.json) preserve exact source pins,
input/output SHA-256 values and outcomes without storing the file bodies.

## Reproduce independently

Use disposable source trees. The test patch adds only an explicitly
invoked, ignored test harness, not an enabled algorithm. Apply to a Ravel
checkout compatible with `396300032dfc9a595828c3f1882b1300801fe104eb2993505ecd89cb44f3fcf0`.
Pass local Git object stores and the pinned revisions from the receipts to
the corpus driver. The driver acquires text using read-only Git operations
and lets `git merge-file -p` write only to its output stream.

```sh
python3 scripts/ravel-real-merge-sample.py /local/ripgrep \
  3e85c6c148fdce38a99ceeb9d2780dc7b03b4a4f \
  286de9564e511f01f13756c207e9b26ec781591d --into /tmp/ravel-git-triples

git apply docs/internal/development/planning/research/vcs/EXACT_ALIGNMENT_EXPERIMENT.patch
RAVEL_MERGE_TRIPLES=/tmp/ravel-git-triples \
RAVEL_MERGE_OUTPUT=/tmp/ravel-native-triples \
cargo test --locked --lib merge::alignment_study::read_only_merge_alignment_census -- --ignored

python3 scripts/ravel-summarize-merge-alignment.py \
  /tmp/ravel-git-triples/census.json /tmp/ravel-native-triples
```

For a production follow-up, prefer examples with independent known
non-overlapping edits, such as a stable declaration, exact Move, or
structured syntax node. Preserve user-selected conflict policy. Keep
semantic JSON merging and genuinely overlapping content outside the
heuristic. See the [Git merge-file manual](https://git-scm.com/docs/git-merge-file)
for the independently configurable alignment algorithms used here.
