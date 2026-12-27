// `poll`, `ppoll`, `select` and `pselect`: what is ready, waiting, timeouts, and signals.

#include "check.h"
#include <poll.h>
#include <sys/select.h>
#include <sys/time.h>

static volatile sig_atomic_t heard;

static void hear(int signal) { heard = signal; }

static void what_is_ready(void) {
    int ends[2];
    char byte;
    CHECK_IS(pipe(ends), 0);
    struct pollfd p[2] = {{ends[0], POLLIN, 0}, {ends[1], POLLOUT, 0}};
    CHECK_IS(poll(p, 1, 0), 0);
    CHECK_IS(p[0].revents, 0);
    CHECK_IS(poll(p, 2, 0), 1);
    CHECK_IS(p[0].revents, 0);
    CHECK_IS(p[1].revents, POLLOUT);
    CHECK_IS(write(ends[1], "x", 1), 1);
    CHECK_IS(poll(p, 2, -1), 2);
    CHECK_IS(p[0].revents, POLLIN);
    // Nothing is taken away by asking.
    CHECK_IS(poll(p, 1, 1000), 1);
    CHECK_IS(read(ends[0], &byte, 1), 1);
    CHECK_IS(poll(p, 1, 0), 0);

    // A negative number is left out, a closed one is an error of its own.
    p[1].fd = -1;
    p[1].revents = 99;
    CHECK_IS(poll(p, 2, 0), 0);
    CHECK_IS(p[1].revents, 0);
    p[1].fd = 200;
    CHECK_IS(poll(p, 2, -1), 1);
    CHECK_IS(p[1].revents, POLLNVAL);

    // Files are always ready, also at their end.
    int file = open("/dev/null", O_RDWR);
    p[1] = (struct pollfd){file, POLLIN | POLLOUT, 0};
    CHECK_IS(poll(p, 2, -1), 1);
    CHECK_IS(p[1].revents, POLLIN | POLLOUT);
    p[1] = (struct pollfd){file, POLLIN | POLLRDNORM | POLLOUT | POLLWRNORM, 0};
    CHECK_IS(poll(p, 2, -1), 1);
    CHECK_IS(p[1].revents, POLLIN | POLLRDNORM | POLLOUT | POLLWRNORM);
    int real = open(self, O_RDONLY);
    p[1] = (struct pollfd){real, POLLIN, 0};
    CHECK_IS(poll(p, 2, -1), 1);
    CHECK_IS(p[1].revents, POLLIN);
}

static void the_end(void) {
    int ends[2];
    CHECK_IS(pipe(ends), 0);
    CHECK_IS(write(ends[1], "x", 1), 1);
    close(ends[1]);
    struct pollfd p = {ends[0], POLLIN, 0};
    CHECK_IS(poll(&p, 1, -1), 1);
    CHECK(p.revents & POLLIN);
    char byte;
    CHECK_IS(read(ends[0], &byte, 1), 1);
    // At the end, POLLHUP comes also if nobody has asked for it.
    p.events = 0;
    CHECK_IS(poll(&p, 1, -1), 1);
    CHECK(p.revents & POLLHUP);
    close(ends[0]);

    // Without a reader, the writing end reports something, so that nobody waits for ever.
    CHECK_IS(pipe(ends), 0);
    close(ends[0]);
    p = (struct pollfd){ends[1], POLLOUT, 0};
    CHECK_IS(poll(&p, 1, 1000), 1);
    CHECK(p.revents != 0);
}

static void a_full_pipe(void) {
    static char bytes[4096];
    int ends[2];
    CHECK_IS(pipe2(ends, O_NONBLOCK), 0);
    while (write(ends[1], bytes, sizeof bytes) > 0) {}
    struct pollfd p = {ends[1], POLLOUT, 0};
    CHECK_IS(poll(&p, 1, 0), 0);
    pid_t pid = child();
    if (pid == 0) {
        rest(50);
        ssize_t n, all = 0;
        while ((n = read(ends[0], bytes, sizeof bytes)) > 0) all += n;
        _exit(all >= 4096 ? 0 : 1);
    }
    CHECK_IS(poll(&p, 1, 3000), 1);
    CHECK_IS(p.revents, POLLOUT);
    CHECK(write(ends[1], bytes, sizeof bytes) > 0);
    CHECK_IS(end_of(pid), 0);
}

