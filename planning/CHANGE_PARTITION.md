# Split a frozen native Change

```sh
ravel change split mixed --revision EXACT_REVISION \
  --first documentation --remainder implementation --path docs/readme.md
ravel change source documentation
```

A split explicitly selects files from the net delta between the chosen Change revision's original base and its proposed Commit. The other partition gets every remaining changed file. Exact additions, edits and removals are supported. The named source can have advanced since freezing that revision. Both new Changes share the original base, and neither changes the source, its reviews, the index, the worktree, or ordinary refs. Use the usual Ravel author identity options when the local identity is not configured.

Both names and both immutable revisions are installed in one transaction. A name conflict or a failed partition installs neither. A file/directory transition must fit entirely in one partition; a split that would leave contradictory paths or drop unrepresented directory objects refuses rather than guessing. This is file partitioning, not hunk staging or automatic restacking of one output onto the other.

The creation receipt and the exact generated Commit both bind each partition to its original frozen revision. `change source NAME` checks that derivation, including after the source advances. A subprocess exit between both inserts and database commit left neither output visible. Exact retry reopened both and independently recombining their disjoint edits rebuilt the original proposed Tree.
