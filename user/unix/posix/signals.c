// Signals: handlers, sets, waiting signals, calls that get interrupted, alarms, and jumps.

#include "check.h"
#include <setjmp.h>
#include <sys/time.h>

static volatile sig_atomic_t heard, count, order[8];
static siginfo_t last;

static void hear(int signal) {
    heard = signal;
    if (count < 8) order[count] = signal;
    count++;
}

static void hear_more(int signal, siginfo_t *about, void *context) {
    (void)context;
    hear(signal);
    last = *about;
}

static void forget(void) { heard = count = 0; }

static sigset_t set_of(int a, int b) {
    sigset_t set;
    sigemptyset(&set);
    if (a) sigaddset(&set, a);
    if (b) sigaddset(&set, b);
    return set;
}

static int is_blocked(int signal) {
    sigset_t now_blocked;
    return sigprocmask(SIG_BLOCK, NULL, &now_blocked) == 0 && sigismember(&now_blocked, signal) == 1;
}

static int is_pending(int signal) {
    sigset_t pending;
    return sigpending(&pending) == 0 && sigismember(&pending, signal) == 1;
}

static void a_handler(void) {
    struct sigaction action, old;
    CHECK_IS(on_signal(SIGUSR1, hear, 0), 0);
    CHECK_IS(raise(SIGUSR1), 0);
    CHECK_IS(heard, SIGUSR1);
    forget();
    // A signal to oneself has arrived when `kill` returns.
    CHECK_IS(kill(getpid(), SIGUSR1), 0);
    CHECK_IS(count, 1);

    memset(&action, 0, sizeof action);
    action.sa_sigaction = hear_more;
    action.sa_flags = SA_SIGINFO;
    sigemptyset(&action.sa_mask);
    sigaddset(&action.sa_mask, SIGUSR2);
    CHECK_IS(sigaction(SIGUSR1, &action, &old), 0);
    CHECK(old.sa_handler == hear && !(old.sa_flags & SA_SIGINFO));
    CHECK_IS(sigaction(SIGUSR1, NULL, &old), 0);
    CHECK(old.sa_sigaction == hear_more && (old.sa_flags & SA_SIGINFO));
    CHECK(sigismember(&old.sa_mask, SIGUSR2) == 1 && sigismember(&old.sa_mask, SIGTERM) == 0);
    forget();
    CHECK_IS(kill(getpid(), SIGUSR1), 0);
    CHECK_IS(count, 1);
    CHECK_IS(last.si_signo, SIGUSR1);
    CHECK_IS(last.si_code, SI_USER);

    CHECK(signal(SIGUSR2, hear) == SIG_DFL);
    CHECK(signal(SIGUSR2, SIG_IGN) == hear);
    CHECK(signal(SIGUSR2, SIG_DFL) == SIG_IGN);
    // A handler set with `signal` stays set.
    signal(SIGUSR2, hear);
    forget();
    raise(SIGUSR2);
    raise(SIGUSR2);
    CHECK_IS(count, 2);
}

static void wrong_numbers(void) {
    struct sigaction action;
    memset(&action, 0, sizeof action);
    action.sa_handler = hear;
    CHECK_ERRNO(sigaction(SIGKILL, &action, NULL), EINVAL);
    CHECK_ERRNO(sigaction(SIGSTOP, &action, NULL), EINVAL);
    CHECK_ERRNO(sigaction(0, &action, NULL), EINVAL);
    CHECK_ERRNO(sigaction(1000, &action, NULL), EINVAL);
    CHECK(signal(SIGKILL, hear) == SIG_ERR && errno == EINVAL);
    CHECK_ERRNO(kill(getpid(), 1000), EINVAL);
    CHECK_ERRNO(kill(getpid(), -1), EINVAL);
    CHECK_IS(kill(getpid(), 0), 0);
    CHECK_ERRNO(kill(0x7ffffff0, 0), ESRCH);
    CHECK_ERRNO(kill(0x7ffffff0, SIGTERM), ESRCH);
    CHECK_ERRNO(killpg(0x7ffffff0, 0), ESRCH);
    CHECK(raise(1000) != 0);
}

static int blocked_inside;

static void look_inside(int signal) {
    hear(signal);
    blocked_inside = is_blocked(SIGUSR1) | is_blocked(SIGUSR2) << 1;
}

