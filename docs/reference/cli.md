# CLI map

Use `ravel --help`, then `ravel COMMAND --help` for the exact installed
profile. `--at DIRECTORY` selects the starting location, and supported
commands expose structured results with `--json`. Review the receiving
command instead of assuming a human diagnostic is a persistent wire format.

- **Ordinary work:** `init`, `add`, `status`, `diff`, `commit`, `log`,
  `switch`, `merge`, `cherry-pick`, `rebase`, `verify`.
- **Projects:** `project init`, `project component`, `project snapshot`,
  `project change-set`, `project workspace`, `project smartlog`,
  `project doctor`.
- **Exchange:** `git check`, `git import`, `git export`, `remote`,
  `project archive`, `project git-handoff`, `project git-adopt`.
- **Build and output:** `pipeline run`, `pipeline status`,
  `pipeline logs`, `pipeline artifacts`, `pipeline artifact-pin`.
- **Development and delivery:** `dev validate`, `dev up`, `dev down`,
  `project preview`, `deploy`, `project rollout`.

A status receipt describes an observation, not permission to act. An
expected ID, protected-Run condition, or no-replace destination is part of
the command's operation. If it refuses, inspect the current exact state
and find the narrow operation appropriate for that state. Do not drop
the safety option merely to produce an exit code of zero.

For a pending ordinary merge, `merge --render PATH` produces a text
conflict view without editing the working file. After editing a resolution,
`merge --resolve-file PATH` records the anchored working file as the
resolution; `--using FILE` instead names a separate regular file.
`merge --continue` can reuse an already exact working resolution rather
than forcing a restore first. If you changed the file again after
recording it, the continuation refuses to overwrite those newer bytes.
