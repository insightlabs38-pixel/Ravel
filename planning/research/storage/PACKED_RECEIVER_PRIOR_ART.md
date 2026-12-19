# Packed receive: keep the authority boundary while changing physical cost

Git's [receive quarantine](https://git-scm.com/docs/git-receive-pack#_quarantine_environment)
separates incoming data from the destination object store until the admission
step. [Git index-pack](https://git-scm.com/docs/git-index-pack) also describes
holding the new pack against concurrent maintenance until refs can use it.
The [restic design](https://restic.readthedocs.io/en/v0.18.0/design.html)
keeps independently handled pack and index records. These are precedents
for sequencing, not claims about Ravel's wire format or their recovery laws.

The safe Ravel boundary is simpler for a fresh receiver: no process can have
opened the not-yet-published repository at its final path. Build only in
private staging, check the exact archive and receiver closure, establish
the reader floor, then publish the new directory. This does not justify an
in-place collector or changing the reachability of an existing shared pool.

The first qualified layout staged loose incoming bodies before writing the
pack. Native full-bundle emission already sorts all records by object ID,
and the reader demands that order, so the Blob subsequence is also sorted.
This permits direct streaming into the existing pack format. The unknown
Blob count requires one backpatch to the private header. The footer,
adaptive compact encoding, record identity rules, normal checked attachment,
whole-stream checksum, and exact receiver closure remain the same.