static void raise_again(int signal) {
    hear(signal);
    // Blocked while this runs, so it comes after the return.
    if (count == 1) {
        raise(signal);
        if (count != 1) count = 100;
    }
}

static void raise_inside(int signal) {
    int before = count;
    hear(signal);
    if (before == 0) {
        raise(signal);
        if (count != 2) count = 100;
    }
}

static void the_set_of_a_handler(void) {
    struct sigaction action, after;
    memset(&action, 0, sizeof action);
    action.sa_handler = look_inside;
    action.sa_mask = set_of(SIGUSR2, 0);
    CHECK_IS(sigaction(SIGUSR1, &action, NULL), 0);
    raise(SIGUSR1);
    CHECK_IS(blocked_inside, 3);
    CHECK(!is_blocked(SIGUSR1) && !is_blocked(SIGUSR2));

    action.sa_flags = SA_NODEFER;
    CHECK_IS(sigaction(SIGUSR1, &action, NULL), 0);
    raise(SIGUSR1);
    CHECK_IS(blocked_inside, 2);

    CHECK_IS(on_signal(SIGUSR1, raise_again, 0), 0);
    forget();
    raise(SIGUSR1);
    CHECK_IS(count, 2);
    CHECK_IS(on_signal(SIGUSR1, raise_inside, SA_NODEFER), 0);
    forget();
    raise(SIGUSR1);
    CHECK_IS(count, 2);

    // SA_RESETHAND sets the usual way back before the handler runs.
    CHECK_IS(on_signal(SIGUSR1, hear, SA_RESETHAND), 0);
    forget();
    raise(SIGUSR1);
    CHECK_IS(count, 1);
    CHECK_IS(sigaction(SIGUSR1, NULL, &after), 0);
    CHECK(after.sa_handler == SIG_DFL);
}

static void blocking(void) {
    sigset_t set = set_of(SIGUSR1, SIGUSR2), one = set_of(SIGUSR1, 0), old, empty;
    sigemptyset(&empty);
    on_signal(SIGUSR1, hear, 0);
    on_signal(SIGUSR2, hear, 0);
    CHECK_IS(sigprocmask(SIG_BLOCK, &set, &old), 0);
    CHECK(sigismember(&old, SIGUSR1) == 0);
    CHECK(is_blocked(SIGUSR1) && is_blocked(SIGUSR2));
    CHECK(!is_pending(SIGUSR1));
    raise(SIGUSR1);
    raise(SIGUSR2);
    CHECK_IS(count, 0);
    CHECK(is_pending(SIGUSR1) && is_pending(SIGUSR2) && !is_pending(SIGTERM));
    // One of the signals has arrived when `sigprocmask` returns.
    CHECK_IS(sigprocmask(SIG_UNBLOCK, &one, NULL), 0);
    CHECK_IS(count, 1);
    CHECK_IS(heard, SIGUSR1);
    CHECK(!is_pending(SIGUSR1) && is_pending(SIGUSR2));
    CHECK_IS(sigprocmask(SIG_SETMASK, &empty, &old), 0);
    CHECK(sigismember(&old, SIGUSR2) == 1 && sigismember(&old, SIGUSR1) == 0);
    CHECK_IS(count, 2);
    CHECK_IS(heard, SIGUSR2);
    CHECK_ERRNO(sigprocmask(99, &set, NULL), EINVAL);

    // Nobody can block these two, and trying it is no error.
    set = set_of(SIGKILL, SIGSTOP);
    CHECK_IS(sigprocmask(SIG_BLOCK, &set, NULL), 0);
    CHECK(!is_blocked(SIGKILL) && !is_blocked(SIGSTOP));

    // Ignoring a signal also throws away one that waits.
    CHECK_IS(sigprocmask(SIG_BLOCK, &one, NULL), 0);
    raise(SIGUSR1);
    CHECK(is_pending(SIGUSR1));
    signal(SIGUSR1, SIG_IGN);
    CHECK(!is_pending(SIGUSR1));
    signal(SIGUSR1, hear);
    forget();
    CHECK_IS(sigprocmask(SIG_UNBLOCK, &one, NULL), 0);
    CHECK_IS(count, 0);
}

