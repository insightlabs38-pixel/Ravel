# Windows anchored directory rename probe

The ordinary Rust capability-directory rename on Windows resolves full
paths and uses replacing `std::fs::rename`. The existing fresh-directory
publisher uses a different no-replace path and is not a substitute for
anchored worktree mutation.

The fixture runs on stock Windows in a newly created scratch directory.
It compares the documented Win32 `FileRenameInfo` directory-handle form
and native `FileRenameInformation`, with Win32 absolute-path rename as
a positive control only. Each method checks same-parent and cross-parent
moves, and refusal with an occupied file, directory, case-folded name,
or junction. Results include native and mapped errors; acceptance is not
assumed just because the API permits representing the destination.

- [Microsoft: Win32 FILE_RENAME_INFO](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_rename_info)
- [Microsoft: native FILE_RENAME_INFORMATION](https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)
- [Microsoft: NtSetInformationFile access requirements](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/content/ntifs/nf-ntifs-ntsetinformationfile)

Reproduce on an ordinary local NTFS Windows installation with
`python scripts/windows-anchored-rename-probe.py`. This does not enable
any worktree operation. Even a passing primitive needs a safe Rust
binding, anchored no-follow source acquisition, checks with open children
and crash-recovery tests for the full file/directory journal before use.

## Hosted native result

The Windows Server 2022 runner executed all 18 cases and passed its
ordinary Ravel test lane. The Win32 absolute positive control performed
both empty moves and refused all four occupied destinations. Win32
FileRenameInfo with a non-null parent handle returned Win32 error 87
(invalid parameter) for every case on this runner. Native
NtSetInformationFile performed the same-parent and cross-parent moves;
all four occupied targets returned 0xc0000035, mapped to Win32 183, and
both source bytes and existing names were preserved. This includes the
case-folded alias and junction. These are concrete observations on this
runner, not a general statement about Win32 support.

[Native job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50524286244/job/155896277969)
· [18 raw outcomes](WINDOWS_ANCHORED_RENAME_WINDOWS2022.jsonl)
· [Go's published handle-relative native implementation](https://go.googlesource.com/go.git/+/bbfb5b2de012e4b85322f44d007eff3f46548af4/src/internal/syscall/windows/at_windows.go#368).

Ravel still refuses in-place Windows file/directory transitions. The
native call is evidence for a future safe binding, not a fallback to
an ambient path or authority to change the unsafe-code policy. The
next proof must hold or reject a rebound target parent, verify a source
acquired with no-follow anchored semantics, exercise open children,
and drive the actual journal's dirty-file and process-exit cases.

A second standalone native probe opens the source relative to an
already-open parent, rejects nonordinary directories without following
a junction, and records the outcome with a held child or a moved target
parent. It uses only new disposable fixtures. Run
`python scripts/windows-native-rename-binding-probe.py` on Windows.
The small hosted lane does not replace the normal journal qualification.

The [second native job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50526165367/job/155902178320)
passed. The source and destination were both acquired with anchored
handles, and source junctions were rejected. When an open destination
parent was moved and its original name was recreated, the rename used
the original directory object and left the replacement untouched.
A deliberately held child read prevented the move with access denied,
and the original bytes remained available. [Four exact observations](WINDOWS_NATIVE_BINDING_2022.jsonl).

The primitive evidence is sufficient to justify designing an independently
audited Rust binding, not to enable in-place topology. Production would
also need exact working-copy preimage checks, stable error handling and
actual interrupted journal recovery for both directions.
