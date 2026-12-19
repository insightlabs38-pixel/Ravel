# Windows anchored directory rename probe

The ordinary Rust capability-directory rename on Windows resolves full
paths and uses replacing \`std::fs::rename\`. The existing fresh-directory
publisher uses a different no-replace path and is not a substitute for
anchored worktree mutation.

The fixture runs on stock Windows in a newly created scratch directory.
It compares the documented Win32 \`FileRenameInfo\` directory-handle form
and native \`FileRenameInformation\`, with Win32 absolute-path rename as
a positive control only. Each method checks same-parent and cross-parent
moves, and refusal with an occupied file, directory, case-folded name,
or junction. Results include native and mapped errors; acceptance is not
assumed just because the API permits representing the destination.

- [Microsoft: Win32 FILE_RENAME_INFO](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_rename_info)
- [Microsoft: native FILE_RENAME_INFORMATION](https://learn.microsoft.com/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information)
- [Microsoft: NtSetInformationFile access requirements](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/content/ntifs/nf-ntifs-ntsetinformationfile)

Reproduce on an ordinary local NTFS Windows installation with
\`python scripts/windows-anchored-rename-probe.py\`. This does not enable
any worktree operation. Even a passing primitive needs a safe Rust
binding, anchored no-follow source acquisition, checks with open children
and crash-recovery tests for the full file/directory journal before use.