static void what_happens_without_a_handler(void) {
    static const int ends[] = {SIGHUP, SIGINT, SIGQUIT, SIGUSR1, SIGUSR2, SIGPIPE, SIGALRM, SIGTERM,
                               SIGVTALRM, SIGPROF, SIGXCPU, SIGXFSZ, SIGSYS, SIGPOLL, SIGTRAP, SIGBUS};
    static const int nothing[] = {SIGCHLD, SIGURG, SIGCONT, SIGWINCH};
    for (size_t i = 0; i < sizeof ends / sizeof *ends; i++) {
        pid_t pid = child();
        if (pid == 0) {
            raise(ends[i]);
            _exit(1);
        }
        CHECK_IS(end_of(pid), KILLED(ends[i]));
    }
    pid_t pid = child();
    if (pid == 0) {
        for (size_t i = 0; i < sizeof nothing / sizeof *nothing; i++) raise(nothing[i]);
        for (size_t i = 0; i < sizeof ends / sizeof *ends; i++) {
            signal(ends[i], SIG_IGN);
            raise(ends[i]);
        }
        _exit(0);
    }
    CHECK_IS(end_of(pid), 0);
}

static void waiting_for_one(void) {
    sigset_t set = set_of(SIGUSR1, 0), old, both = set_of(SIGUSR1, SIGUSR2);
    on_signal(SIGUSR1, hear, 0);
    CHECK_IS(sigprocmask(SIG_BLOCK, &set, &old), 0);
    pid_t parent = getpid(), pid = child();
    if (pid == 0) {
        rest(40);
        _exit(kill(parent, SIGUSR1) == 0 ? 0 : 1);
    }
    CHECK_ERRNO(sigsuspend(&old), EINTR);
    CHECK_IS(heard, SIGUSR1);
    CHECK(is_blocked(SIGUSR1));
    CHECK_IS(end_of(pid), 0);
    // One that waits already ends `sigsuspend` at once.
    forget();
    raise(SIGUSR1);
    CHECK_ERRNO(sigsuspend(&old), EINTR);
    CHECK_IS(count, 1);

    // `pause` returns after a handler.
    CHECK_IS(sigprocmask(SIG_SETMASK, &old, NULL), 0);
    on_signal(SIGALRM, hear, SA_RESTART);
    struct itimerval soon = {{0, 0}, {0, 50000}};
    CHECK_IS(setitimer(ITIMER_REAL, &soon, NULL), 0);
    CHECK_ERRNO(pause(), EINTR);
    CHECK_IS(heard, SIGALRM);

    // These take the signal themselves, and no handler runs.
    int got = 0;
    CHECK_IS(sigprocmask(SIG_BLOCK, &both, NULL), 0);
    forget();
    raise(SIGUSR2);
    CHECK_IS(sigwait(&both, &got), 0);
    CHECK_IS(got, SIGUSR2);
    CHECK(!is_pending(SIGUSR2));
    siginfo_t about;
    memset(&about, 0, sizeof about);
    raise(SIGUSR1);
    CHECK_IS(sigwaitinfo(&both, &about), SIGUSR1);
    CHECK_IS(about.si_signo, SIGUSR1);
    struct timespec short_time = {0, 50000000}, none = {0, 0};
    double before = now();
    CHECK_ERRNO(sigtimedwait(&both, &about, &short_time), EAGAIN);
    CHECK_TIME(now() - before, 0.049, 1.0);
    CHECK_ERRNO(sigtimedwait(&both, NULL, &none), EAGAIN);
    raise(SIGUSR1);
    CHECK_IS(sigtimedwait(&both, NULL, &none), SIGUSR1);
    pid = child();
    if (pid == 0) {
        rest(40);
        _exit(kill(parent, SIGUSR2) == 0 ? 0 : 1);
    }
    short_time.tv_sec = 3;
    CHECK_IS(sigtimedwait(&both, &about, &short_time), SIGUSR2);
    CHECK_IS(end_of(pid), 0);
    CHECK_IS(count, 0);
    // Another signal runs its handler meanwhile. Whether that ends the wait is open in POSIX.
    short_time = (struct timespec){0, 150000000};
    CHECK_IS(setitimer(ITIMER_REAL, &soon, NULL), 0);
    CHECK(sigtimedwait(&both, NULL, &short_time) == -1 && (errno == EINTR || errno == EAGAIN));
    CHECK_IS(heard, SIGALRM);
}

// Sends itself SIGALRM soon, once.
static void soon(int milliseconds) {
    struct itimerval timer = {{0, 0}, {milliseconds / 1000, milliseconds % 1000 * 1000}};
    setitimer(ITIMER_REAL, &timer, NULL);
}

