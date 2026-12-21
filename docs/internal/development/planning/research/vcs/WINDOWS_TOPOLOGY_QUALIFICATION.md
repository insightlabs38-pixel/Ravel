# Windows topology transitions

The Windows worktree journal uses the same immutable file/directory group
recipe as Linux and macOS. It prepares a private subtree (or file), moves
the exact old entry to private backup with no replacement, and installs
the prepared replacement. It validates staged hard-link identity and all
descendant paths and bytes before the ref transaction. Unknown,
reparse, read-only or wrong-spelling entries are not treated as ordinary
tracked descendants. The receiver never prunes unknown entries.

The narrow platform crate only moves a previously opened ordinary entry to
a literal leaf in an already open target directory. It uses
[NtOpenFile](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntopenfile)
and [NtSetInformationFile](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntsetinformationfile)
with [FILE_RENAME_INFORMATION](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_rename_information).
It does not turn a capability into an ambient path or fall back to
a replacing move. The production caller independently checks the native
source identity, exact leaf spelling and target volume.

The Rust primitive passed on [Windows Server 2022 with actual Ravel
directory handles](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50792670154/job/156746583909),
including a moved subtree, ordinary file, Unicode destination, an occupied
literal or folded name, a junction source and a locked descendant.
Earlier source and target binding and no-replace probe rows remain in the
same directory.

The [exact native Windows integration job](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50794762550/job/156753690023)
at `2ab4d7c0d60630f819aac7cc7ef0750452f63ff54da93e322e951f66c6d9687d`
passed the two Rust primitive tests, all eight Windows checkout tests, and
both portable CLI checkout tests. The checkout suite exercised four process
cut positions in each direction and verified both frozen refs kept their
identities. An open descendant prevented a mutation until it closed.

To reproduce the checkout gate alone, run
`cargo +1.85.1 test --locked --lib checkout::windows_tests::` in ordinary
local Windows storage. The platform checks cover forward and reverse
switches, process cuts before and after ref publication, cleanup after
resume, a fast-forward merge, and refusal/retry when a dirty, foreign,
case-aliased, read-only or locked path blocks the transition. The guarantee
is process interruption recovery, not Windows filesystem power-loss
durability. Reversal, cherry-pick and rebase still use the narrower
regular-path journal format.
