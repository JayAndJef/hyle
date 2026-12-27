// Where Hyle is different from POSIX, and what is missing there.
//
// `docs/spec/unix.md` and `docs/spec/unix-functions.md` promise all of this, also the errors. It
// holds only in Hyle, so on other systems this program does nothing.

#include "check.h"
#include <aio.h>
#include <dlfcn.h>
#include <mqueue.h>
#include <pthread.h>
#include <pwd.h>
#include <sched.h>
#include <semaphore.h>
#include <spawn.h>
#include <sys/ioctl.h>
#include <sys/ipc.h>
#include <sys/mman.h>
#include <sys/msg.h>
#include <sys/resource.h>
#include <sys/sem.h>
#include <sys/shm.h>
#include <sys/socket.h>
#include <sys/statvfs.h>
#include <sys/sysmacros.h>
#include <sys/time.h>
#include <sys/times.h>
#include <sys/vfs.h>
#include <termios.h>
#include <threads.h>
#include <utmpx.h>

extern char **environ;

static volatile sig_atomic_t heard, count;
static siginfo_t last;

static void hear(int signal) {
    heard = signal;
    count++;
}

static void hear_more(int signal, siginfo_t *about, void *context) {
    (void)context;
    hear(signal);
    last = *about;
}

// ---- Programs ----

// Whoever ends takes all with it that it has started.
static void children_end_too(void) {
    for (int way = 0; way < 2; way++) {
        int ends[2];
        char byte;
        CHECK_IS(pipe(ends), 0);
        pid_t pid = child();
        if (pid == 0) {
            pid_t below = child();
            if (below == 0) {
                // This one would hold the pipe open for 5 s.
                rest(5000);
                _exit(0);
            }
            if (way == 0) _exit(3);
            raise(SIGKILL);
        }
        close(ends[1]);
        double before = now();
        CHECK_IS(end_of(pid), way == 0 ? 3 : KILLED(SIGKILL));
        CHECK_IS(read(ends[0], &byte, 1), 0);
        CHECK_TIME(now() - before, 0, 2.0);
    }
}

static void as_many_as_fit(void) {
    pid_t pids[80];
    int made = 0, error = 0, ended = 0;
    while (made < 80) {
        pids[made] = child();
        if (pids[made] == 0) {
            pause();
            _exit(0);
        }
        if (pids[made] == -1) {
            error = errno;
            break;
        }
        made++;
    }
    // 64 programs are the most, and two of them are this one and its parent.
    CHECK(made >= 10 && made <= 62);
    CHECK(error == EAGAIN || error == ENOMEM);
    for (int i = 0; i < made; i++) {
        kill(pids[i], SIGKILL);
        ended += end_of(pids[i]) == KILLED(SIGKILL);
    }
    CHECK_IS(ended, made);
    pid_t pid = child();
    if (pid == 0) _exit(4);
    CHECK_IS(end_of(pid), 4);
}

static void numbers_never_return(void) {
    pid_t before = getpid();
    int right = 0;
    for (int i = 0; i < 20; i++) {
        pid_t pid = child();
        if (pid == 0) _exit(0);
        right += pid > before && end_of(pid) == 0;
        before = pid;
    }
    CHECK_IS(right, 20);
}

static void sessions_and_groups(void) {
    char *words[] = {"x", "wrong", NULL};
    posix_spawnattr_t attributes;
    pid_t pid = child();
    CHECK_ERRNO(setsid(), EPERM);
    if (pid == 0) _exit(setsid() == -1 && errno == EPERM ? 0 : 1);
    CHECK_IS(end_of(pid), 0);
    CHECK_IS(posix_spawnattr_init(&attributes), 0);
    CHECK_IS(posix_spawnattr_setflags(&attributes, POSIX_SPAWN_SETSID), 0);
    CHECK_IS(posix_spawn(&pid, self, NULL, &attributes, words, environ), EPERM);
    // Program 1 belongs to another session, so it is as if it did not exist.
    CHECK_ERRNO(kill(1, 0), ESRCH);
    CHECK_ERRNO(kill(1, SIGTERM), ESRCH);
    CHECK_ERRNO(getpgid(1), ESRCH);
    CHECK_ERRNO(getsid(1), ESRCH);

    // `setpgid` works also for a child that has called `exec` already.
    int ready[2], wait[2];
    char byte, one[16], two[16];
    CHECK_IS(pipe(ready), 0);
    CHECK_IS(pipe(wait), 0);
    snprintf(one, sizeof one, "%d", ready[1]);
    snprintf(two, sizeof two, "%d", wait[0]);
    pid = child();
    if (pid == 0) {
        close(wait[1]);
        execl(self, "x", "+ready", one, two, (char *)NULL);
        _exit(98);
    }
    CHECK_IS(read(ready[0], &byte, 1), 1);
    CHECK_IS(setpgid(pid, 0), 0);
    CHECK_IS(getpgid(pid), pid);
    close(wait[1]);
    CHECK_IS(end_of(pid), 0);
}