static void interrupted_calls(void) {
    int ends[2];
    char byte;
    static char many[200000];
    CHECK_IS(pipe(ends), 0);
    on_signal(SIGALRM, hear, 0);
    soon(40);
    CHECK_ERRNO(read(ends[0], &byte, 1), EINTR);
    CHECK_IS(count, 1);

    // Something was written already, so that number is the answer, and no error.
    soon(60);
    ssize_t part = write(ends[1], many, sizeof many);
    CHECK(part > 0 && part < (ssize_t)sizeof many);
    CHECK_IS(count, 2);
    soon(40);
    CHECK_ERRNO(write(ends[1], many, 4096), EINTR);
    // `read` of a pipe with something in it does not wait, so nothing interrupts it.
    CHECK_IS(read(ends[0], &byte, 1), 1);

    pid_t pid = child();
    if (pid == 0) {
        rest(150);
        _exit(3);
    }
    int status;
    soon(40);
    CHECK_ERRNO(waitpid(pid, &status, 0), EINTR);
    CHECK_IS(end_of(pid), 3);

    struct timespec t = {2, 0}, left = {9, 9};
    soon(100);
    CHECK_ERRNO(nanosleep(&t, &left), EINTR);
    double remains = (double)left.tv_sec + (double)left.tv_nsec / 1e9;
    CHECK_TIME(remains, 1.0, 1.95);
    soon(40);
    CHECK_IS(clock_nanosleep(CLOCK_MONOTONIC, 0, &t, &left), EINTR);
    soon(40);
    unsigned unslept = sleep(3);
    CHECK(unslept == 2 || unslept == 3);
}

static void restarted_calls(void) {
    int ends[2];
    char byte = 0;
    CHECK_IS(pipe(ends), 0);
    on_signal(SIGALRM, hear, SA_RESTART);
    pid_t pid = child();
    if (pid == 0) {
        rest(120);
        if (write(ends[1], "r", 1) != 1) _exit(1);
        rest(100);
        _exit(4);
    }
    soon(40);
    CHECK_IS(read(ends[0], &byte, 1), 1);
    CHECK_IS(byte, 'r');
    CHECK_IS(count, 1);
    int status = 0;
    soon(40);
    CHECK_IS(waitpid(pid, &status, 0), pid);
    CHECK_IS(WEXITSTATUS(status), 4);
    CHECK_IS(count, 2);

    // A `write` that has written nothing yet begins again. One that has written a part returns
    // how much that was, also with SA_RESTART.
    static char many[150000];
    pid = child();
    if (pid == 0) {
        size_t all = 0;
        ssize_t n;
        close(ends[1]);
        rest(200);
        while ((n = read(ends[0], many, sizeof many)) > 0) all += (size_t)n;
        _exit(all == 100000 ? 0 : 1);
    }
    soon(60);
    ssize_t part = write(ends[1], many, 100000);
    CHECK(part > 0 && part <= 100000);
    CHECK_IS(count, 3);
    soon(60);
    CHECK_IS(write(ends[1], many, 100000 - (size_t)part), 100000 - part);
    close(ends[1]);
    CHECK_IS(end_of(pid), 0);
    // A signal that is ignored interrupts nothing.
    signal(SIGALRM, SIG_IGN);
    struct timespec t = {0, 80000000};
    soon(20);
    double before = now();
    CHECK_IS(nanosleep(&t, NULL), 0);
    CHECK_TIME(now() - before, 0.079, 2.0);
}

