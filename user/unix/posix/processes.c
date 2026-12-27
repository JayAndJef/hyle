// Programs that copy themselves: `fork`, the kinds of `wait`, how a program ends, and groups.

#include "check.h"
#include <assert.h>
#include <sched.h>
#include <sys/resource.h>
#include <sys/time.h>

static void a_copy(void) {
    static int in_data = 1;
    int on_stack = 1, *on_heap = malloc(sizeof *on_heap);
    pid_t me = getpid(), group = getpgrp(), session = getsid(0);
    NEED(on_heap != NULL);
    *on_heap = 1;
    pid_t pid = child();
    if (pid == 0) {
        int right = getpid() != me && getppid() == me && getpgrp() == group && getsid(0) == session;
        right = right && in_data == 1 && on_stack == 1 && *on_heap == 1;
        in_data = on_stack = *on_heap = 2;
        _exit(right ? 0 : 1);
    }
    CHECK(pid > 0 && pid != me);
    CHECK_IS(end_of(pid), 0);
    CHECK(in_data == 1 && on_stack == 1 && *on_heap == 1);
    CHECK_IS(getpid(), me);
    free(on_heap);

    pid = _Fork();
    if (pid == 0) _exit(9);
    CHECK_IS(end_of(pid), 9);
    pid = vfork();
    if (pid == 0) _exit(8);
    CHECK_IS(end_of(pid), 8);
}

static void exit_codes(void) {
    static const int codes[] = {0, 1, 127, 128, 255, 256, 263, -1};
    for (size_t i = 0; i < sizeof codes / sizeof *codes; i++) {
        pid_t pid = child();
        if (pid == 0) _exit(codes[i]);
        CHECK_IS(end_of(pid), codes[i] & 255);
    }
    pid_t pid = child();
    if (pid == 0) _Exit(5);
    CHECK_IS(end_of(pid), 5);
}

static void ended_by_a_signal(void) {
    static const int signals[] = {SIGKILL, SIGTERM, SIGHUP, SIGINT, SIGUSR1, SIGALRM, SIGPIPE};
    int status;
    for (size_t i = 0; i < sizeof signals / sizeof *signals; i++) {
        pid_t pid = child();
        if (pid == 0) {
            pause();
            _exit(1);
        }
        CHECK_IS(kill(pid, signals[i]), 0);
        CHECK_IS(waitpid(pid, &status, 0), pid);
        CHECK(!WIFEXITED(status) && WIFSIGNALED(status) && WTERMSIG(status) == signals[i]);
    }
    // Also a program that only computes can be ended.
    pid_t pid = child();
    if (pid == 0) {
        volatile unsigned long n = 0;
        while (n != 1) n += 2;
    }
    rest(20);
    CHECK_IS(waitpid(pid, &status, WNOHANG), 0);
    CHECK_IS(kill(pid, SIGTERM), 0);
    CHECK_IS(end_of(pid), KILLED(SIGTERM));
}

static void return_from_handler(int signal) { (void)signal; }

static void aborting(void) {
    // `abort` ends the program whatever it has done with SIGABRT.
    for (int way = 0; way < 5; way++) {
        pid_t pid = child();
        if (pid == 0) {
            sigset_t set;
            sigemptyset(&set);
            sigaddset(&set, SIGABRT);
            if (way == 1) signal(SIGABRT, SIG_IGN);
            if (way == 2) sigprocmask(SIG_BLOCK, &set, NULL);
            if (way == 3) signal(SIGABRT, return_from_handler);
            if (way == 4) {
                // Without its message, because that is no failure.
                dup2(open("/dev/null", O_WRONLY), 2);
                assert(way == 0);
            }
            abort();
        }
        CHECK_IS(end_of(pid), KILLED(SIGABRT));
    }
}

// The usual end of a program that makes such a mistake.
static void faults(void) {
    pid_t pid = child();
    if (pid == 0) {
        volatile uintptr_t nowhere = 16;
        *(volatile int *)nowhere = 1;
        _exit(1);
    }
    CHECK_IS(end_of(pid), KILLED(SIGSEGV));
    pid = child();
    if (pid == 0) {
        volatile int zero = 0, number = 100;
        number = number / zero;
        _exit(1);
    }
    CHECK_IS(end_of(pid), KILLED(SIGFPE));
    pid = child();
    if (pid == 0) __asm__ volatile("ud2");
    CHECK_IS(end_of(pid), KILLED(SIGILL));
    pid = child();
    if (pid == 0) {
        static const int constant = 1;
        *(volatile int *)(uintptr_t)&constant = 2;
        _exit(1);
    }
    CHECK_IS(end_of(pid), KILLED(SIGSEGV));
}

