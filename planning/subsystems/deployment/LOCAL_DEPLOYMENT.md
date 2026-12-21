# Local deployment follow and rollback

An ordinary `deploy rollback` removes that site's automatic follow rule in the same transaction as selecting the prior verified artifact. Queued or later successful Runs cannot override it. Use `deploy follow --expect GENERATION ...` to explicitly re-arm against the observed desired generation; only newer Runs qualify. Coherent Project rollout retains its separate pause-and-rearm contract.

## Event-driven static serving

A foreground static supervisor binds one loopback port. Committed desired changes and matching successful Runs advance a coalesced durable runtime epoch. Local notifications carry only an expiring token; the supervisor re-reads authoritative SQLite and verified artifacts, never executes instructions from a notification. A ten-second reconciliation bounds lost hints and changes from other hosts. Startup always verifies the recorded generation. Refusing an unreadable new artifact preserves the previous in-memory site; a late verification cannot displace a newer desired generation.

Blocking HTTP and reconciliation run independently in the same process. An already accepted stream retains its immutable previous generation, and a failed Run cannot interrupt healthy serving. A follow promotion hands its just-verified bytes directly to the server, without re-reading the same artifact. A rollback disarms follow transactionally as before.

On four alternating optimized ext4 CLI pairs, idle scheduling dropped from **111–117 process context switches over 2.2 s to zero**, before the fallback interval. Median time from promotion receipt to exact new HTTP content was **10.1→5.2 ms** (ranges 5.9–96.3 and 4.9–6.3 ms). All responses contained the full old or full new generation, and all exact artifact IDs matched. These counts are local process observations, not a universal latency bound. See [raw trials](../../research/deployment/STATIC_SUPERVISOR_RESULTS.csv) and `scripts/static-supervisor-holdout.py`.

In a separate fault injection, removing the listener registration before promotion suppressed the hint. The already running supervisor adopted the durable desired generation in 9.09 s without restart; the exact HTTP bytes and artifact ID matched. Child exits on both sides of the Run state transaction separately verified epoch atomicity.

## Serve larger standalone static sites

`ravel deploy init SITE --port PORT --spool-budget BYTES` selects an
explicit verified disk-spool profile. Without the flag, the existing
in-memory profile and its 32 MiB ceiling are unchanged. The configured
logical-byte count is per generation; while replacing a site, its prior
verified generation may coexist with the candidate. Loopback binding,
the required root `index.html`, exact full-Run authority and conditional
publication rules are unchanged.

Promotion first admits the exact manifest and verifies streamed payloads
without allocating a spool. The supervisor seals and serves private
temporary files. A failed promotion leaves the serving generation intact.
Follow verifies equivalent artifacts without writing another spool; a
manual metadata refresh likewise does not keep one. A Runtime configured
for a spool is fenced from older readers, and its SQLite generation
admission guard also rejects the old write shape on already-open
connections. Use a current executable for that Runtime.

The [Rustdoc holdout](../../research/deployment/STANDALONE_SPOOL_RUSTDOC.json)
recovered and served an exact HTTP range from 3,158 generated files
(49,732,992 site bytes). The same artifact exceeded ordinary deployment
admission. An older build refused the fenced Runtime. Reproduce with
`scripts/artifact-tree-rustdoc-holdout.py` using the pinned source, a
cached Rust toolchain and `--spooled`; pass the previous executable
after the source revision to check both compatibility boundaries.