static void exec_differently(void) {
    char *words[] = {"x", "wrong", NULL};
    // Every file counts as one that may be started. Whether it is a program shows then.
    CHECK_IS(make_file("text", "no program\n"), 0);
    CHECK_IS(chmod("text", 0644), 0);
    CHECK_IS(access("text", X_OK), 0);
    CHECK_ERRNO(execv("text", words), ENOEXEC);
    // The program of a script is no script.
    char text[4400];
    snprintf(text, sizeof text, "#!%s\n", self);
    CHECK_IS(make_file("script", text), 0);
    char here[4096];
    NEED(getcwd(here, sizeof here) != NULL);
    snprintf(text, sizeof text, "#!%.4000s/script\n", here);
    CHECK_IS(make_file("second", text), 0);
    CHECK_ERRNO(execv("second", words), ENOEXEC);
    // Words and environment have 256 KiB together.
    static char large[100001];
    memset(large, 'x', 100000);
    CHECK_ERRNO(execv(self, (char *[]){"x", large, large, large, NULL}), E2BIG);

    // A program for Hyle gets its words and descriptors 0 to 2.
    int ends[2];
    CHECK_IS(pipe(ends), 0);
    snprintf(text, sizeof text, "%.4000s/text", here);
    pid_t pid = child();
    if (pid == 0) {
        dup2(ends[1], 1);
        close(ends[0]), close(ends[1]);
        execl("/bin/cat", "cat", text, (char *)NULL);
        _exit(98);
    }
    close(ends[1]);
    char got[64] = "";
    CHECK_IS(read(ends[0], got, sizeof got), 11);
    CHECK(strcmp(got, "no program\n") == 0);
    CHECK_IS(end_of(pid), 0);
}

static void priorities(void) {
    struct sched_param parameters = {0};
    struct timespec t;
    errno = 0;
    int priority = getpriority(PRIO_PROCESS, 0), error = errno;
    CHECK(priority == 0 && error == 0);
    CHECK_IS(nice(0), 0);
    CHECK_ERRNO(nice(5), EPERM);
    CHECK_ERRNO(nice(-5), EPERM);
    CHECK_ERRNO(setpriority(PRIO_PROCESS, 0, 5), EPERM);
    CHECK_IS(setpriority(PRIO_PROCESS, 0, 0), 0);
    CHECK_ERRNO(sched_get_priority_max(SCHED_FIFO), ENOSYS);
    CHECK_ERRNO(sched_get_priority_min(SCHED_FIFO), ENOSYS);
    CHECK_ERRNO(sched_getparam(0, &parameters), ENOSYS);
    CHECK_ERRNO(sched_setparam(0, &parameters), ENOSYS);
    CHECK_ERRNO(sched_getscheduler(0), ENOSYS);
    CHECK_ERRNO(sched_setscheduler(0, SCHED_OTHER, &parameters), ENOSYS);
    CHECK_ERRNO(sched_rr_get_interval(0, &t), ENOSYS);
    posix_spawnattr_t attributes;
    int policy;
    posix_spawnattr_init(&attributes);
    CHECK_IS(posix_spawnattr_setschedparam(&attributes, &parameters), ENOSYS);
    CHECK_IS(posix_spawnattr_getschedparam(&attributes, &parameters), ENOSYS);
    CHECK_IS(posix_spawnattr_setschedpolicy(&attributes, SCHED_OTHER), ENOSYS);
    CHECK_IS(posix_spawnattr_getschedpolicy(&attributes, &policy), ENOSYS);
}

static void no_processor_time(void) {
    struct timespec t;
    struct tms parts = {1, 1, 1, 1};
    struct rusage used;
    memset(&used, 1, sizeof used);
    CHECK_IS(clock(), -1);
    CHECK_ERRNO(clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &t), EINVAL);
    CHECK_ERRNO(clock_gettime(CLOCK_THREAD_CPUTIME_ID, &t), EINVAL);
    clockid_t clock_of_it;
    CHECK_IS(clock_getcpuclockid(0, &clock_of_it), ENOSYS);
    CHECK(times(&parts) != (clock_t)-1);
    CHECK(parts.tms_utime == 0 && parts.tms_stime == 0 && parts.tms_cutime == 0 && parts.tms_cstime == 0);
    CHECK_IS(getrusage(RUSAGE_SELF, &used), 0);
    CHECK(used.ru_utime.tv_sec == 0 && used.ru_utime.tv_usec == 0 && used.ru_stime.tv_sec == 0);
    memset(&used, 1, sizeof used);
    pid_t pid = child();
    if (pid == 0) _exit(0);
    CHECK_IS(wait4(pid, NULL, 0, &used), pid);
    CHECK(used.ru_utime.tv_sec == 0 && used.ru_utime.tv_usec == 0 && used.ru_stime.tv_usec == 0);
    CHECK_ERRNO(clock_gettime(CLOCK_REALTIME, &t) == 0 ? clock_settime(CLOCK_REALTIME, &t) : 0, EPERM);
}

// ---- Signals ----

static void nothing_stops(void) {
    if (!hyle()) return;  // Elsewhere the tests themselves would stop.
    static const int stops[] = {SIGSTOP, SIGTSTP, SIGTTIN, SIGTTOU};
    int status;
    pid_t pid = child();
    if (pid == 0) {
        pause();
        _exit(0);
    }
    for (int i = 0; i < 4; i++) {
        CHECK_ERRNO(kill(pid, stops[i]), EINVAL);
        CHECK(raise(stops[i]) != 0);
        // Setting a handler is possible, but nothing can start it.
        if (stops[i] != SIGSTOP) CHECK_IS(on_signal(stops[i], hear, 0), 0);
    }
    CHECK_ERRNO(killpg(getpgrp(), SIGTSTP), EINVAL);
    CHECK_IS(count, 0);
    CHECK_IS(kill(pid, SIGCONT), 0);
    rest(20);
    CHECK_IS(waitpid(pid, &status, WNOHANG | WUNTRACED | WCONTINUED), 0);
    CHECK_IS(kill(pid, SIGTERM), 0);
    CHECK_IS(waitpid(pid, &status, WUNTRACED | WCONTINUED), pid);
    CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGTERM);
    CHECK_IS(on_signal(SIGCONT, hear, 0), 0);
    raise(SIGCONT);
    CHECK_IS(heard, SIGCONT);
}

static void leave_with_5(int signal) {
    (void)signal;
    _exit(5);
}

