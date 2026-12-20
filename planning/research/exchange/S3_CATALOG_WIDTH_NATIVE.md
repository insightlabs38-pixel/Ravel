# Project catalog page width on real retained histories

Use `RAVEL_MODEL_QEMU_NATIVE` and `RAVEL_MODEL_QOI_NATIVE` for the exact
previously qualified native fixtures. Run
`cargo test --locked --features s3 --lib model_catalog_page_widths_on_exact_native_histories -- --ignored --nocapture`.
This models the page partition on actual native object IDs, decoded
lengths and representative 32-character ETags. Counts include the
modeled page directory but not the unchanged Project header, HTTP
headers, latency or filesystem behavior. [All rows](S3_CATALOG_WIDTH_NATIVE.jsonl).

| Maximum rows per page | Complete-bank pages | Full QOI history: bytes / pages | Three QEMU paths: bytes / pages | QOI header: bytes / pages |
|---:|---:|---:|---:|---:|
| 2,048 (current) | 256 | 44,900,301 / 246 | 1,526,876 / 8 | 604,885 / 3 |
| 512 | 768 | 33,445,713 / 528 | 693,371 / 8 | 408,748 / 3 |
| 192 | 1,798 | 19,265,998 / 715 | 639,519 / 8 | 527,678 / 3 |
| 128 | 2,694 | 14,793,412 / 785 | 806,871 / 8 | 722,327 / 3 |

The 128-row layout exceeds the current directory page envelope. The
192-row layout helps wider selections by bytes, but the larger directory
hurts the smallest scopes and triples complete-QOI page requests.
**Retain the current writer.** A measured provider latency/request
control is needed before an adaptive policy, and apparently small
selections can be widely spread by immutable object ID.