static void waiting(void) {
    int status = 77;
    CHECK_ERRNO(wait(&status), ECHILD);
    CHECK_ERRNO(waitpid(-1, &status, WNOHANG), ECHILD);
    CHECK_ERRNO(waitpid(getppid(), &status, 0), ECHILD);
    pid_t pid = child();
    if (pid == 0) {
        rest(80);
        _exit(4);
    }
    CHECK_IS(waitpid(pid, &status, WNOHANG), 0);
    CHECK_IS(waitpid(-1, &status, WNOHANG), 0);
    CHECK_ERRNO(waitpid(pid, &status, 0x4000), EINVAL);
    CHECK_IS(wait(&status), pid);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 4 && !WIFSIGNALED(status) && !WIFSTOPPED(status));
    CHECK_ERRNO(waitpid(pid, &status, 0), ECHILD);

    // A child that has ended long ago still has its result, and the pointer may be null.
    pid = child();
    if (pid == 0) _exit(0);
    rest(30);
    CHECK_IS(kill(pid, 0), 0);
    CHECK_IS(waitpid(pid, NULL, 0), pid);
    CHECK_ERRNO(kill(pid, 0), ESRCH);

    struct rusage used;
    pid = child();
    if (pid == 0) _exit(6);
    CHECK_IS(wait3(&status, 0, &used), pid);
    CHECK_IS(WEXITSTATUS(status), 6);
    pid = child();
    if (pid == 0) _exit(7);
    CHECK_IS(wait4(pid, &status, 0, &used), pid);
    CHECK_IS(WEXITSTATUS(status), 7);
}

static void many_children(void) {
    enum { MANY = 12 };
    pid_t pids[MANY];
    int found[MANY] = {0}, once = 0, status;
    for (int i = 0; i < MANY; i++) {
        pids[i] = child();
        if (pids[i] == 0) _exit(100 + i);
    }
    // A certain one in the middle first, then whoever comes.
    CHECK_IS(end_of(pids[5]), 105);
    found[5]++;
    pid_t pid;
    while ((pid = waitpid(-1, &status, 0)) > 0)
        for (int i = 0; i < MANY; i++)
            found[i] += pid == pids[i] && WIFEXITED(status) && WEXITSTATUS(status) == 100 + i;
    int error = errno;
    CHECK_IS(error, ECHILD);
    for (int i = 0; i < MANY; i++) once += found[i] == 1;
    CHECK_IS(once, MANY);
}

static void with_waitid(void) {
    siginfo_t about;
    memset(&about, 0, sizeof about);
    CHECK_ERRNO(waitid(P_ALL, 0, &about, WEXITED), ECHILD);
    pid_t pid = child();
    if (pid == 0) {
        rest(50);
        _exit(33);
    }
    about.si_pid = 5;
    about.si_signo = 5;
    CHECK_IS(waitid(P_PID, (id_t)pid, &about, WEXITED | WNOHANG), 0);
    CHECK(about.si_pid == 0 && about.si_signo == 0);
    CHECK_ERRNO(waitid(P_PID, (id_t)pid, &about, 0), EINVAL);
    // With WNOWAIT, the result stays.
    CHECK_IS(waitid(P_PID, (id_t)pid, &about, WEXITED | WNOWAIT), 0);
    CHECK(about.si_pid == pid && about.si_signo == SIGCHLD);
    CHECK(about.si_code == CLD_EXITED && about.si_status == 33);
    CHECK_IS(about.si_uid, getuid());
    memset(&about, 0, sizeof about);
    CHECK_IS(waitid(P_ALL, 0, &about, WEXITED), 0);
    CHECK(about.si_pid == pid && about.si_status == 33);
    CHECK_ERRNO(waitid(P_PID, (id_t)pid, &about, WEXITED), ECHILD);

    pid = child();
    if (pid == 0) pause();
    CHECK_IS(kill(pid, SIGKILL), 0);
    CHECK_IS(waitid(P_PGID, (id_t)getpgrp(), &about, WEXITED), 0);
    CHECK(about.si_pid == pid && about.si_code == CLD_KILLED && about.si_status == SIGKILL);
}

static FILE *notes;

static void note_a(void) { fputc('a', notes); }
static void note_b(void) { fputc('b', notes); }
static void note_quick(void) {
    fputc('q', notes);
    fflush(notes);
}

// What the ways to end do: `exit` calls functions and writes what is still in a buffer.
static void ending(void) {
    for (int way = 0; way < 4; way++) {
        char text[16] = "";
        int ends[2];
        CHECK_IS(pipe(ends), 0);
        pid_t pid = child();
        if (pid == 0) {
            notes = fdopen(ends[1], "w");
            atexit(note_a);
            atexit(note_b);
            at_quick_exit(note_quick);
            fputc('0', notes);
            if (way == 0) exit(1);
            if (way == 1) _exit(1);
            if (way == 2) quick_exit(1);
            _Exit(1);
        }
        close(ends[1]);
        ssize_t length = read(ends[0], text, sizeof text - 1);
        CHECK_IS(end_of(pid), 1);
        close(ends[0]);
        if (way == 0) CHECK(length == 3 && strcmp(text, "0ba") == 0);
        if (way == 1 || way == 3) CHECK_IS(length, 0);
        if (way == 2) CHECK(length == 2 && strcmp(text, "0q") == 0);
    }
}