// A fault ends the program, whatever handler it has. A signal that somebody sends is handled.
static void faults(void) {
    pid_t pid = child();
    if (pid == 0) {
        volatile uintptr_t nowhere = 16;
        signal(SIGSEGV, leave_with_5);
        *(volatile int *)nowhere = 1;
        _exit(1);
    }
    CHECK_IS(end_of(pid), KILLED(SIGSEGV));
    pid = child();
    if (pid == 0) {
        volatile int zero = 0, number = 100;
        signal(SIGFPE, leave_with_5);
        number = number / zero;
        _exit(1);
    }
    CHECK_IS(end_of(pid), KILLED(SIGFPE));
    pid = child();
    if (pid == 0) {
        signal(SIGILL, leave_with_5);
        __asm__ volatile("ud2");
    }
    CHECK_IS(end_of(pid), KILLED(SIGILL));
    pid = child();
    if (pid == 0) {
        signal(SIGSEGV, leave_with_5);
        raise(SIGSEGV);
        _exit(1);
    }
    CHECK_IS(end_of(pid), 5);
}

static void who_has_sent_it(void) {
    struct sigaction action;
    siginfo_t about;
    sigset_t set;
    union sigval value = {0};
    memset(&action, 0, sizeof action);
    action.sa_sigaction = hear_more;
    action.sa_flags = SA_SIGINFO;
    sigemptyset(&action.sa_mask);
    CHECK_IS(sigaction(SIGUSR1, &action, NULL), 0);
    CHECK_IS(kill(getpid(), SIGUSR1), 0);
    CHECK(count == 1 && last.si_pid == 0 && last.si_uid == 0);
    sigemptyset(&set);
    sigaddset(&set, SIGUSR1);
    sigaddset(&set, SIGRTMIN);
    sigprocmask(SIG_BLOCK, &set, NULL);
    raise(SIGUSR1);
    memset(&about, 1, sizeof about);
    CHECK_IS(sigwaitinfo(&set, &about), SIGUSR1);
    CHECK(about.si_pid == 0 && about.si_uid == 0);
    CHECK_ERRNO(sigqueue(getpid(), SIGUSR1, value), ENOSYS);

    // The free signals do not count either.
    on_signal(SIGRTMIN, hear, 0);
    count = 0;
    for (int i = 0; i < 3; i++) raise(SIGRTMIN);
    sigprocmask(SIG_UNBLOCK, &set, NULL);
    CHECK_IS(count, 1);
}

// A program that only computes notices a signal at its next call, and not before.
static void no_handler_while_computing(void) {
    struct itimerval soon = {{0, 0}, {0, 10000}};
    on_signal(SIGALRM, hear, 0);
    CHECK_IS(setitimer(ITIMER_REAL, &soon, NULL), 0);
    unsigned long long start, end;
    __asm__ volatile("rdtsc; shl $32, %%rdx; or %%rdx, %%rax" : "=a"(start) : : "rdx");
    // At least 40 ms on a processor with up to 5 GHz.
    do __asm__ volatile("rdtsc; shl $32, %%rdx; or %%rdx, %%rax" : "=a"(end) : : "rdx");
    while (end - start < 200000000ULL);
    int during = count;
    sched_yield();
    CHECK_IS(during, 0);
    CHECK_IS(count, 1);

    struct itimerval timer = {{0, 0}, {1, 0}};
    CHECK_ERRNO(setitimer(ITIMER_VIRTUAL, &timer, NULL), EINVAL);
    CHECK_ERRNO(setitimer(ITIMER_PROF, &timer, NULL), EINVAL);
    CHECK_ERRNO(getitimer(ITIMER_VIRTUAL, &timer), EINVAL);
}

// `kill(-1, …)` reaches all programs of the session but the caller.
static void everybody(void) {
    if (!hyle()) return;  // Elsewhere it would reach all programs of the user.
    int ready[2];
    char byte;
    pid_t pids[2];
    CHECK_IS(pipe(ready), 0);
    // SIGURG does nothing to a program that does not want it, such as the parent of this one.
    on_signal(SIGURG, hear, 0);
    for (int i = 0; i < 2; i++) {
        pids[i] = child();
        if (pids[i] == 0) {
            sigset_t set, old;
            sigemptyset(&set);
            sigaddset(&set, SIGURG);
            sigprocmask(SIG_BLOCK, &set, &old);
            if (i == 1) setpgid(0, 0);
            if (write(ready[1], "r", 1) != 1) _exit(1);
            sigsuspend(&old);
            _exit(heard == SIGURG ? 6 : 1);
        }
    }
    for (int i = 0; i < 2; i++) CHECK_IS(read(ready[0], &byte, 1), 1);
    CHECK_IS(kill(-1, SIGURG), 0);
    CHECK_IS(count, 0);
    for (int i = 0; i < 2; i++) CHECK_IS(end_of(pids[i]), 6);
}

// ---- Descriptors and files ----

static void flags_of_descriptors(void) {
    int ends[2];
    CHECK_IS(pipe(ends), 0);
    // Another program can set O_NONBLOCK only for itself.
    pid_t pid = child();
    if (pid == 0) _exit(fcntl(ends[0], F_SETFL, O_NONBLOCK) == 0 ? 0 : 1);
    CHECK_IS(end_of(pid), 0);
    CHECK_IS(fcntl(ends[0], F_GETFL) & O_NONBLOCK, 0);

    // O_APPEND can only be chosen with `open`.
    int fd = open("a", O_RDWR | O_CREAT, 0644), more = open("a", O_WRONLY | O_APPEND);
    CHECK_ERRNO(fcntl(fd, F_SETFL, O_APPEND), EINVAL);
    CHECK_ERRNO(fcntl(more, F_SETFL, 0), EINVAL);
    CHECK_IS(fcntl(more, F_SETFL, O_APPEND | O_NONBLOCK), 0);

    struct flock lock = {.l_type = F_WRLCK, .l_whence = SEEK_SET};
    CHECK_ERRNO(fcntl(fd, F_SETLK, &lock), ENOLCK);
    CHECK_ERRNO(fcntl(fd, F_SETLKW, &lock), ENOLCK);
    CHECK_ERRNO(fcntl(fd, F_GETLK, &lock), ENOLCK);
    CHECK_ERRNO(lockf(fd, F_LOCK, 0), ENOLCK);
    CHECK_ERRNO(lockf(fd, F_TEST, 0), ENOLCK);
    CHECK_ERRNO(fcntl(fd, F_SETOWN, getpid()), EINVAL);
    CHECK_IS(posix_fallocate(fd, 0, 100), ENOTSUP);
    int value;
    CHECK_ERRNO(ioctl(ends[0], FIONREAD, &value), ENOTTY);
    CHECK_ERRNO(ioctl(fd, FIONREAD, &value), ENOTTY);
}

