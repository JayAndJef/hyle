// A small frame for tests of the C library. Each program includes this file first.
//
// It needs only `printf`, `fork`, `waitpid`, `alarm`, `sigaction` and `kill`, and for a folder of
// its own `mkdir`, `chdir`, `opendir` and `unlink`. If one of these is broken, nothing here helps.
//
//     static void small(void) { CHECK(1 + 1 == 2); }
//     int main(int argc, char **argv) { START("example"); RUN(small); return END(); }
//
// For each failure there is a line `FAIL file:line what, errno N`. The last line is
// `ok NAME COUNT` or `FAILED NAME BAD of COUNT`, with the exit code 0 or 1.
//
// Each case runs in a child, so it can change signals, descriptors and folders as it likes.

#ifndef CHECK_H
#define CHECK_H

#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

// Some functions are new in POSIX 2024. The library of Hyle has them, glibc does not. Whoever
// builds the tests with a `musl` that nobody has changed defines `PLAIN_MUSL`.
#if !defined(__GLIBC__) && !defined(PLAIN_MUSL)
#define LIBRARY_OF_HYLE 1
#endif

#define MAYBE_UNUSED __attribute__((unused))

static const char *test_name;
static const char *place;        // Where the own folder is, or null.
static char start_folder[4096];  // Where the program was started.
static char own_folder[4200];    // The folder that the tests may fill, or empty.
static char self[4200];          // The path of this program, to start it again.
static int checks, bad;

// ---- What a case uses ----

