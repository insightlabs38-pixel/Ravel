# Reusing exact verification inside writable Project provisioning: held

The private trial matched source records during the initial full deep
destination ref verification, then used explicit exact tree/pool evidence
for materialization. Native copy still verified each Blob it wrote, and
independent cleanliness and deep closure checks on staged/resumed members
remained. No linked/shared working tree, storage format, fallback,
owner ref, or Snapshot authority changed.

Exact baseline source
`692170107129cf39a420cbeab109531fe70c5aea6c01e904c2095b87e82dbafe`.
Executable SHA-256s were
`bc7a99a730d887e9739e264a2a5e5b90cc5ed500024cced7a4087c723537ece3`
and `548f4f953573d8fa21d690b6dfc3c4396c4667b1bc22760c97017b82c850e182`.
Ravel's real 355-commit Git history was one member with a tiny independent
assets repository, and the control had two tiny members. Every checkout,
mode, exact immutable pin, owner head and physical repository footprint
matched. Public CLI measurements were six alternating pairs per case.

| Exact Project provision, ext4 | Wall median | Wall wins | CPU median | Peak RSS median |
| --- | ---: | ---: | ---: | ---: |
| Both, 570 files | 3.800 → 3.722 s | 2/6 | 1.495 → 1.419 s | 16,588 → 18,694 KiB |
| Selected, omitted owner offline, 569 files | 3.642 → 3.796 s | 3/6 | 1.481 → 1.372 s | 16,674 → 18,722 KiB |
| Tiny, two files | 53.74 → 50.45 ms | 6/6 | 20.53 → 19.67 ms | 15,424 → 16,724 KiB |

Meaningful larger-case wall gains did not hold and peak changed in the
wrong direction for all 18 pairs. Native tests still passed ownership,
omitted-owner, staged and move interruption, comparable Project
export, stale composition and late destination controls. A wrong
declared tree could not make even the private member READY.
Do not substitute the result for existing publication policy. Revisit
only with a measured explanation for the memory difference and a
narrower change demonstrably reducing whole provision work.

[Patch with replay harness](PROVISION_EXACT_PUBLICATION_EXPERIMENT.patch) ·
[36 measured full Project receipts](PROVISION_EXACT_PUBLICATION_EXT4.csv).
Apply to the exact base, separately build old/trial, then run
`python3 scripts/project-provision-publication-holdout.py OLD TRIAL RAVEL_GIT EXT4_SCRATCH NATIVE_METER 6`.
Append `tiny` for the two-file control.