// At most 64 descriptors lead to the same server.
static void many_streams(void) {
    int made = 0, fd = -1, last_one = -1, ends[2];
    CHECK_IS(make_file("a", "x"), 0);
    while (made < 100 && (fd = open("a", O_RDONLY)) >= 0) made++, last_one = fd;
    int error = errno;
    CHECK(fd == -1 && error == EMFILE);
    CHECK(made >= 50 && made <= 64);
    // `dup` and the files in `/dev` ask no server.
    CHECK(open("/dev/null", O_RDONLY) >= 0);
    CHECK(dup(last_one) >= 0);
    made = 0;
    while (made < 100 && pipe(ends) == 0) made++;
    error = errno;
    CHECK_IS(error, EMFILE);
    CHECK(made >= 25 && made <= 32);
}

static void what_is_missing_for_files(void) {
    CHECK_IS(make_file("a", "x"), 0);
    CHECK_ERRNO(link("a", "b"), EPERM);
    CHECK_ERRNO(linkat(AT_FDCWD, "a", AT_FDCWD, "b", 0), EPERM);
    CHECK_ERRNO(mkfifo("p", 0644), EPERM);
    CHECK_ERRNO(mkfifoat(AT_FDCWD, "p", 0644), EPERM);
    CHECK_ERRNO(mknod("p", S_IFIFO | 0644, 0), EPERM);
    CHECK_ERRNO(mknodat(AT_FDCWD, "p", S_IFCHR | 0644, 1), EPERM);
    CHECK_ERRNO(access("b", F_OK), ENOENT);
    CHECK_ERRNO(access("p", F_OK), ENOENT);
}

static void names_of_files(void) {
    CHECK_IS(make_file("a", "x"), 0);
    static const char *const wrong[] = {"a:b", "a\377b", "\303"};
    for (int i = 0; i < 3; i++) {
        CHECK_ERRNO(open(wrong[i], O_WRONLY | O_CREAT, 0644), EILSEQ);
        CHECK_ERRNO(open(wrong[i], O_RDONLY), ENOENT);
        CHECK_ERRNO(access(wrong[i], F_OK), ENOENT);
        CHECK_ERRNO(mkdir(wrong[i], 0755), EILSEQ);
        CHECK_ERRNO(symlink("a", wrong[i]), EILSEQ);
        CHECK_ERRNO(rename("a", wrong[i]), EILSEQ);
        CHECK_ERRNO(unlink(wrong[i]), ENOENT);
    }
    CHECK(file_is("a", "x"));
    CHECK_IS(make_file("\303\244 \342\202\254", "x"), 0);
    CHECK_IS(pathconf(".", _PC_NAME_MAX), 252);
    CHECK_IS(pathconf(".", _PC_PATH_MAX), 1024);
    CHECK_IS(pathconf(".", _PC_LINK_MAX), 1);
    CHECK_IS(pathconf(".", _PC_PIPE_BUF), 4096);
}

static void what_stat_says(void) {
    struct stat a, b;
    struct timespec t[2] = {{1000, 5}, {2000, 7}};
    CHECK_IS(make_file("a", "x"), 0);
    CHECK_IS(chmod("a", 0600), 0);
    CHECK_IS(utimensat(AT_FDCWD, "a", t, 0), 0);
    CHECK_IS(stat("a", &a), 0);
    CHECK_IS(a.st_mode, S_IFREG | 0755);
    CHECK(a.st_uid == 1000 && a.st_gid == 1000 && a.st_nlink == 1);
    CHECK_IS(stat(".", &b), 0);
    CHECK_IS(a.st_dev, b.st_dev);
    // Each place between which `rename` fails has a number of its own.
    static const struct { const char *path; int number; } places[] = {
        {"/home", 1}, {"/", 1}, {"/bin", 5}, {"/usr", 6}, {"/usr/bin", 6}, {"/tmp", 7}};
    for (size_t i = 0; i < sizeof places / sizeof *places; i++) {
        CHECK_IS(stat(places[i].path, &b), 0);
        CHECK_IS(b.st_dev, places[i].number);
    }
    CHECK_ERRNO(chmod("/usr/bin", 0755), EROFS);
    CHECK_IS(a.st_blksize, 262144);
    CHECK(a.st_mtim.tv_sec == 2000 && a.st_mtim.tv_nsec == 7);
    CHECK(a.st_atim.tv_sec == 2000 && a.st_atim.tv_nsec == 7);
    CHECK(a.st_ctim.tv_sec == 2000 && a.st_ctim.tv_nsec == 7);
    int fd = open("a", O_RDONLY);
    CHECK_IS(unlink("a"), 0);
    CHECK_IS(fstat(fd, &a), 0);
    CHECK_IS(a.st_nlink, 1);
    CHECK_IS(stat(".", &a), 0);
    CHECK_IS(a.st_mode, S_IFDIR | 0755);
    CHECK_IS(a.st_nlink, 1);
    CHECK_IS(stat("/usr", &a), 0);
    CHECK_IS(a.st_mode, S_IFDIR | 0555);
    CHECK_IS(stat("/bin/cat", &a), 0);
    CHECK_IS(a.st_mode, S_IFREG | 0555);

    int ends[2], other[2];
    CHECK_IS(pipe(ends), 0);
    CHECK_IS(pipe(other), 0);
    CHECK_IS(fstat(ends[0], &a), 0);
    CHECK_IS(fstat(other[0], &b), 0);
    CHECK(S_ISFIFO(a.st_mode) && a.st_dev == 2 && b.st_dev == 2 && a.st_ino != b.st_ino);
    static const struct { const char *path; int number; } devices[] = {
        {"/dev/null", 1}, {"/dev/zero", 2}, {"/dev/random", 3}, {"/dev/urandom", 3}};
    for (int i = 0; i < 4; i++) {
        CHECK_IS(stat(devices[i].path, &a), 0);
        CHECK(S_ISCHR(a.st_mode) && a.st_dev == 4);
        CHECK_IS(a.st_ino, devices[i].number);
        CHECK_IS(a.st_rdev, 4 * 256 + devices[i].number);
    }
    CHECK_IS(stat("/dev", &a), 0);
    CHECK(S_ISDIR(a.st_mode) && a.st_dev == 4 && a.st_ino == 4);
    if (isatty(0)) {
        CHECK_IS(fstat(0, &a), 0);
        CHECK(S_ISCHR(a.st_mode) && a.st_dev == 3 && a.st_rdev == 3 * 256 + a.st_ino);
        CHECK_IS(stat("/dev/tty", &b), 0);
        CHECK(a.st_dev == b.st_dev && a.st_ino == b.st_ino);
    }

    struct statvfs room;
    struct statfs linux_way;
    CHECK_IS(statvfs(".", &room), 0);
    CHECK(room.f_files == 0 && room.f_ffree == 0 && room.f_favail == 0);
    CHECK_IS(statfs(".", &linux_way), 0);
    CHECK_IS(linux_way.f_type, 0);
}