static void alarms(void) {
    struct itimerval timer, got;
    on_signal(SIGALRM, hear, 0);
    alarm(0);  // That of `run`, which has another one for this case.
    CHECK_IS(alarm(100), 0);
    // It counts whole seconds, and never says 0 for one that is still to come.
    CHECK(alarm(50) >= 99);
    CHECK_IS(getitimer(ITIMER_REAL, &got), 0);
    CHECK(got.it_value.tv_sec >= 48 && got.it_value.tv_sec <= 50);
    CHECK_IS(got.it_interval.tv_sec + got.it_interval.tv_usec, 0);
    // A child has no alarm. `child()` sets one, so this uses `fork` itself.
    fflush(stdout);
    pid_t pid = fork();
    if (pid == 0) _exit((int)alarm(0));
    CHECK_IS(end_of(pid), 0);
    CHECK(alarm(0) >= 48);
    CHECK_IS(alarm(0), 0);
    CHECK_IS(getitimer(ITIMER_REAL, &got), 0);
    CHECK_IS(got.it_value.tv_sec + got.it_value.tv_usec, 0);

    double before = now();
    alarm(1);
    pause();
    CHECK_TIME(now() - before, 0.95, 3.0);
    CHECK_IS(count, 1);

    // Again and again, every 20 ms.
    forget();
    timer = (struct itimerval){{0, 20000}, {0, 20000}};
    CHECK_IS(setitimer(ITIMER_REAL, &timer, NULL), 0);
    before = now();
    while (count < 5 && now() - before < 3) pause();
    CHECK_TIME(now() - before, 0.095, 2.9);
    memset(&timer, 0, sizeof timer);
    CHECK_IS(setitimer(ITIMER_REAL, &timer, &got), 0);
    CHECK_IS(got.it_interval.tv_usec, 20000);
    int before_rest = count;
    rest(50);
    CHECK_IS(count, before_rest);
}

static sigjmp_buf target;
static jmp_buf plain_target;

static void jump_away(int signal) {
    hear(signal);
    siglongjmp(target, 5);
}

static void jump_plain(int signal) {
    hear(signal);
    longjmp(plain_target, 6);
}

static void jumps(void) {
    volatile int times = 0;
    on_signal(SIGUSR1, jump_away, 0);
    // With 1, the jump restores the blocked signals. So it works several times.
    int way = sigsetjmp(target, 1);
    if (way == 0 || times < 3) {
        times++;
        raise(SIGUSR1);
        CHECK(!"raise must not return");
    }
    CHECK_IS(way, 5);
    CHECK_IS(count, 3);
    CHECK(!is_blocked(SIGUSR1));

    // With 0, the signal stays blocked, as in the handler.
    if (sigsetjmp(target, 0) == 0) raise(SIGUSR1);
    CHECK_IS(count, 4);
    CHECK(is_blocked(SIGUSR1));
    sigset_t none = set_of(0, 0);
    sigprocmask(SIG_SETMASK, &none, NULL);

    // Out of a call that waits.
    int ends[2];
    char byte;
    CHECK_IS(pipe(ends), 0);
    on_signal(SIGALRM, jump_plain, 0);
    if (setjmp(plain_target) == 0) {
        soon(40);
        (void)!read(ends[0], &byte, 1);
        CHECK(!"read must not return");
    }
    CHECK_IS(heard, SIGALRM);
    sigprocmask(SIG_SETMASK, &none, NULL);
    // The program still works, also its descriptors and `malloc`.
    CHECK_IS(write(ends[1], "x", 1), 1);
    CHECK_IS(read(ends[0], &byte, 1), 1);
    void *memory = malloc(100000);
    CHECK(memory != NULL);
    free(memory);
}

static char other_stack[65536];
static volatile sig_atomic_t was_there, said_so, change_failed;

static void where_am_i(int signal) {
    char here;
    stack_t now_used, other = {other_stack, SS_DISABLE, 0};
    hear(signal);
    uintptr_t address = (uintptr_t)&here;
    was_there = address >= (uintptr_t)other_stack && address < (uintptr_t)other_stack + sizeof other_stack;
    said_so = sigaltstack(NULL, &now_used) == 0 && (now_used.ss_flags & SS_ONSTACK) != 0;
    change_failed = sigaltstack(&other, NULL) == -1 && errno == EPERM;
}

static void another_stack(void) {
    stack_t stack = {.ss_sp = other_stack, .ss_size = sizeof other_stack}, old;
    CHECK_IS(sigaltstack(NULL, &old), 0);
    CHECK_IS(old.ss_flags, SS_DISABLE);
    CHECK_IS(sigaltstack(&stack, NULL), 0);
    CHECK_IS(sigaltstack(NULL, &old), 0);
    CHECK(old.ss_sp == other_stack && old.ss_size == sizeof other_stack && old.ss_flags == 0);
    on_signal(SIGUSR1, where_am_i, SA_ONSTACK);
    raise(SIGUSR1);
    CHECK(was_there && said_so && change_failed);
    // Only for handlers that ask for it.
    on_signal(SIGUSR1, where_am_i, 0);
    raise(SIGUSR1);
    CHECK(!was_there && !said_so);
    CHECK_IS(sigaltstack(&stack, NULL), 0);
    on_signal(SIGUSR1, jump_away, SA_ONSTACK);
    if (sigsetjmp(target, 1) == 0) raise(SIGUSR1);
    CHECK_IS(sigaltstack(NULL, &old), 0);
    CHECK_IS(old.ss_flags, 0);
    stack.ss_size = 16;
    CHECK_ERRNO(sigaltstack(&stack, NULL), ENOMEM);
    stack.ss_size = sizeof other_stack;
    stack.ss_flags = 0x1234;
    CHECK_ERRNO(sigaltstack(&stack, NULL), EINVAL);
    stack.ss_flags = SS_DISABLE;
    CHECK_IS(sigaltstack(&stack, NULL), 0);
    CHECK_IS(sigaltstack(NULL, &old), 0);
    CHECK_IS(old.ss_flags, SS_DISABLE);
}

