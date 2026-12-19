# Optional local ZeroS3 command backend

Start an explicitly configured local ZeroS3 endpoint with its stock
`serve` command. With Ravel's `s3` feature enabled, opt in by naming
the trusted ZeroS3 executable, a literal loopback endpoint and a
dedicated bucket/prefix:

```sh
ravel remote zeros3 --program /path/to/zeros3 \
  --endpoint http://127.0.0.1:9000 --bucket ravel-demo --prefix project-demo init
```

Use explicit `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and matching
region. The adapter calls the documented `zeros3 probe -json` with a
bounded response and timeout before the normal Ravel S3 operation. It
requires the reported same loopback endpoint and ZeroS3 core profile 1.
The profile check is not a substitute for authentication or conditional
writes: Ravel still applies its standard verified object transport,
conditional probes and exact-ref rules. It never reads the provider's
private files, owns its server process, asks for a default installation,
or copies provider source. Use ordinary `remote s3` for other endpoints.
No ZeroS3 niche extension or all-version compatibility is implied.

Reproduce the optional native provider test:
`bash scripts/qualify-zeros3.sh /path/to/zeros3 /path/to/ravel` on
Linux. It starts an isolated loopback fixture through the stock commands
and uses only the script's disposable credentials and data.

Qualified on Linux x86-64 with
[stock ZeroS3 `2ac9caba`](https://github.com/insightlabs38-pixel/zeros3/tree/2ac9caba60cc050a595cefef7b791aa718803c0e)
from its public main line, built with Go 1.27.0. No experimental
store options were enabled. The generic S3 route and the optional
command adapter each independently passed conditional initialization,
a Repository incremental update, stale push and stale clone refusal,
exact deep Repository verification, and exact two-component Project
push, clone, and independent materialization.

The [receipts](../../research/exchange/ZEROS3_COMMAND_ADAPTER_PROOF.json)
are from isolated loopback fixtures. The test does not qualify WAN
throughput, all provider versions, or optional ZeroS3 extensions.

The independently unpacked private build `a977bce` also passed a
segmented Project proof after stopping and restarting the same
disposable stock provider. A 72 MiB selected file and the full
two-component Project restored exactly; a same-head reconcile wrote
zero object bytes. The checked fixtures do not model sudden power
loss or guarantee other provider versions.

To reproduce that stronger case, add an opaque non-sensitive sample
of at least 9 MiB as the last argument:

```sh
bash scripts/qualify-zeros3.sh /path/to/zeros3 /path/to/ravel /path/to/opaque-sample
```

Use `RAVEL_ZEROS3_FIXTURE_SCRATCH` to choose a local disposable parent
with spare space if the default temporary filesystem is small. The
script owns the test processes and directories; it never stops a
server from an existing Ravel configuration.
