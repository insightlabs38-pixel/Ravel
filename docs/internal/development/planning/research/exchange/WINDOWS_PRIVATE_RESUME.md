# Windows writable resume: private NTFS feasibility

The experiment exercises an explicitly owned, protected Windows ACL for
a new disposable cache. It checks ordinary children inherit only the
permitted principals, a lease excludes a second writer and can be
recovered after termination, and exact content survives cuts before
the body is finished, after file sync, and after a no-replace hard link.
It separately records the caller's file ownership and directory flush
result. It does not authorize mutations to existing directories.

[Microsoft's CreateDirectoryW documentation](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createdirectoryw)
describes assigning the directory's security descriptor at creation.
[Its DACL guidance](https://learn.microsoft.com/en-us/windows/win32/secbp/creating-a-dacl)
motivates testing actual handle readback and inheritance rather than
assuming that an inherited temporary directory is private.

Run `python scripts/windows-private-resume-probe.py` on native local
NTFS. The hosted Windows probe runs this case as a separate test.
This is not a production writer or a power-loss qualification.
Existing Windows transport continues to support verified read-only
resume seeds. Directory operations, parent binding and existing cache
admission still require separate production contracts.

The first [native Windows job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50720889194/job/156512631163)
verified all three process cuts and successful directory flush calls
on its NTFS fixture. However, regular files created with ordinary
inheritance were not owned by the calling user even though their
access lists were restricted. A follow-up contrasts the same cuts
against an explicit current-user owner and protected DACL on file
creation. Product support remains gated on native evidence.

[The follow-up](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50721275306/job/156513869501)
passed all six native process cuts: explicit creation retained the
calling user's ownership across all three interruption points, while
the inherited control did not. Directory flush calls succeeded, but
that does not prove power-loss recovery or safe pathname binding.
The project forbids unsafe Rust, so the native binding remains
research-only. The production `pin-backup-seed` route uses the existing
safe atomic directory publication path and does not create a writer.