static void ended_children(void) {
    struct sigaction action;
    memset(&action, 0, sizeof action);
    action.sa_sigaction = hear_more;
    action.sa_flags = SA_SIGINFO | SA_NOCLDSTOP;
    sigemptyset(&action.sa_mask);
    CHECK_IS(sigaction(SIGCHLD, &action, NULL), 0);
    sigset_t set = set_of(SIGCHLD, 0), old;
    sigprocmask(SIG_BLOCK, &set, &old);
    pid_t pid = child();
    if (pid == 0) _exit(12);
    while (count == 0) sigsuspend(&old);
    CHECK_IS(last.si_signo, SIGCHLD);
    CHECK_IS(last.si_pid, pid);
    CHECK_IS(last.si_code, CLD_EXITED);
    CHECK_IS(last.si_status, 12);
    CHECK_IS(end_of(pid), 12);
    forget();
    pid = child();
    if (pid == 0) pause();
    kill(pid, SIGKILL);
    while (count == 0) sigsuspend(&old);
    CHECK(last.si_pid == pid && last.si_code == CLD_KILLED && last.si_status == SIGKILL);
    CHECK_IS(end_of(pid), KILLED(SIGKILL));
}

static void across_fork(void) {
    sigset_t set = set_of(SIGUSR1, 0);
    on_signal(SIGUSR1, hear, 0);
    signal(SIGUSR2, SIG_IGN);
    sigprocmask(SIG_BLOCK, &set, NULL);
    raise(SIGUSR1);
    pid_t pid = child();
    if (pid == 0) {
        // The settings are the same, but signals that wait are only for the parent.
        struct sigaction one, two;
        sigaction(SIGUSR1, NULL, &one);
        sigaction(SIGUSR2, NULL, &two);
        int right = one.sa_handler == hear && two.sa_handler == SIG_IGN && is_blocked(SIGUSR1) &&
                    !is_pending(SIGUSR1);
        raise(SIGUSR1);
        sigprocmask(SIG_UNBLOCK, &set, NULL);
        _exit(right && count == 1 ? 0 : 1);
    }
    CHECK_IS(end_of(pid), 0);
    CHECK(is_pending(SIGUSR1));
    CHECK_IS(count, 0);
}

// A signal for a group reaches all its programs, and the sender only if it is in it.
static void groups(void) {
    pid_t pids[3];
    int ready[2];
    char byte;
    CHECK_IS(pipe(ready), 0);
    for (int i = 0; i < 3; i++) {
        pids[i] = child();
        if (pids[i] == 0) {
            sigset_t set = set_of(SIGUSR1, 0), old;
            sigprocmask(SIG_BLOCK, &set, &old);
            on_signal(SIGUSR1, hear, 0);
            if (write(ready[1], "r", 1) != 1) _exit(1);
            sigsuspend(&old);
            _exit(count == 1 ? 20 + i : 1);
        }
        setpgid(pids[i], pids[0]);
    }
    for (int i = 0; i < 3; i++) CHECK_IS(read(ready[0], &byte, 1), 1);
    on_signal(SIGUSR1, hear, 0);
    CHECK_IS(kill(-pids[0], 0), 0);
    CHECK_IS(killpg(pids[0], SIGUSR1), 0);
    for (int i = 0; i < 3; i++) CHECK_IS(end_of(pids[i]), 20 + i);
    CHECK_IS(count, 0);
    CHECK_IS(setpgid(0, 0), 0);
    pid_t pid = child();
    if (pid == 0) {
        while (count == 0) rest(5);
        _exit(21);
    }
    rest(50);
    CHECK_IS(kill(0, SIGUSR1), 0);
    CHECK_IS(count, 1);
    CHECK_IS(end_of(pid), 21);
}

