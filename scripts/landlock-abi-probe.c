#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <linux/landlock.h>
int main(void) {
#ifdef SYS_landlock_create_ruleset
    long abi = syscall(SYS_landlock_create_ruleset, NULL, 0, LANDLOCK_CREATE_RULESET_VERSION);
    if (abi < 0) {
        fprintf(stderr, "Landlock API query refused (%d): %s\n", errno, strerror(errno));
        return 1;
    }
    printf("Landlock ABI %ld\n", abi);
    return 0;
#else
    fprintf(stderr, "Landlock API not exposed by this toolchain\n");
    return 2;
#endif
}
