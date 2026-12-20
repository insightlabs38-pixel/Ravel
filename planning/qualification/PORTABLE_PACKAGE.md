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
