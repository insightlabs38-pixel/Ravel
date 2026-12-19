#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/landlock.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static void fail(const char *what) {
    perror(what);
    exit(1);
}

static void denied(const char *what, int result, int accepts_exdev) {
    if (result != -1 || (errno != EACCES && errno != EPERM &&
                         !(accepts_exdev && errno == EXDEV))) {
        fprintf(stderr, "expected permission refusal for %s; result=%d errno=%d\n",
                what, result, errno);
        exit(1);
    }
}

static void create_file(const char *name) {
    int file = open(name, O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC, 0600);
    if (file < 0)
        fail(name);
    if (write(file, "fixture", 7) != 7 || close(file) != 0)
        fail("write fixture");
}

static void run_restricted(long abi) {
    const uint64_t rights = LANDLOCK_ACCESS_FS_EXECUTE |
        LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_READ_DIR |
        LANDLOCK_ACCESS_FS_WRITE_FILE | LANDLOCK_ACCESS_FS_TRUNCATE |
        LANDLOCK_ACCESS_FS_MAKE_REG | LANDLOCK_ACCESS_FS_MAKE_DIR |
        LANDLOCK_ACCESS_FS_REMOVE_FILE | LANDLOCK_ACCESS_FS_REMOVE_DIR |
        LANDLOCK_ACCESS_FS_MAKE_CHAR | LANDLOCK_ACCESS_FS_MAKE_BLOCK |
        LANDLOCK_ACCESS_FS_MAKE_SOCK | LANDLOCK_ACCESS_FS_MAKE_FIFO |
        LANDLOCK_ACCESS_FS_MAKE_SYM | LANDLOCK_ACCESS_FS_REFER;
    const struct landlock_ruleset_attr attr = {.handled_access_fs = rights};
    int allow = open("allowed", O_PATH | O_DIRECTORY | O_CLOEXEC);
    if (allow < 0)
        fail("open allowed directory");
    int rules = (int)syscall(SYS_landlock_create_ruleset, &attr, sizeof(attr), 0);
    if (rules < 0)
        fail("create hard-required ruleset");
    const struct landlock_path_beneath_attr path = {
        .allowed_access = rights, .parent_fd = allow,
    };
    if (syscall(SYS_landlock_add_rule, rules, LANDLOCK_RULE_PATH_BENEATH, &path, 0) != 0)
        fail("add approved directory");
    if (close(allow) != 0)
        fail("close approved directory descriptor");
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0)
        fail("set no_new_privs");
    if (syscall(SYS_landlock_restrict_self, rules, 0) != 0)
        fail("install hard-required policy");
    if (close(rules) != 0)
        fail("close ruleset descriptor");

    int input = open("allowed/in", O_RDONLY | O_CLOEXEC);
    char bytes[8];
    if (input < 0 || read(input, bytes, sizeof(bytes)) != 7 || close(input) != 0)
        fail("allowed read");
    create_file("allowed/new");
    if (truncate("allowed/new", 0) != 0 ||
        rename("allowed/new", "allowed/renamed") != 0 ||
        unlink("allowed/renamed") != 0)
        fail("allowed truncate, rename or unlink");
    denied("read other fixture", open("other/in", O_RDONLY | O_CLOEXEC), 0);
    denied("open other fixture for writing", open("other/in", O_WRONLY | O_CLOEXEC), 0);
    denied("truncate other fixture", truncate("other/in", 0), 0);
    denied("create outside allowed tree", open("other/new", O_CREAT | O_WRONLY | O_CLOEXEC, 0600), 0);
    denied("remove outside allowed tree", unlink("other/in"), 0);
    denied("move into another tree", rename("allowed/in", "other/moved"), 1);
    puts("{\"admitted\":5,\"denied\":6,\"scope\":\"filesystem-only\"}");
    printf("Landlock ABI %ld: with requested filesystem rights installed\n", abi);
}

int main(void) {
    long abi = syscall(SYS_landlock_create_ruleset, NULL, 0, LANDLOCK_CREATE_RULESET_VERSION);
    if (abi < 0) {
        perror("Landlock capability unavailable");
        return 77;
    }
    if (abi < 3) {
        fprintf(stderr, "Landlock ABI %ld below required 3; policy not qualified\n", abi);
        return 77;
    }
    char scratch[] = "/tmp/ravel-landlock-policy.XXXXXX";
    if (mkdtemp(scratch) == NULL || chdir(scratch) != 0 ||
        mkdir("allowed", 0700) != 0 || mkdir("other", 0700) != 0)
        fail("create owned disposable fixture");
    create_file("allowed/in");
    create_file("other/in");
    pid_t child = fork();
    if (child < 0)
        fail("fork policy test");
    if (child == 0) {
        run_restricted(abi);
        return 0;
    }
    int result;
    if (waitpid(child, &result, 0) != child)
        fail("wait policy test");
    struct stat allow, other;
    int intact = stat("allowed/in", &allow) == 0 && allow.st_size == 7 &&
                 stat("other/in", &other) == 0 && other.st_size == 7;
    unlink("allowed/renamed");
    unlink("allowed/new");
    unlink("allowed/in");
    unlink("other/new");
    unlink("other/moved");
    unlink("other/in");
    if (rmdir("allowed") != 0 || rmdir("other") != 0 ||
        chdir("/") != 0 || rmdir(scratch) != 0)
        fail("clean owned disposable fixture");
    return WIFEXITED(result) && WEXITSTATUS(result) == 0 && intact ? 0 : 1;
}