static void timeouts(void) {
    int ends[2];
    CHECK_IS(pipe(ends), 0);
    struct pollfd p = {ends[0], POLLIN, 0};
    double before = now();
    CHECK_IS(poll(&p, 1, 80), 0);
    CHECK_TIME(now() - before, 0.079, 1.0);
    before = now();
    CHECK_IS(poll(NULL, 0, 30), 0);
    CHECK_TIME(now() - before, 0.029, 1.0);
    before = now();
    struct timespec t = {0, 30000000};
    CHECK_IS(ppoll(&p, 1, &t, NULL), 0);
    CHECK_TIME(now() - before, 0.029, 1.0);
    before = now();
    struct timeval v = {0, 30000};
    CHECK_IS(select(0, NULL, NULL, NULL, &v), 0);
    CHECK_TIME(now() - before, 0.029, 1.0);
    before = now();
    CHECK_IS(pselect(0, NULL, NULL, NULL, &t, NULL), 0);
    CHECK_TIME(now() - before, 0.029, 1.0);
    // `pselect` must not change its timeout.
    CHECK_IS(t.tv_nsec, 30000000);
}

static void waiting(void) {
    int a[2], b[2];
    CHECK_IS(pipe(a), 0);
    CHECK_IS(pipe(b), 0);
    pid_t pid = child();
    if (pid == 0) {
        rest(60);
        if (write(b[1], "x", 1) != 1) _exit(1);
        rest(60);
        _exit(write(a[1], "y", 1) == 1 ? 0 : 1);
    }
    struct pollfd p[2] = {{a[0], POLLIN, 0}, {b[0], POLLIN, 0}};
    double before = now();
    CHECK_IS(poll(p, 2, -1), 1);
    CHECK_TIME(now() - before, 0.05, 3.0);
    CHECK(p[0].revents == 0 && p[1].revents == POLLIN);
    fd_set set;
    FD_ZERO(&set);
    FD_SET(a[0], &set);
    CHECK_IS(select(a[0] + 1, &set, NULL, NULL, NULL), 1);
    CHECK(FD_ISSET(a[0], &set));
    CHECK_IS(end_of(pid), 0);
}

static void with_select(void) {
    int ends[2], other[2];
    fd_set in, out, wrong;
    struct timeval none = {0, 0};
    CHECK_IS(pipe(ends), 0);
    CHECK_IS(pipe(other), 0);
    CHECK_IS(write(ends[1], "x", 1), 1);
    FD_ZERO(&in);
    FD_ZERO(&out);
    FD_ZERO(&wrong);
    FD_SET(ends[0], &in);
    FD_SET(other[0], &in);
    FD_SET(ends[1], &out);
    FD_SET(ends[0], &wrong);
    CHECK_IS(select(other[1] + 1, &in, &out, &wrong, NULL), 2);
    CHECK(FD_ISSET(ends[0], &in) && !FD_ISSET(other[0], &in));
    CHECK(FD_ISSET(ends[1], &out) && !FD_ISSET(ends[0], &wrong));
    // What lies at or above the first argument does not count.
    FD_ZERO(&in);
    FD_SET(ends[0], &in);
    CHECK_IS(select(ends[0], &in, NULL, NULL, &none), 0);
    // After a timeout, the sets are empty.
    FD_ZERO(&in);
    FD_SET(other[0], &in);
    CHECK_IS(select(other[0] + 1, &in, NULL, NULL, &none), 0);
    CHECK(!FD_ISSET(other[0], &in));
    // The end counts as ready.
    close(other[1]);
    FD_SET(other[0], &in);
    CHECK_IS(select(other[0] + 1, &in, NULL, NULL, NULL), 1);
    close(other[0]);
    FD_ZERO(&in);
    FD_SET(other[0], &in);
    CHECK_ERRNO(select(other[0] + 1, &in, NULL, NULL, &none), EBADF);
    CHECK_ERRNO(select(-1, NULL, NULL, NULL, &none), EINVAL);
    none.tv_sec = -1;
    CHECK_ERRNO(select(0, NULL, NULL, NULL, &none), EINVAL);
}