static void groups(void) {
    int status;
    pid_t me = getpid(), old = getpgrp();
    CHECK_IS(getpgid(0), old);
    CHECK_IS(getpgid(me), old);
    pid_t a = child();
    if (a == 0) {
        pause();
        _exit(0);
    }
    CHECK_IS(getpgid(a), old);
    CHECK_IS(getsid(a), getsid(0));
    CHECK_IS(setpgid(a, 0), 0);
    CHECK_IS(getpgid(a), a);
    pid_t b = child();
    if (b == 0) {
        pause();
        _exit(0);
    }
    // There is no group with the number of `b` yet, and then it joins that of `a`.
    CHECK_ERRNO(setpgid(a, b), EPERM);
    CHECK_IS(setpgid(b, a), 0);
    CHECK_IS(getpgid(b), a);
    CHECK_IS(getsid(b), getsid(0));

    // A group has nothing for `waitpid` until one of its programs ends.
    CHECK_IS(waitpid(-a, &status, WNOHANG), 0);
    pid_t c = child();
    if (c == 0) _exit(3);
    CHECK_IS(waitpid(0, &status, 0), c);
    CHECK_ERRNO(waitpid(0, &status, WNOHANG), ECHILD);
    CHECK_IS(kill(-a, SIGTERM), 0);
    int first = waitpid(-a, &status, 0);
    CHECK((first == a || first == b) && WIFSIGNALED(status) && WTERMSIG(status) == SIGTERM);
    int second = waitpid(-a, &status, 0);
    CHECK(first + second == a + b);
    CHECK_ERRNO(waitpid(-a, &status, 0), ECHILD);
    CHECK_ERRNO(kill(-a, 0), ESRCH);

    CHECK_ERRNO(setpgid(0, -1), EINVAL);
    CHECK_ERRNO(setpgid(a, 0), ESRCH);
    CHECK_ERRNO(getpgid(a), ESRCH);
    CHECK_ERRNO(getsid(a), ESRCH);
    // A child can also move itself, before or after its parent does the same.
    a = child();
    if (a == 0) _exit(setpgid(0, 0) == 0 && getpgrp() == getpid() ? 0 : 1);
    CHECK_IS(end_of(a), 0);
    CHECK_IS(getpgrp(), old);
}

// POSIX: whoever ignores SIGCHLD gets no results. `wait` waits for all children, and then fails.
static void nobody_wants_to_know(void) {
    int status;
    signal(SIGCHLD, SIG_IGN);
    pid_t pid = child();
    if (pid == 0) {
        rest(40);
        _exit(1);
    }
    double before = now();
    CHECK_ERRNO(wait(&status), ECHILD);
    CHECK_TIME(now() - before, 0.02, 3.0);

    CHECK_IS(on_signal(SIGCHLD, SIG_DFL, SA_NOCLDWAIT), 0);
    pid = child();
    if (pid == 0) _exit(1);
    CHECK_ERRNO(waitpid(pid, &status, 0), ECHILD);
    signal(SIGCHLD, SIG_DFL);
    pid = child();
    if (pid == 0) _exit(2);
    CHECK_IS(end_of(pid), 2);
}

static void grandchildren(void) {
    pid_t pid = child();
    if (pid == 0) {
        pid_t below = child();
        if (below == 0) {
            pid_t lowest = child();
            if (lowest == 0) _exit(3);
            _exit(end_of(lowest) + 1);
        }
        _exit(end_of(below) + 1);
    }
    CHECK_IS(end_of(pid), 5);
    CHECK_ERRNO(wait(NULL), ECHILD);
}

// Many children one after the other, so that nothing of them remains.
static void one_after_the_other(void) {
    int right = 0;
    for (int i = 0; i < 80; i++) {
        pid_t pid = child();
        if (pid == 0) _exit(i);
        right += end_of(pid) == i;
    }
    CHECK_IS(right, 80);
}

static void giving_way(void) { CHECK_IS(sched_yield(), 0); }

int main(int argc, char **argv) {
    START("processes");
    RUN(a_copy);
    RUN(exit_codes);
    RUN(ended_by_a_signal);
    RUN(aborting);
    RUN(faults);
    RUN(waiting);
    RUN(many_children);
    RUN(with_waitid);
    RUN(ending);
    RUN(groups);
    RUN(nobody_wants_to_know);
    RUN(grandchildren);
    RUN(one_after_the_other);
    RUN(giving_way);
    return END();
}
