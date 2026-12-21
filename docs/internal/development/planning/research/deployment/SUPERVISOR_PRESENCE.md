# Supervisor presence across ordinary and abrupt exit

The Runtime's durable wake epoch and the advisory presence observation
serve different purposes. A wake epoch is read from SQLite; a local file
lock indicates a compatible running supervisor to a status command.
Neither the lock nor a UDP wake hint grants release authority or verifies
the service's HTTP health.

An observer acquires an exclusive probe gate, then briefly attempts an
exclusive lease lock. A well-timed pause can leave this lease temporarily
busy while another supervisor initializes. Previously that supervisor
could miss registration for its entire lifetime after exhausting an
initial short startup retry. A controlled test now holds both observer
locks, starts a best-effort registration, releases the observer, and
proves that the registration becomes observable on the existing
reconciliation path. No deployment authority or publication is retried
or inferred from the lease.

The production path distinguishes the platform's exact lock contention
code from unrelated lock failures. An orderly close explicitly unlocks
its descriptor. Forced exit cannot run that cleanup. The
[Linux flock contract](https://man7.org/linux/man-pages/man2/flock.2.html)
describes release on closing the final referencing descriptor.
[Windows LockFileEx](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-lockfileex)
documents system cleanup of outstanding locks after process or handle
exit. The exit test asks the kernel to grant a fresh exclusive lock after
all prior owners have stopped and requires a bounded success signal.
It does not guess at cleanup from a sleep or indefinitely retry status.

The [Linux result](SUPERVISOR_PRESENCE_LINUX.json) records 64 graceful and
64 abrupt independent child-process checks. Focused tests also preserved
the distinction among an observed live supervisor, no observed supervisor,
and unknown registration, and kept committed epoch recovery independent
from wake notifications. The same repeated checks are in the native
Windows portability lane, not inferred from Linux. This change does
not assert that the previous intermittent failure was reproduced on
every host; it removes assumptions about cleanup timing and permanent
registration loss and makes the relevant failure conditions observable.