static void rights(void) {
    CHECK_IS(make_file("a", "x"), 0);
    CHECK_IS(mkdir("d", 0755), 0);
    int fd = open("a", O_RDWR);
    // The owner cannot lose the right to read or to write.
    CHECK_ERRNO(chmod("a", 0444), EPERM);
    CHECK_ERRNO(chmod("a", 0200), EPERM);
    CHECK_ERRNO(chmod("a", 0), EPERM);
    CHECK_ERRNO(chmod("d", 0555), EPERM);
    CHECK_ERRNO(fchmod(fd, 0400), EPERM);
    CHECK_ERRNO(fchmodat(AT_FDCWD, "a", 0400, 0), EPERM);
    CHECK_IS(write(fd, "y", 1), 1);
    // `umask` and the third argument of `open` have no effect.
    struct stat about;
    umask(0777);
    int other = open("b", O_WRONLY | O_CREAT, 0);
    CHECK(other >= 0);
    CHECK_IS(fstat(other, &about), 0);
    CHECK_IS(about.st_mode, S_IFREG | 0755);
    CHECK(open("b", O_RDWR) >= 0);

    CHECK(getuid() == 1000 && geteuid() == 1000 && getgid() == 1000 && getegid() == 1000);
    CHECK(getgroups(0, NULL) <= 1);
    struct passwd *user = getpwuid(1000);
    CHECK(user != NULL && strcmp(user->pw_name, "user") == 0 && strcmp(user->pw_dir, "/home") == 0);
    setenv("LOGNAME", "somebody", 1);
    CHECK(getlogin() != NULL && strcmp(getlogin(), "somebody") == 0);
    char name[32];
    CHECK_IS(getlogin_r(name, sizeof name), 0);
    CHECK(strcmp(name, "somebody") == 0);
    struct utmpx nobody;
    memset(&nobody, 0, sizeof nobody);
    CHECK(getutxent() == NULL && getutxid(&nobody) == NULL && getutxline(&nobody) == NULL);
    CHECK(pututxline(&nobody) == NULL);
}

static void what_nobody_may_change(void) {
    static const char *const folders[] = {"/usr/x", "/usr/bin/x", "/bin/x", "/dev/x"};
    CHECK_IS(make_file("a", "x"), 0);
    for (int i = 0; i < 4; i++) {
        CHECK_ERRNO(open(folders[i], O_WRONLY | O_CREAT, 0644), EROFS);
        CHECK_ERRNO(mkdir(folders[i], 0755), EROFS);
        CHECK_ERRNO(symlink("a", folders[i]), EROFS);
    }
    CHECK_ERRNO(unlink("/dev/null"), EROFS);
    CHECK_ERRNO(access("/usr", W_OK), EROFS);
    CHECK_ERRNO(access("/bin/cat", W_OK), EROFS);
    CHECK_IS(access("/bin/cat", R_OK | X_OK), 0);
    if (strncmp(self, "/usr/", 5) == 0) CHECK_ERRNO(open(self, O_WRONLY), EROFS);
    // A list of `/dev` is empty.
    DIR *folder = opendir("/dev");
    NEED(folder != NULL);
    int others = 0;
    struct dirent *entry;
    while ((entry = readdir(folder)) != NULL)
        others += strcmp(entry->d_name, ".") != 0 && strcmp(entry->d_name, "..") != 0;
    CHECK_IS(others, 0);
    closedir(folder);

    if (!hyle()) return;
    CHECK_ERRNO(rmdir("/home"), EBUSY);
    CHECK_ERRNO(rmdir("/tmp"), EBUSY);
    CHECK_ERRNO(rename("/tmp", "/home/surely-not"), EBUSY);
    // `/tmp` and the disk are different places.
    char there[64];
    snprintf(there, sizeof there, "/home/posix-moved.%ld", (long)getpid());
    CHECK_ERRNO(rename("a", there), EXDEV);
    CHECK(file_is("a", "x"));
}

