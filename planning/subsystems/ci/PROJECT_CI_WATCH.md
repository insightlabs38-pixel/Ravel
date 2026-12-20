# Automatic local Project CI

On Unix, start a foreground watcher for one trusted published Snapshot ref. Obtain the pipeline ID with `ravel --json pipeline validate pipeline.toml --component app --snapshot main`, inspect the commands, then start:

```sh
ravel pipeline watch pipeline.toml --component app --ref main --pipeline PIPELINE_ID --trusted-host
```

Use `--docker` instead of `--trusted-host` for a digest-pinned OCI pipeline. The exact normalized pipeline and provider must match; an incompatible or missing definition is reported and no command runs. Host mode trusts the entire source of each observed Project Snapshot, including scripts called by an unchanged pipeline. Never use it for an untrusted ref. Dirty workspace changes are never part of the Build input.

The process observes the current tip, then newer visible tips; it coalesces changes between observations rather than promising to build every intermediate Snapshot. The Snapshot ref update and its latest-event epoch commit in the same SQLite transaction. A running same-host watcher registers a leased loopback-only wake address; a publication sends only an opaque wake token. The watcher rereads the authoritative ref and pinned rule, not command or Snapshot data from the datagram. A missed wake or publication on another host is reconciled on the next ten-second timeout; an epoch already changed between dispatch steps is recognized immediately. `--once` opens no listener. The watch claim and owned Run are committed together before execution. Only one watcher owns the same rule; each exact Snapshot gets at most one watched Run for that rule. On restart it checks prior interrupted work without silently retrying commands. A host watcher that stops during execution will not start a newer build until the operator confirms its old commands exited and runs `pipeline recover RUN --project`. Use `pipeline cancel RUN --project` before stopping an active host watcher when possible. An OCI watcher can recover the recorded container through the Docker provider. Use explicit `pipeline run --retry-of` for a failed, cancelled or stopped Run. `--once` checks the current tip and exits, so an external local scheduler can drive the same rule. Its exit status is nonzero if the tip has no successful watched Run. In JSON mode one-shot output is one document, with an optional recovered receipt if it found interrupted work. A long-running watch emits one JSON document per observed event. A watch does not manage host boot or auto-start background jobs.

Combine it with `project rollout follow` and a running rollout supervisor using the same ref and pipeline. A genuinely full successful Run can advance serving. A broken build, rejected definition or stopped watcher does not replace the prior healthy generation. This watches published tips, not protected proposals; the separate exact proposal validation/attestation gate still controls protected publication.

Tests cover the real publisher/watcher wake before the fallback interval, unrelated-ref and invalid-token isolation, and child exits immediately before and after Snapshot ref commit. The postcommit cut leaves the authoritative epoch present even though no notification was sent. Static rollout's current desired-state monitor is separate; these notifications do not turn ordinary VCS commands into a service.

On Linux, a completed trusted-host command no longer leaves its owned
process group running while Ravel captures outputs. Ravel holds the exited
leader's identity until it has stopped and checked the group. A group that
cannot be checked or stopped does not produce a successful capture. This
covers the group Ravel created, not deliberately detached processes or
recovery of groups after a killed Ravel process.

A terminal sibling failure no longer discards a different isolated task's
fresh, successful output. Reuse still checks the exact action, attempt and
artifact provenance and refuses conflicting outputs. Replay does not
qualify a protected Run, and signed cache export still requires a
successful producer Run.
