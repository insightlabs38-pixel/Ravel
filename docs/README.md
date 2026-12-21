# Ravel documentation

Ravel keeps each repository independently writable. A Project brings selected
revisions together **without** manufacturing a shared Commit history. The
same exact Project Snapshot can act as a build input, a release candidate,
or the source of an offline recovery.

## Choose a task

| I want to… | Start here |
| --- | --- |
| Install Ravel or run my first repository | [Install and start](guides/getting-started.md) |
| Publish, serve, and recover a checked multi-repository change | [Integrated tutorial](guides/tutorial.md) |
| Stage files, work with branches, or inspect what changed | [Standalone repositories](guides/repository.md) |
| Merge, replay, resolve conflicts, or exchange exact edits | [History and replay](guides/history.md) |
| Pin and edit versions of several independent repositories | [Projects, Snapshots, and Workspaces](guides/projects.md) |
| Freeze revisions, review a proposal, or rehearse a queue | [Changes and Change Sets](guides/changes.md) |
| Move a Git history or a multi-repository composition | [Git interoperability](guides/git.md) |
| Build and qualify an exact revision or Project | [Pinned pipelines and Runs](guides/ci.md) |
| Inspect, retain, and recover task outputs | [Artifacts and pins](guides/artifacts.md) |
| Run a pinned multi-service development session | [Local development environments](guides/development.md) |
| Serve a checked build or roll it back | [Local deployment](guides/deployment.md) |
| Exchange history through filesystem or S3 remotes | [Native remotes](guides/remotes.md) |
| Recover precise repository, Project, or release state | [Backup and recovery](guides/recovery.md) |
| Understand object layout, packing, and maintenance | [Object storage and integrity](reference/storage.md) |
| Find a command or its diagnostics | [CLI conventions and complete command reference](reference/cli.md) |
| Understand object identity and execution trust boundaries | [Architecture and trust](reference/architecture.md) |
| Sign and verify statements about exact history or outputs | [Identity, signatures, and provenance](reference/provenance.md) |
| Choose a package and understand host limitations | [Platforms and profiles](reference/platforms.md) |
| Test a source checkout or inspect a build | [Qualification and release](reference/qualification.md) |
| Contribute code or verify a documentation example | [Contributor guide](../CONTRIBUTING.md) |
| Check how the system was measured | [Empirical evidence](reference/research.md) |

The [verified v0.1.0 fallback release](https://github.com/insightlabs38-pixel/Ravel/releases/tag/v0.1.0)
includes six native packages. The [release list](https://github.com/insightlabs38-pixel/Ravel/releases)
shows the exact source and profiles published for other releases.
This manual follows `main`, so consult the installed CLI's help when
using the older fallback. Development plans, implementation records, and
raw research evidence live in the
[development archive](internal/development/planning/), not used as the user
manual.