// A descriptor for a folder, and the current folder, are remembered by their paths.
static void renamed_folders(void) {
    char before[4096];
    CHECK(getcwd(before, sizeof before) != NULL);
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(make_file("d/a", "x"), 0);
    int fd = open("d", O_RDONLY | O_DIRECTORY);
    CHECK_IS(chdir("d"), 0);
    CHECK_IS(rename("../d", "../e"), 0);
    CHECK_ERRNO(openat(fd, "a", O_RDONLY), ENOENT);
    CHECK_ERRNO(fchdir(fd), ENOENT);
    CHECK_ERRNO(open("a", O_RDONLY), ENOENT);
    CHECK_IS(chdir(before), 0);
    CHECK(file_is("e/a", "x"));
}

static void a_full_place(void) {
    // `/tmp` has 16 MiB. Whoever fills it gets ENOSPC, and what was written before stays.
    static char bytes[262144];
    long long written = 0;
    ssize_t n = 0;
    int fd = open("full", O_RDWR | O_CREAT, 0644);
    NEED(fd >= 0);
    while (written < 64 << 20 && (n = write(fd, bytes, sizeof bytes)) > 0) written += n;
    int error = errno;
    CHECK(n == -1 && error == ENOSPC);
    CHECK(written > 1 << 20);
    struct stat about;
    CHECK_IS(fstat(fd, &about), 0);
    CHECK_IS(about.st_size, written);
    CHECK_IS(ftruncate(fd, 0), 0);
    // The position is far behind the end now, and there would be no room to fill the gap.
    CHECK_IS(lseek(fd, 0, SEEK_SET), 0);
    CHECK_IS(write(fd, bytes, sizeof bytes), sizeof bytes);
    CHECK_IS(unlink("full"), 0);
}

static void copies_of_descriptors(void) {
    char text[8];
    CHECK_IS(make_file("a", "0123"), 0);
    int fd = open("a", O_RDONLY);
    CHECK_IS(read(fd, text, 1), 1);
    snprintf(text, sizeof text, "%d", fd);
    char path[32];
    snprintf(path, sizeof path, "/dev/fd/%s", text);
    int copy = open(path, O_RDONLY);
    CHECK(copy >= 0);
    CHECK_IS(read(copy, text, 1), 1);
    CHECK_IS(text[0], '1');
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 2);
}

static void buffers(void) {
    // `FILE` collects 64 KiB, and BUFSIZ stays 1,024.
    struct stat about;
    CHECK_IS(BUFSIZ, 1024);
    FILE *file = fopen("a", "w");
    NEED(file != NULL);
    for (int i = 0; i < 60000; i++) putc('x', file);
    CHECK_IS(stat("a", &about), 0);
    CHECK_IS(about.st_size, 0);
    for (int i = 0; i < 10000; i++) putc('x', file);
    CHECK_IS(stat("a", &about), 0);
    CHECK(about.st_size > 0);
    CHECK_IS(fclose(file), 0);
    CHECK_IS(stat("a", &about), 0);
    CHECK_IS(about.st_size, 70000);
}

// ---- Memory ----

static void memory(void) {
    struct rlimit limit;
    size_t page = 4096;
    int usual = MAP_PRIVATE | MAP_ANONYMOUS;
    char *a = mmap(NULL, 4 * page, PROT_READ | PROT_WRITE, usual, -1, 0);
    NEED(a != MAP_FAILED);
    a[0] = 'a';
    CHECK_ERRNO(mprotect(a, page, PROT_READ), ENOTSUP);
    CHECK_ERRNO(mprotect(a, page, PROT_NONE), ENOTSUP);
    CHECK_ERRNO(mprotect(a, page, PROT_READ | PROT_EXEC), ENOTSUP);
    a[1] = 'b';
    CHECK_ERRNO(madvise(a, page, MADV_DONTNEED), EINVAL);
    CHECK_IS(a[0], 'a');
    CHECK(mmap(NULL, page, PROT_READ | PROT_WRITE | PROT_EXEC, usual, -1, 0) == MAP_FAILED &&
          errno == ENOTSUP);
    CHECK(mmap(NULL, page, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0) == MAP_FAILED &&
          errno == ENOTSUP);
    CHECK_IS(make_file("a", "x"), 0);
    int fd = open("a", O_RDWR);
    CHECK(mmap(NULL, page, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0) == MAP_FAILED && errno == ENOTSUP);
    CHECK_ERRNO(shm_open("/x", O_RDWR | O_CREAT, 0600), ENOSYS);
    CHECK_ERRNO(shm_unlink("/x"), ENOSYS);

    // Memory counts at once, up to the limit of the session.
    CHECK_IS(getrlimit(RLIMIT_AS, &limit), 0);
    CHECK(limit.rlim_cur != RLIM_INFINITY && limit.rlim_cur >= 1 << 20);
    if (limit.rlim_cur != RLIM_INFINITY)
        CHECK(mmap(NULL, limit.rlim_cur, PROT_READ | PROT_WRITE, usual, -1, 0) == MAP_FAILED &&
              errno == ENOMEM);
    CHECK(mmap(NULL, 1 << 30, PROT_NONE, usual, -1, 0) != MAP_FAILED);

    // About 120 ranges that do not touch each other. The next one can begin right behind the last, so
    // the first page of each goes away again, and not the second one.
    int ranges = 0;
    while (ranges < 300) {
        char *b = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE, usual, -1, 0);
        if (b == MAP_FAILED || munmap(b, page) == -1) break;
        ranges++;
    }
    CHECK(ranges >= 80 && ranges <= 128);
}

