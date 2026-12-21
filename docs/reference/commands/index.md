# Command-line reference

These pages reflect the full Linux x86-64 executable used to generate them. Build features and the host can change the available commands and flags. Check `ravel build-info` and the installed command's `--help` before using an option that depends on networking, signing, or a task runner.

## Global options and command families

```text
Ravel native development tools

Usage: ravel [OPTIONS] <COMMAND>

Commands:
  build-info        Show this executable's compiled profile and optional package source revision
  completion        Write a static completion script for this executable. Does not load a repository
  root              Find the nearest repository and project roots independently
  verify            Verify reachable repository metadata and Blob envelopes or bytes
  doctor            Diagnose repository state without repairing or modifying it
  init              Initialize a native repository in an existing directory
  pool              Create or inspect a machine-local shared object pool
  pack              Build, inspect and reorganize verified Blob pack representations
  add               Stage exact files or recursively scan selected paths
  rm                Stage removal of clean tracked files; --cached keeps working files
  unstage           Clear selected staged additions and removals without modifying files
  commit            Commit explicitly staged files to the active branch
  status            Compare the current commit, staged index, and working tree
  diff              Compare working, staged, or committed files
  diff-json         Compare one committed JSON file semantically, without reading the worktree
  merge-json-plan   Preview a conservative three-way merge of one committed JSON file
  merge-toml-plan   Preview a three-way TOML value merge without reprinting the document
  branch            List branches, or create a branch at an exact revision without switching
  branch-rename     Rename a committed branch under an exact-tip guard, without moving working files
  tag               List, inspect or create immutable tags. Use tag:NAME to select a revision
  show              Inspect a verified commit or tag and optionally summarize its changes
  switch            Switch branches or recover an interrupted worktree transition
  restore           Recreate a missing ordinary file or checked committed link without overwriting
  blame             Attribute exact committed lines along this path's first-parent history
  log               Show first-parent history, or walk all parents of a selected revision
  link-record       Commit an exact portable symbolic link on an inactive branch
  materialize       Write verified immutable revision files into a new directory
  trace-change      Trace an exact edit or its revert across branches and tags
  backport-status   Classify upstream edits as copied, contained, reverted, partial or missing
  change            Manage stable logical Changes independently of the staged index
  deploy            Publish and supervise loopback static deployment generations
  backend           Publish and supervise a verified local artifact-backed service
  dev               Manage explicitly trusted multi-service development environments
  pipeline          Inspect, run and attest explicit pinned pipeline definitions
  signature         Sign or verify exact local repository and Project identities
  query             Evaluate a bounded commit-set expression over pinned repository history
  project           Coordinate independent native repositories in a Project
  patch             Export or stage a portable exact file delta without rewriting the worktree
  remote            Exchange native histories through an explicit filesystem location
  bundle            Exchange a native commit and its complete closure
  git               Import/export complete local Git repositories without executing Git
  op                Inspect or reverse a recorded repository operation
  reflog            Show audited changes to one branch tip
  merge             Merge a commit or recover a pending merge
  cherry-pick       Replay one clean commit delta, or recover its exact prepared operation
  rebase            Replay an exact linear range onto a new base and update only the active branch
  replay-stack      Rebase a linear history into a new inactive branch, leaving existing refs and files intact
  cherry-pick-plan  Preview replaying one commit without changing branches or working files
  merge-base        Print all maximal common ancestors of two revisions
  help              Print this message or the help of the given subcommand(s)

Options:
      --at <AT>  Directory from which to resolve repository and project context
      --json     Emit versioned JSON instead of human-readable output
  -h, --help     Print help
  -V, --version  Print version
```

- [`ravel build-info`](build-info.md)
- [`ravel completion`](completion.md)
- [`ravel root`](root.md)
- [`ravel verify`](verify.md)
- [`ravel doctor`](doctor.md)
- [`ravel init`](init.md)
- [`ravel pool`](pool.md)
- [`ravel pack`](pack.md)
- [`ravel add`](add.md)
- [`ravel rm`](rm.md)
- [`ravel unstage`](unstage.md)
- [`ravel commit`](commit.md)
- [`ravel status`](status.md)
- [`ravel diff`](diff.md)
- [`ravel diff-json`](diff-json.md)
- [`ravel merge-json-plan`](merge-json-plan.md)
- [`ravel merge-toml-plan`](merge-toml-plan.md)
- [`ravel branch`](branch.md)
- [`ravel branch-rename`](branch-rename.md)
- [`ravel tag`](tag.md)
- [`ravel show`](show.md)
- [`ravel switch`](switch.md)
- [`ravel restore`](restore.md)
- [`ravel blame`](blame.md)
- [`ravel log`](log.md)
- [`ravel link-record`](link-record.md)
- [`ravel materialize`](materialize.md)
- [`ravel trace-change`](trace-change.md)
- [`ravel backport-status`](backport-status.md)
- [`ravel change`](change.md)
- [`ravel deploy`](deploy.md)
- [`ravel backend`](backend.md)
- [`ravel dev`](dev.md)
- [`ravel pipeline`](pipeline.md)
- [`ravel signature`](signature.md)
- [`ravel query`](query.md)
- [`ravel project`](project.md)
- [`ravel patch`](patch.md)
- [`ravel remote`](remote.md)
- [`ravel bundle`](bundle.md)
- [`ravel git`](git.md)
- [`ravel op`](op.md)
- [`ravel reflog`](reflog.md)
- [`ravel merge`](merge.md)
- [`ravel cherry-pick`](cherry-pick.md)
- [`ravel rebase`](rebase.md)
- [`ravel replay-stack`](replay-stack.md)
- [`ravel cherry-pick-plan`](cherry-pick-plan.md)
- [`ravel merge-base`](merge-base.md)