static void with_signals(void) {
    int ends[2];
    sigset_t blocked, old, after;
    CHECK_IS(pipe(ends), 0);
    CHECK_IS(on_signal(SIGALRM, hear, 0), 0);
    struct pollfd p = {ends[0], POLLIN, 0};
    struct itimerval soon = {{0, 0}, {0, 40000}};
    CHECK_IS(setitimer(ITIMER_REAL, &soon, NULL), 0);
    CHECK_ERRNO(poll(&p, 1, 3000), EINTR);
    CHECK_IS(heard, SIGALRM);
    heard = 0;
    CHECK_IS(setitimer(ITIMER_REAL, &soon, NULL), 0);
    fd_set set;
    FD_ZERO(&set);
    FD_SET(ends[0], &set);
    CHECK_ERRNO(select(ends[0] + 1, &set, NULL, NULL, NULL), EINTR);
    CHECK_IS(heard, SIGALRM);

    // A blocked signal that waits already gets through with the set of `pselect` and `ppoll`.
    CHECK_IS(on_signal(SIGUSR1, hear, 0), 0);
    sigemptyset(&blocked);
    sigaddset(&blocked, SIGUSR1);
    CHECK_IS(sigprocmask(SIG_BLOCK, &blocked, &old), 0);
    heard = 0;
    raise(SIGUSR1);
    struct timespec t = {3, 0};
    CHECK_IS(poll(&p, 1, 20), 0);
    CHECK_IS(heard, 0);
    CHECK_ERRNO(pselect(0, NULL, NULL, NULL, &t, &old), EINTR);
    CHECK_IS(heard, SIGUSR1);
    CHECK_IS(sigprocmask(SIG_BLOCK, NULL, &after), 0);
    CHECK(sigismember(&after, SIGUSR1) == 1);
    heard = 0;
    raise(SIGUSR1);
    CHECK_ERRNO(ppoll(&p, 1, &t, &old), EINTR);
    CHECK_IS(heard, SIGUSR1);
    CHECK_IS(sigprocmask(SIG_BLOCK, NULL, &after), 0);
    CHECK(sigismember(&after, SIGUSR1) == 1);
}

static void many_at_once(void) {
    enum { PIPES = 25 };
    int ends[PIPES][2], right = 0;
    struct pollfd p[PIPES];
    for (int i = 0; i < PIPES; i++) {
        right += pipe(ends[i]) == 0;
        p[i] = (struct pollfd){ends[i][0], POLLIN, 0};
    }
    CHECK_IS(right, PIPES);
    CHECK_IS(poll(p, PIPES, 0), 0);
    CHECK_IS(write(ends[3][1], "x", 1), 1);
    CHECK_IS(write(ends[24][1], "x", 1), 1);
    CHECK_IS(poll(p, PIPES, -1), 2);
    right = 0;
    for (int i = 0; i < PIPES; i++) right += p[i].revents == (i == 3 || i == 24 ? POLLIN : 0);
    CHECK_IS(right, PIPES);
}

int main(int argc, char **argv) {
    START("poll");
    RUN(what_is_ready);
    RUN(the_end);
    RUN(a_full_pipe);
    RUN(timeouts);
    RUN(waiting);
    RUN(with_select);
    RUN(with_signals);
    RUN(many_at_once);
    return END();
}