static void the_limits(void) {
    struct rlimit limit;
    CHECK_IS(sysconf(_SC_OPEN_MAX), 256);
    CHECK_IS(sysconf(_SC_CHILD_MAX), 63);
    CHECK_IS(sysconf(_SC_NPROCESSORS_ONLN), 1);
#ifdef LIBRARY_OF_HYLE
    CHECK_IS(NAME_MAX, 252);
    CHECK_IS(PATH_MAX, 1024);
    CHECK_IS(PIPE_BUF, 4096);
#ifdef OPEN_MAX
    CHECK_IS(OPEN_MAX, 256);
#endif
#ifdef CHILD_MAX
    CHECK_IS(CHILD_MAX, 63);
#endif
#ifdef LINK_MAX
    CHECK_IS(LINK_MAX, 1);
#endif
#endif
    CHECK_IS(getrlimit(RLIMIT_NOFILE, &limit), 0);
    CHECK(limit.rlim_cur == 256 && limit.rlim_max == 256);
    limit.rlim_cur = 100;
    CHECK_ERRNO(setrlimit(RLIMIT_NOFILE, &limit), EPERM);
    CHECK_IS(getrlimit(RLIMIT_CORE, &limit), 0);
    CHECK(limit.rlim_cur == RLIM_INFINITY);
    limit.rlim_cur = 0;
    CHECK_ERRNO(setrlimit(RLIMIT_CORE, &limit), EPERM);
    char bytes[300];
    CHECK_IS(getentropy(bytes, 257), -1);
    CHECK_IS(gethostid(), 0);
}

// ---- The terminal and time ----

static void the_terminal(void) {
    struct termios usual, t;
    CHECK_ERRNO(posix_openpt(O_RDWR), ENOSYS);
    if (tcgetattr(0, &usual) == -1) {
        skipped("the terminal", "descriptor 0 is none");
        return;
    }
    static const int without[] = {VSUSP, VSTART, VSTOP, VLNEXT, VDISCARD, VREPRINT, VEOL, VEOL2};
    int right = 0;
    for (int i = 0; i < 8; i++) right += usual.c_cc[without[i]] == _POSIX_VDISABLE;
    CHECK_IS(right, 8);
    CHECK_IS(usual.c_cc[VQUIT], 28);
    // Other keys are ignored, and the rest of the request is done.
    t = usual;
    t.c_cc[VINTR] = 7;
    t.c_cc[VSUSP] = 26;
    t.c_iflag ^= IXON;
    t.c_oflag ^= OPOST;
    CHECK_IS(tcsetattr(0, TCSANOW, &t), 0);
    CHECK_IS(tcgetattr(0, &t), 0);
    CHECK_IS(t.c_cc[VINTR], 3);
    CHECK_IS(t.c_cc[VSUSP], _POSIX_VDISABLE);
    CHECK_IS(t.c_iflag & IXON, (usual.c_iflag ^ IXON) & IXON);
    CHECK_IS(t.c_oflag & OPOST, (usual.c_oflag ^ OPOST) & OPOST);
    CHECK_IS(tcsetattr(0, TCSANOW, &usual), 0);
    if (hyle()) {
        CHECK_IS(tcflow(0, TCOOFF), 0);
        CHECK_IS(tcflow(0, TCOON), 0);
    }
#ifndef __GLIBC__
    struct winsize size;
    CHECK_IS(tcgetwinsize(0, &size), 0);
    CHECK_ERRNO(tcsetwinsize(0, &size), EPERM);
#endif
}

static void the_zone(void) {
    char name[32];
    time_t t = 1700000000;
    struct tm *parts;
    // Without TZ it is the zone of the user, and its name is the difference in hours.
    unsetenv("TZ");
    tzset();
    parts = localtime(&t);
    NEED(parts != NULL);
    CHECK_IS(parts->tm_isdst, 0);
    long hours = parts->tm_gmtoff / 3600;
    strftime(name, sizeof name, "%Z", parts);
    if (parts->tm_gmtoff == 0) {
        CHECK(strcmp(name, "UTC") == 0);
    } else {
        CHECK_IS(name[0], hours < 0 ? '-' : '+');
        CHECK(strlen(name) >= 3 && (name[1] - '0') * 10 + name[2] - '0' == labs(hours));
    }
    CHECK_IS(timezone, -parts->tm_gmtoff);
    // There are no files with the rules of cities.
    setenv("TZ", "Europe/Berlin", 1);
    parts = localtime(&t);
    CHECK(parts != NULL && parts->tm_gmtoff == 0 && parts->tm_hour == 22);
}

// ---- What is missing ----

static void between_programs(void) {
    char bytes[64];
    struct sembuf step = {0};
    struct msqid_ds queue;
    struct shmid_ds shared;
    CHECK_ERRNO(msgget(IPC_PRIVATE, 0600), ENOSYS);
    CHECK_ERRNO(msgsnd(0, bytes, 1, 0), ENOSYS);
    CHECK_ERRNO(msgrcv(0, bytes, 1, 0, 0), ENOSYS);
    CHECK_ERRNO(msgctl(0, IPC_STAT, &queue), ENOSYS);
    CHECK_ERRNO(semget(IPC_PRIVATE, 1, 0600), ENOSYS);
    CHECK_ERRNO(semop(0, &step, 1), ENOSYS);
    CHECK_ERRNO(semctl(0, 0, GETVAL), ENOSYS);
    CHECK_ERRNO(shmget(IPC_PRIVATE, 4096, 0600), ENOSYS);
    CHECK_ERRNO((intptr_t)shmat(0, NULL, 0), ENOSYS);
    CHECK_ERRNO(shmdt(bytes), ENOSYS);
    CHECK_ERRNO(shmctl(0, IPC_STAT, &shared), ENOSYS);

    struct mq_attr about = {0};
    struct timespec t = {0, 0};
    mqd_t none = (mqd_t)0;
    CHECK_ERRNO(mq_open("/x", O_RDWR | O_CREAT, 0600, NULL), ENOSYS);
    CHECK_ERRNO(mq_unlink("/x"), ENOSYS);
    CHECK_ERRNO(mq_getattr(none, &about), ENOSYS);
    CHECK_ERRNO(mq_setattr(none, &about, NULL), ENOSYS);
    CHECK_ERRNO(mq_notify(none, NULL), ENOSYS);
    CHECK_ERRNO(mq_send(none, bytes, 1, 0), ENOSYS);
    CHECK_ERRNO(mq_timedsend(none, bytes, 1, 0, &t), ENOSYS);
    CHECK_ERRNO(mq_receive(none, bytes, sizeof bytes, NULL), ENOSYS);
    CHECK_ERRNO(mq_timedreceive(none, bytes, sizeof bytes, NULL, &t), ENOSYS);
    CHECK_ERRNO(mq_close((mqd_t)200), ENOSYS);
}

