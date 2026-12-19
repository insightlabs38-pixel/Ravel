# Exact verification of repeated Project pins

Native repository verification checks every retained Project pin. Within
one verification transaction it can reuse up to 256 exact Commit-to-Tree
proofs from that repository, instead of rereading one immutable Commit
for each repeated pin. Each database row still has its declared Tree
compared, and the ordinary complete typed closure and any requested deep
payload verification are unchanged. There is no would-be proof reuse
between filesystems, commands, or owners. A test substitutes a different,
valid Tree in the last repeated row and proves both verify modes refuse.

On a real ripgrep Git-derived repository with 384 published Project pins
covering two native Commits, the repeat lowered deep CPU **29.73→21.52 ms**
in all eight pairs. Quick CPU fell **25.34→19.47 ms**, seven of eight.
Every CLI receipt was exact. No-pin and 128-distinct-pin controls varied
between acquisitions; neither supports a broader speed claim. The
bounded cache does no work on repositories with no retained pins beyond
the existing empty query.

[First 96 results](REPEATED_PIN_VERIFY_FIRST.csv) and
[repeat 96 results](REPEATED_PIN_VERIFY_REPEAT.csv).
Run `python3 scripts/retained-pin-verify-holdout.py OLD NEW RIPGREP_BARE EXT4_SCRATCH`.
The first optimized executable pair SHA-256:
`13e94c569c9a0a641b483ef658295299680a05419e8f7554f820c80e70b50e65` and
`a7ee7a2ff24fb6541c4bd7634296d13e8561864aef9a14d510b9d568fe9289d4`.
