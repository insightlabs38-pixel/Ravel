# Native ZIP reinstall gate

The native-package workflow privately builds and unpacks its own ZIP.
Windows covers the core and full feature profiles; macOS covers core.
It does not upload artifacts or publish a release. This separate lane
runs when packaging inputs change, not on every application commit.

The unpacked executable must report the exact requested revision and
compiled features. In addition to ref switch, exact repository clone
and deep verify, it checks a literal staged diff and two independent
Project components. The receipt requires a mount change with no native
pin change, one preserved edit in an independent writable checkout,
layout comparison after both sources are offline, and deep exact
restore of the published Snapshot. These same assertions passed
against the unpacked full Linux candidate at `3c812b6` before the hosted
package run. A compiled profile's feature list is not a claim about
every runtime provider on a host.

The exact `1c64c10` hosted workflow passed all three unpacked-archive
jobs: [Windows core](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50564421216/job/156022049206),
[Windows full](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50564421216/job/156022048988)
and [macOS core](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50564421216/job/156022049262).
This establishes native execution and exact recovered payloads for those
profiles. It does not publish a release or establish ZIP byte equality
between independently built copies.

## Independent ZIP builds

Two clean Linux core build targets for the same commit, compiler
(Rust 1.85.1), and architecture originally produced differing ZIP
bytes. The executable included four references to its temporary source
tree. The packaging compiler launcher now applies [Rust's path remapping](https://doc.rust-lang.org/rustc/remap-source-paths.html)
to the temporary source, target, and Cargo registry paths after Cargo
chooses its compiler arguments. This does not change application source
or ZIP format. Native packaging requires its own compiler wrapper.

Two independently built normalized ZIPs matched byte for byte:
6,620,187 bytes, SHA-256
`9761336dd921baa9296edc3fce06c6df4c9500118df530cf684f31a1c100cc78`.
Both unpacked binaries passed the exact two-owner offline restore
workflow. The separate ZIP comparator checks recorded files and byte
equality; even two identical packages with an incorrect recorded
payload fail it. [Exact before-and-after receipts](NATIVE_ZIP_REPEATABILITY.json).

The native-package lane now repeats independent core builds on Windows
and macOS. The Linux measurement does not imply equality between
platforms, across different toolchains, or for a profile not tested.

The first [normalized Windows core repeat](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50566140436/job/156027391413)
passed both unpacked restores but rejected differing archive bytes.
The next pass requests a deterministic PE link from MSVC instead of
rewriting executable headers after verification. Its comparator records
the [COFF timestamp field](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format)
in addition to the exact byte check. The prior failure remains recorded;
the linker setting is not evidence of Windows equality until a new
independent pair passes.

The [follow-up Windows core pair](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50566714241/job/156029167730)
matched end to end: both independently built ZIPs were 5,382,047 bytes,
SHA-256 `6212ba791393f7a2aa45eb9e24d3d29462442266c01200fa415d8a3cac14c6a2`,
with identical COFF timestamp fields and successful unpacked restores.
The [same-source macOS core pair](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50566714241/job/156029167904)
also matched, with 5,823,545 bytes and SHA-256
`24d735017c151b358d8d8a4a2e3fc84f4b67f3944aecf3d3f4daebb1913d5fcc`.
[Windows full](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50566714241/job/156029167954)
passed the unpacked workflow in its single build; no repeatability
claim is made for the full ZIP. [Exact hosted receipts](NATIVE_ZIP_HOSTED_REPEATABILITY.json).
