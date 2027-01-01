/*
 * A close(2) that refuses, for tests/fs_close_refused.rs. Loaded with
 * LD_PRELOAD into the lupin under test. Written from close(2) and write(2).
 *
 * A descriptor is "the file" when its /proc/self/fd link ends with
 * SHIM_SUFFIX. For those, and only those:
 *   SHIM_ERRNO  close releases the descriptor (the raw system call, as Linux
 *               does even when close fails) and then answers -1 with this;
 *   SHIM_CAP    the first write takes at most this many bytes and every later
 *               one answers ENOSPC.
 * SHIM_LOG gets one line per close of the file ("close <ok|refused> fds=<n>",
 * n the descriptors the process holds at that moment), "again" for a second
 * close of a number that was just refused, and at exit "exit open=<n>", the
 * descriptors still naming the file.
 */
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <unistd.h>

#define FDS 1024

static int refused_fd = -1;
static int capped[FDS];

static int is_the_file(int fd) {
    const char *suffix = getenv("SHIM_SUFFIX");
    char link[64];
    char target[4096];
    if (suffix == NULL) {
        return 0;
    }
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t got = readlink(link, target, sizeof target - 1);
    if (got < 0) {
        return 0;
    }
    target[got] = '\0';
    size_t want = strlen(suffix);
    return (size_t)got >= want && strcmp(target + got - want, suffix) == 0;
}

static int setting(const char *name) {
    const char *value = getenv(name);
    return value == NULL ? -1 : atoi(value);
}

static void record(const char *line) {
    const char *path = getenv("SHIM_LOG");
    if (path == NULL) {
        return;
    }
    long log = syscall(SYS_openat, AT_FDCWD, path, O_WRONLY | O_APPEND | O_CREAT, 0644);
    if (log < 0) {
        return;
    }
    (void)syscall(SYS_write, (int)log, line, strlen(line));
    (void)syscall(SYS_close, (int)log);
}

static int held(void) {
    int count = 0;
    for (int fd = 0; fd < FDS; fd++) {
        if (fcntl(fd, F_GETFD) != -1) {
            count++;
        }
    }
    return count;
}

int close(int fd) {
    int saved = errno;
    if (!is_the_file(fd)) {
        if (fd == refused_fd && fcntl(fd, F_GETFD) == -1) {
            record("again\n");
        }
        errno = saved;
        return (int)syscall(SYS_close, fd);
    }
    int refusal = setting("SHIM_ERRNO");
    char line[64];
    snprintf(line, sizeof line, "close %s fds=%d\n", refusal > 0 ? "refused" : "ok", held());
    record(line);
    if (fd >= 0 && fd < FDS) {
        capped[fd] = 0;
    }
    errno = saved;
    int answer = (int)syscall(SYS_close, fd);
    if (refusal > 0) {
        refused_fd = fd;
        errno = refusal;
        return -1;
    }
    return answer;
}

ssize_t write(int fd, const void *bytes, size_t count) {
    int saved = errno;
    int cap = setting("SHIM_CAP");
    if (cap >= 0 && fd >= 0 && fd < FDS && is_the_file(fd)) {
        if (capped[fd]) {
            errno = ENOSPC;
            return -1;
        }
        capped[fd] = 1;
        if (count > (size_t)cap) {
            count = (size_t)cap;
        }
    }
    errno = saved;
    return syscall(SYS_write, fd, bytes, count);
}

__attribute__((destructor)) static void at_exit_report(void) {
    int open = 0;
    for (int fd = 0; fd < FDS; fd++) {
        if (is_the_file(fd)) {
            open++;
        }
    }
    char line[64];
    snprintf(line, sizeof line, "exit open=%d\n", open);
    record(line);
}