// Goes on after a failure. Sets `errno` to 0 first, so that the line shows no old error.
#define CHECK(condition) \
    do { checks++; errno = 0; if (!(condition)) report(__FILE__, __LINE__, #condition); } while (0)

// The call has to return −1 and set `errno` to this value.
#define CHECK_ERRNO(call, wanted) \
    do { \
        checks++; errno = 0; \
        long long got_ = (long long)(call); \
        int errno_ = errno; \
        if (got_ != -1 || errno_ != (wanted)) \
            report_errno(__FILE__, __LINE__, #call, got_, #wanted, errno_); \
    } while (0)

// Compares two whole numbers, and shows both if they differ.
#define CHECK_IS(call, wanted) \
    do { \
        checks++; errno = 0; \
        long long got_ = (long long)(call), wanted_ = (long long)(wanted); \
        if (got_ != wanted_) report_value(__FILE__, __LINE__, #call, got_, wanted_); \
    } while (0)

// The time in seconds has to lie between two limits.
#define CHECK_TIME(seconds, least, most) \
    do { \
        checks++; errno = 0; \
        double got_ = (seconds); \
        if (got_ < (least) || got_ > (most)) \
            report_value(__FILE__, __LINE__, #seconds " in ms", (long long)(got_ * 1000), \
                         (long long)((least) * 1000)); \
    } while (0)

// Like `CHECK`, but ends the case after a failure, because the rest would make no sense.
#define NEED(condition) \
    do { \
        checks++; errno = 0; \
        if (!(condition)) { report(__FILE__, __LINE__, #condition); return; } \
    } while (0)

// ---- What `main` uses ----

#define START(name) start(name, argc, argv)
#define RUN(function) run(#function, __FILE__, __LINE__, function, 8)
#define RUN_FOR(function, seconds) run(#function, __FILE__, __LINE__, function, seconds)
// The same in a new, empty folder, so that cases do not find the files of others.
#define RUN_IN_FOLDER(function) run_in_folder(#function, __FILE__, __LINE__, function)
#define END() finish()

// ---- The rest is how it works ----

static void report(const char *file, int line, const char *what) {
    int error = errno;
    const char *slash = strrchr(file, '/');
    bad++;
    printf("FAIL %s:%d %.150s%s%s, errno %d\n", slash ? slash + 1 : file, line, what,
           place ? " in " : "", place ? place : "", error);
    fflush(stdout);
}

MAYBE_UNUSED static void report_value(const char *file, int line, const char *call, long long got,
                                      long long wanted) {
    char text[200];
    int error = errno;
    snprintf(text, sizeof text, "%.90s is %lld, not %lld", call, got, wanted);
    errno = error;
    report(file, line, text);
}

MAYBE_UNUSED static void report_errno(const char *file, int line, const char *call, long long got,
                                      const char *wanted, int error) {
    char text[200];
    snprintf(text, sizeof text, "%.90s is %lld, not -1 with %s", call, got, wanted);
    errno = error;
    report(file, line, text);
}

MAYBE_UNUSED static void skipped(const char *what, const char *why) {
    printf("skipped %s: %s\n", what, why);
    fflush(stdout);
}

// Says whether this is Hyle. Some checks hold only there.
MAYBE_UNUSED static int hyle(void) {
    struct utsname names;
    return uname(&names) == 0 && strcmp(names.sysname, "Hyle") == 0;
}

// Seconds of a clock that nobody sets.
MAYBE_UNUSED static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (double)t.tv_sec + (double)t.tv_nsec / 1e9;
}

// Waits so many milliseconds, also if signals come meanwhile.
MAYBE_UNUSED static void rest(int milliseconds) {
    struct timespec t = {milliseconds / 1000, milliseconds % 1000 * 1000000L};
    while (nanosleep(&t, &t) == -1 && errno == EINTR) {}
}

// `fork` for a child of a case. Its alarm ends it if it hangs. It ends with `_exit`.
MAYBE_UNUSED static pid_t child(void) {
    fflush(stdout);
    pid_t pid = fork();
    if (pid == 0) {
        checks = bad = 0;
        alarm(8);
    }
    return pid;
}

// How a child has ended: its exit code, or `KILLED(signal)`. −1 if there is no such child.
#define KILLED(signal) (1000 + (signal))
MAYBE_UNUSED static int end_of(pid_t pid) {
    int status;
    pid_t got;
    if (pid <= 0) return -1;
    while ((got = waitpid(pid, &status, 0)) == -1 && errno == EINTR) {}
    if (got != pid) return -1;
    if (WIFEXITED(status)) return WEXITSTATUS(status);
    return WIFSIGNALED(status) ? KILLED(WTERMSIG(status)) : -2;
}

// Makes a file with this text. Returns 0, or −1.
MAYBE_UNUSED static int make_file(const char *path, const char *text) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd == -1) return -1;
    ssize_t length = (ssize_t)strlen(text), done = write(fd, text, (size_t)length);
    return close(fd) == 0 && done == length ? 0 : -1;
}

// Says whether a file has exactly this text, which is shorter than 4,096 bytes.
MAYBE_UNUSED static int file_is(const char *path, const char *text) {
    char buffer[4096];
    int fd = open(path, O_RDONLY);
    if (fd == -1) return 0;
    ssize_t length = read(fd, buffer, sizeof buffer);
    close(fd);
    return length == (ssize_t)strlen(text) && memcmp(buffer, text, (size_t)length) == 0;
}

// Sets what a signal does. `flags` are those of `sigaction`.
MAYBE_UNUSED static int on_signal(int signal, void (*handler)(int), int flags) {
    struct sigaction action;
    memset(&action, 0, sizeof action);
    action.sa_handler = handler;
    action.sa_flags = flags;
    sigemptyset(&action.sa_mask);
    return sigaction(signal, &action, NULL);
}

// For a program that a test should not have started. The result counts as a failure of its case.
MAYBE_UNUSED static int started_wrongly(void) {
    printf("FAIL a program has started, although `exec` should fail\n");
    return 129;
}

static pid_t running_case;

static void too_long(int signal) {
    (void)signal;
    kill(running_case, SIGKILL);
}

// The most checks of one case that are counted. The codes above it, up to 127, mean that something
// other than the end of the case has ended it: the layer below the library ends with 101 when it
// panics and with 102 when a program cannot begin, and a shell with 126 and 127.
#define MOST_CHECKS 99

// Runs one case in a child. The exit code of the child is the number of its checks, or 128 and the
// number of its failures. So for a case with failures, only these are counted.
MAYBE_UNUSED static void run(const char *name, const char *file, int line, void (*function)(void),
                             int seconds) {
    char text[200];
    fflush(stdout);
    pid_t pid = fork();
    if (pid == 0) {
        checks = bad = 0;
        alarm((unsigned)seconds);
        function();
        fflush(stdout);
        _exit(bad ? 128 + (bad < 100 ? bad : 100) : checks < MOST_CHECKS ? checks : MOST_CHECKS);
    }
    if (pid == -1) {
        checks++;
        report(file, line, "fork for a case");
        return;
    }
    // The alarm of the child ends it in time. This one is for a child that has none any more.
    running_case = pid;
    struct sigaction action, old;
    memset(&action, 0, sizeof action);
    action.sa_handler = too_long;
    sigemptyset(&action.sa_mask);
    sigaction(SIGALRM, &action, &old);
    alarm((unsigned)seconds + 2);
    int status = 0;
    pid_t got;
    while ((got = waitpid(pid, &status, 0)) == -1 && errno == EINTR) {}
    alarm(0);
    sigaction(SIGALRM, &old, NULL);
    if (got == pid && WIFEXITED(status) && WEXITSTATUS(status) <= MOST_CHECKS) {
        checks += WEXITSTATUS(status);
    } else if (got == pid && WIFEXITED(status) && WEXITSTATUS(status) >= 128) {
        checks += WEXITSTATUS(status) - 128;
        bad += WEXITSTATUS(status) - 128;
    } else if (got == pid && WIFEXITED(status)) {
        checks++;
        snprintf(text, sizeof text, "case %s ends with code %d", name, WEXITSTATUS(status));
        errno = 0;
        report(file, line, text);
    } else {
        int signal = got == pid && WIFSIGNALED(status) ? WTERMSIG(status) : 0;
        checks++;
        if (signal == SIGALRM || signal == SIGKILL)
            snprintf(text, sizeof text, "case %s hangs", name);
        else
            snprintf(text, sizeof text, "case %s ends with signal %d", name, signal);
        errno = 0;
        report(file, line, text);
    }
}

// Removes everything in a folder, and the folder itself.
static void remove_all(const char *path) {
    char below[4600];
    struct dirent *entry;
    struct stat about;
    DIR *folder = opendir(path);
    if (folder == NULL) return;
    while ((entry = readdir(folder)) != NULL) {
        if (strcmp(entry->d_name, ".") == 0 || strcmp(entry->d_name, "..") == 0) continue;
        if (snprintf(below, sizeof below, "%s/%s", path, entry->d_name) >= (int)sizeof below) continue;
        if (lstat(below, &about) == 0 && S_ISDIR(about.st_mode)) remove_all(below);
        else unlink(below);
    }
    closedir(folder);
    rmdir(path);
}

MAYBE_UNUSED static void start(const char *name, int argc, char **argv) {
    test_name = name;
    // Whoever starts the program may ignore or block signals, as a shell does for `&`.
    sigset_t none;
    sigemptyset(&none);
    for (int number = 1; number <= 64; number++) signal(number, SIG_DFL);
    sigprocmask(SIG_SETMASK, &none, NULL);
    if (getcwd(start_folder, sizeof start_folder) == NULL) strcpy(start_folder, "/");
    if (argc < 1 || strchr(argv[0], '/') == NULL)
        snprintf(self, sizeof self, "/usr/bin/%s", argc < 1 ? name : argv[0]);
    else if (argv[0][0] == '/')
        snprintf(self, sizeof self, "%s", argv[0]);
    else
        snprintf(self, sizeof self, "%.2000s/%.2000s", start_folder, argv[0]);
}

// Makes a new folder below `base` and goes there.
MAYBE_UNUSED static void enter_folder(const char *base) {
    snprintf(own_folder, sizeof own_folder, "%.4000s/posix-%s.%ld", base, test_name, (long)getpid());
    if (mkdir(own_folder, 0755) == -1 || chdir(own_folder) == -1) {
        checks++;
        report(__FILE__, __LINE__, "making a folder for the tests");
        own_folder[0] = 0;
        printf("FAILED %s %d of %d\n", test_name, bad, checks);
        exit(1);
    }
}

MAYBE_UNUSED static void run_in_folder(const char *name, const char *file, int line,
                                       void (*function)(void)) {
    if (mkdir(name, 0755) == -1 || chdir(name) == -1) {
        checks++;
        report(file, line, "making a folder for a case");
        return;
    }
    run(name, file, line, function, 10);
    if (chdir(own_folder) == -1) {
        printf("FAILED %s, its folder is gone\n", test_name);
        exit(1);
    }
    remove_all(name);
}

// Goes back, and removes the folder with all that is still in it.
MAYBE_UNUSED static void leave_folder(void) {
    if (chdir(start_folder) == -1 && chdir("/") == -1) return;
    if (own_folder[0]) remove_all(own_folder);
    own_folder[0] = 0;
}

MAYBE_UNUSED static int finish(void) {
    if (own_folder[0]) leave_folder();
    if (bad) printf("FAILED %s %d of %d\n", test_name, bad, checks);
    else printf("ok %s %d\n", test_name, checks);
    fflush(stdout);
    return bad != 0;
}

#endif
