/* Optional Linux diagnostic for a directly launched fixture executable.
 * Counts libc calls, not direct syscalls or physical disk writes. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdatomic.h>
#include <stdio.h>
#include <unistd.h>

static _Atomic unsigned long fsync_calls, data_calls;
typedef int (*flush_call)(int);

int fsync(int fd) {
    flush_call real = (flush_call) dlsym(RTLD_NEXT, "fsync");
    if (!real) { errno = ENOSYS; return -1; }
    atomic_fetch_add_explicit(&fsync_calls, 1, memory_order_relaxed);
    return real(fd);
}
int fdatasync(int fd) {
    flush_call real = (flush_call) dlsym(RTLD_NEXT, "fdatasync");
    if (!real) { errno = ENOSYS; return -1; }
    atomic_fetch_add_explicit(&data_calls, 1, memory_order_relaxed);
    return real(fd);
}

__attribute__((destructor)) static void summary(void) {
    dprintf(STDERR_FILENO, "ravel-libc-sync fsync=%lu fdatasync=%lu\n",
            atomic_load(&fsync_calls), atomic_load(&data_calls));
}
