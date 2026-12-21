# Exact streamed readback for Project object uploads

Project uploads compare object response chunks with the retained verified
local body. They no longer assemble a second full response buffer. Exact
declared length, full range, byte equality and EOF are required. The
existing prior HEAD witness, conditional create, conflict readback and
Project ref CAS still apply. This accepts no substitute digest or unchecked
object. Segmented confirmation remains serial.

Six alternating whole-CLI pairs per family used the real pinned RustFS
over loopback with disposable storage. The large family had two native
repositories and a 72 MiB + 17-byte Blob; the small control used 512
distinct 4 KiB files. Each arm restored and deep-verified the exact
Project and materialized the expected bytes. Wire counts, witnessed
counts, reconstructed bytes, and pinned Snapshot IDs matched. The
source bytes came from the exact dd9cfe6 compressed build (SHA-256
1a542f588a74c92becfcf7ea366acecd52084b6fe5659a85508585f0b32e78ee).

| Fresh complete Project push | Buffered | Streamed | Paired wins |
| --- | ---: | ---: | ---: |
| 72 MiB + 17 | 589.44 ms | 522.23 ms | 5/6 |
| 512 × 4 KiB | 270.53 ms | 256.10 ms | 4/6 |

The large fresh arm also used 171.52 versus 210.00 ms of client CPU and
34,070 versus 42,172 KiB median process peak RSS. Small peak RSS was
17,094 versus 16,834 KiB. Warm witnessed uploads did not download any
object bodies, and their paired timings were mixed; no improvement is
claimed there. This is a scoped real loopback result, not an AWS or
disk-allocation claim.

Native focused S3 reported 27 passes and five dedicated ignores. Added
exact range/short/extra/late-mismatch checks exercise the streaming
boundary; empty and 8 MiB bodies are independently covered.

Baseline source: 14d8a5cc21931bb5a0cf47ebaea0318644a7fd95eefacf88a42be38a5217b99f.
Run scripts/s3-segment-overlap-cli-holdout.py for the two-binary large
comparison (arm 1 buffered, arm 2 streamed) and
scripts/s3-small-readback-holdout.py for the small control, with a
fresh authorized loopback RustFS fixture per pair.
[Large rows](S3_PROJECT_STREAM_READBACK_LARGE.csv);
[small rows](S3_PROJECT_STREAM_READBACK_SMALL.csv).
