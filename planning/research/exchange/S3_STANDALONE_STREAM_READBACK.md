# Standalone S3 immutable verification

The Repository path now shares the Project streaming byte comparator.
The comparison still checks the full declared range and exact EOF.
An existing disagreeing object does not get replaced. A create conflict
still requires exact readback; a missing object under a witnessed head
still fails. Batch bounds, witness/CAS rules and format are unchanged.

Real RustFS, loopback, six alternating-order pairs per layout.
Fresh push and same-head reconciliation were followed by independent
clones, deep verification, and materialized-byte comparison.

| Layout and phase | Wall ms, buffered / streamed | CPU ms | Peak process KiB |
| --- | ---: | ---: | ---: |
| 72 MiB + 17 B, fresh | 543 / 546 | 197 / 191 | 41,096 / 32,960 |
| 72 MiB + 17 B, reconcile | 132 / 131 | 99 / 87 | 41,008 / 33,126 |
| 512 × 4 KiB, fresh | 255 / 257 | 102 / 101 | 15,998 / 15,898 |
| 512 × 4 KiB, reconcile | 77 / 72 | 41 / 39 | 15,946 / 15,996 |

Accept for about 8 MiB less client peak on the large workload, not as a
throughput claim. Three of six large pairs favored streaming on wall
time in either phase. Object/byte counters and commit IDs matched each
pair. Small-input peak was effectively unchanged.

The earlier same-binary dry run is excluded. Build each variant after a
separate crate release clean and pass both to
`scripts/s3-standalone-readback-holdout.py`. It requires the existing
disposable RustFS fixture variables, the packaged fixture asset, pair
number, and layout (`segmented` or `small`). Binary SHA-256:
buffered `97ff45e0caded8d8a891d436af2fc710d4af05ee4dd1560ba8e8d8dcd44be0e9`;
streamed `5a06895bf1c571ae5e60bbdfb40662092a05f09ff8f28064839da5e44a2debd6`.