static void libraries(void) {
    CHECK(dlopen(NULL, RTLD_NOW) == NULL);
    const char *why = dlerror();
    CHECK(why != NULL && strstr(why, "support") != NULL);
    CHECK(dlsym(RTLD_DEFAULT, "printf") == NULL);
    Dl_info about;
    CHECK_IS(dladdr((void *)(uintptr_t)getpid, &about), 0);
}

static void *a_thread(void *argument) { return argument; }
static int another_thread(void *argument) { return argument != NULL; }

static void threads_and_network(void) {
    pthread_t thread;
    thrd_t other;
    CHECK_IS(pthread_create(&thread, NULL, a_thread, NULL), EAGAIN);
    CHECK_IS(thrd_create(&other, another_thread, NULL), thrd_nomem);
    CHECK(sem_open("/x", O_CREAT, 0600, 1) == SEM_FAILED && errno == ENOSYS);
    int pair[2];
    CHECK_ERRNO(socket(AF_INET, SOCK_STREAM, 0), EAFNOSUPPORT);
    CHECK_ERRNO(socket(AF_UNIX, SOCK_STREAM, 0), EAFNOSUPPORT);
    CHECK_ERRNO(socketpair(AF_UNIX, SOCK_STREAM, 0, pair), EAFNOSUPPORT);

    char byte = 'x';
    struct aiocb request;
    memset(&request, 0, sizeof request);
    request.aio_fildes = open("/dev/null", O_RDWR);
    request.aio_buf = &byte;
    request.aio_nbytes = 1;
    request.aio_sigevent.sigev_notify = SIGEV_NONE;
    CHECK_ERRNO(aio_read(&request), EAGAIN);
    CHECK_ERRNO(aio_write(&request), EAGAIN);
    CHECK_ERRNO(aio_fsync(O_SYNC, &request), EAGAIN);
    request.aio_lio_opcode = LIO_WRITE;
    CHECK_ERRNO(lio_listio(LIO_NOWAIT, (struct aiocb *[]){&request}, 1, NULL), EAGAIN);
}

static void timers(void) {
    timer_t timer = 0;
    struct itimerspec t = {{0, 0}, {1, 0}};
    struct sigevent event;
    memset(&event, 0, sizeof event);
    event.sigev_notify = SIGEV_SIGNAL;
    event.sigev_signo = SIGUSR1;
    CHECK_ERRNO(timer_create(CLOCK_REALTIME, &event, &timer), ENOSYS);
    CHECK_ERRNO(timer_create(CLOCK_REALTIME, NULL, &timer), ENOSYS);
    timer = 0;
    CHECK_ERRNO(timer_settime(timer, 0, &t, NULL), ENOSYS);
    CHECK_ERRNO(timer_gettime(timer, &t), ENOSYS);
    CHECK_ERRNO(timer_getoverrun(timer), ENOSYS);
    CHECK_ERRNO(timer_delete(timer), ENOSYS);
}

int main(int argc, char **argv) {
    if (argc == 4 && strcmp(argv[1], "+ready") == 0) {
        // The other half of `sessions_and_groups`: says that it runs, and waits for the end.
        char byte;
        if (write(atoi(argv[2]), "r", 1) != 1) return 1;
        return read(atoi(argv[3]), &byte, 1) == 0 ? 0 : 2;
    }
    // Only a test that goes wrong starts this program with other words.
    if (argc > 1) return started_wrongly();
    START("differences");
    if (!hyle()) {
        skipped("differences", "they are only in Hyle");
        return END();
    }
    enter_folder("/tmp");
    RUN(children_end_too);
    RUN_FOR(as_many_as_fit, 15);
    RUN(numbers_never_return);
    RUN(sessions_and_groups);
    RUN_IN_FOLDER(exec_differently);
    RUN(priorities);
    RUN(no_processor_time);
    RUN(nothing_stops);
    RUN(faults);
    RUN(who_has_sent_it);
    RUN(no_handler_while_computing);
    RUN(everybody);
    RUN_IN_FOLDER(flags_of_descriptors);
    RUN_IN_FOLDER(many_streams);
    RUN_IN_FOLDER(what_is_missing_for_files);
    RUN_IN_FOLDER(names_of_files);
    RUN_IN_FOLDER(what_stat_says);
    RUN_IN_FOLDER(rights);
    RUN_IN_FOLDER(what_nobody_may_change);
    RUN_IN_FOLDER(renamed_folders);
    RUN_IN_FOLDER(a_full_place);
    RUN_IN_FOLDER(copies_of_descriptors);
    RUN_IN_FOLDER(buffers);
    RUN_IN_FOLDER(memory);
    RUN(the_limits);
    RUN(the_terminal);
    RUN(the_zone);
    RUN(between_programs);
    RUN(libraries);
    RUN(threads_and_network);
    RUN(timers);
    return END();
}