// The signals that have no fixed meaning.
static void free_signals(void) {
    CHECK(SIGRTMAX - SIGRTMIN >= 7);
    on_signal(SIGRTMIN, hear, 0);
    on_signal(SIGRTMAX, hear, 0);
    raise(SIGRTMIN);
    CHECK_IS(heard, SIGRTMIN);
    raise(SIGRTMAX);
    CHECK_IS(heard, SIGRTMAX);
    pid_t pid = child();
    if (pid == 0) {
        signal(SIGRTMIN + 1, SIG_DFL);
        raise(SIGRTMIN + 1);
        _exit(1);
    }
    CHECK_IS(end_of(pid), KILLED(SIGRTMIN + 1));
    // Several that wait come in the order of their numbers, says POSIX.
    sigset_t set = set_of(SIGRTMIN, SIGRTMAX);
    sigprocmask(SIG_BLOCK, &set, NULL);
    raise(SIGRTMAX);
    raise(SIGRTMIN);
    int got = 0;
    CHECK_IS(sigwait(&set, &got), 0);
    CHECK_IS(got, SIGRTMIN);
    CHECK_IS(sigwait(&set, &got), 0);
    CHECK_IS(got, SIGRTMAX);
}

// A handler while the program uses `malloc`, `printf` and files. Nothing may get lost or stuck.
static void in_the_middle(void) {
    int wrong = 0;
    struct itimerval often = {{0, 2000}, {0, 2000}}, never = {{0, 0}, {0, 0}};
    on_signal(SIGALRM, hear, SA_RESTART);
    CHECK_IS(setitimer(ITIMER_REAL, &often, NULL), 0);
    double before = now();
    while (now() - before < 0.3) {
        char text[32];
        int ends[2];
        char *memory = malloc(5000);
        wrong += memory == NULL || pipe(ends) != 0;
        memset(memory, 'm', 5000);
        wrong += write(ends[1], memory, 5000) != 5000;
        wrong += read(ends[0], memory, 32) != 32 || memory[31] != 'm';
        wrong += snprintf(text, sizeof text, "%d", 12345) != 5;
        wrong += close(ends[0]) != 0 || close(ends[1]) != 0;
        free(memory);
    }
    CHECK_IS(setitimer(ITIMER_REAL, &never, NULL), 0);
    CHECK_IS(wrong, 0);
    CHECK(count >= 5);
}

static void names(void) {
#ifdef LIBRARY_OF_HYLE
    char text[SIG2STR_MAX];
    int number = 0;
    CHECK_IS(sig2str(SIGINT, text), 0);
    CHECK(strcmp(text, "INT") == 0);
    CHECK_IS(str2sig("TERM", &number), 0);
    CHECK_IS(number, SIGTERM);
    CHECK_IS(str2sig("15", &number), 0);
    CHECK_IS(number, 15);
    CHECK_IS(sig2str(SIGRTMIN, text), 0);
    CHECK(strcmp(text, "RTMIN") == 0);
    CHECK_IS(sig2str(SIGRTMAX, text), 0);
    CHECK(strcmp(text, "RTMAX") == 0);
    CHECK_IS(sig2str(SIGRTMIN + 1, text), 0);
    CHECK_IS(str2sig(text, &number), 0);
    CHECK_IS(number, SIGRTMIN + 1);
    CHECK_IS(sig2str(1000, text), -1);
    CHECK_IS(str2sig("SIGINT", &number), -1);
    CHECK_IS(str2sig("NOTHING", &number), -1);
#else
    skipped("sig2str, str2sig", "this library lacks them");
#endif
}

int main(int argc, char **argv) {
    START("signals");
    RUN(a_handler);
    RUN(wrong_numbers);
    RUN(the_set_of_a_handler);
    RUN(blocking);
    RUN(what_happens_without_a_handler);
    RUN(waiting_for_one);
    RUN(interrupted_calls);
    RUN(restarted_calls);
    RUN(alarms);
    RUN(jumps);
    RUN(another_stack);
    RUN(ended_children);
    RUN(across_fork);
    RUN(groups);
    RUN(free_signals);
    RUN(in_the_middle);
    RUN(names);
    return END();
}
