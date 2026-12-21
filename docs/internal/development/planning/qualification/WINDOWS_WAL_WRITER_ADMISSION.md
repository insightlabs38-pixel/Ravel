# Windows SQLite writer admission

[The Windows portability job at `ddb5b58f`](https://github.com/insightlabs38-pixel/Ravel/actions/runs/50842465053/job/156917952739)
failed the existing two-writer ref test. Both contenders returned
`FileLockingProtocolFailed` (SQLite extended code 15). The associated
[SQLite result code](https://www.sqlite.org/rescode.html#protocol)
describes contention entering a WAL transaction. The earlier
membership failures and the intermittent passing native runs made it
important not to treat one rerun as a fix.

On Windows, the ref path now admits its short initial observation and
its final CAS transaction through the same exclusive, per-metadata
directory file lock. Object verification remains between the two lock
intervals. The final SQLite transaction still rechecks the expected tip
and records the event only if the CAS wins. The membership writers hold
the equivalent Project-local lock through their validated transaction.
Different repositories and Projects do not share a gate. This does not
change WAL mode, durability, file formats, SQLite's busy timeout, or the
rules for read-only inspections. The code waits for the explicit lock,
never retries a SQL statement or a failed publication, and does not
promise to normalize contention with older executables that do not
participate in the gate.

Testing retained the original same-process races and native supervisor
checks. The existing Windows contention lane now also launches two
independent cold ref writers with different exact targets. It requires
one successful branch creation, one exact stale refusal, and the winner
as the only visible target. The local Linux control passed the ten
repository/Project tests and ten interprocess trials of both workloads;
the Windows GNU target compiled the same sources and tests. The hosted
native contention and portability jobs are the authority for the
Windows runtime result.
