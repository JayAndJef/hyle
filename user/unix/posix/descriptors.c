// Descriptors: `dup` and its relatives, `fcntl`, shared positions, and the limit.

#include "check.h"
#include <sys/ioctl.h>
#include <sys/resource.h>

static void the_lowest_number(void) {
    int a = open("/dev/null", O_RDONLY), b = open("/dev/null", O_RDONLY);
    NEED(a >= 0);
    CHECK_IS(b, a + 1);
    int c = dup(a);
    CHECK_IS(c, a + 2);
    CHECK_IS(close(a), 0);
    CHECK_IS(open("/dev/null", O_RDONLY), a);
    CHECK_IS(close(b), 0);
    CHECK_IS(dup(c), b);
    int ends[2];
    close(a);
    CHECK_IS(pipe(ends), 0);
    CHECK((ends[0] == a && ends[1] == c + 1) || (ends[1] == a && ends[0] == c + 1));
}

static void copies_share_the_position(void) {
    char text[8];
    CHECK_IS(make_file("a", "0123456789"), 0);
    int fd = open("a", O_RDWR);
    NEED(fd >= 0);
    int copy = dup(fd);
    CHECK_IS(read(fd, text, 3), 3);
    CHECK_IS(lseek(copy, 0, SEEK_CUR), 3);
    CHECK_IS(lseek(copy, 7, SEEK_SET), 7);
    CHECK_IS(read(fd, text, 1), 1);
    CHECK_IS(text[0], '7');
    // Closing one leaves the other.
    CHECK_IS(close(fd), 0);
    CHECK_IS(read(copy, text, 1), 1);
    CHECK_IS(text[0], '8');
    CHECK_IS(write(copy, "x", 1), 1);
    CHECK(file_is("a", "012345678x"));
    close(copy);
    CHECK_ERRNO(dup(copy), EBADF);
    CHECK_ERRNO(dup(-1), EBADF);
}

static void dup_to_a_number(void) {
    char text[8];
    CHECK_IS(make_file("a", "aaa"), 0);
    CHECK_IS(make_file("b", "bbb"), 0);
    int a = open("a", O_RDONLY | O_CLOEXEC), b = open("b", O_RDONLY);
    NEED(a >= 0 && b >= 0);
    CHECK_IS(dup2(a, b), b);
    CHECK_IS(read(b, text, 1), 1);
    CHECK_IS(text[0], 'a');
    // The new one stays open in a new program, and the old one keeps its flag.
    CHECK_IS(fcntl(b, F_GETFD), 0);
    CHECK_IS(fcntl(a, F_GETFD), FD_CLOEXEC);
    // Twice the same number changes nothing, also not this flag.
    CHECK_IS(dup2(a, a), a);
    CHECK_IS(fcntl(a, F_GETFD), FD_CLOEXEC);
    CHECK_IS(dup2(a, 200), 200);
    CHECK_IS(lseek(200, 0, SEEK_CUR), 1);
    CHECK_IS(close(200), 0);

    CHECK_ERRNO(dup2(-1, b), EBADF);
    CHECK_ERRNO(dup2(200, b), EBADF);
    CHECK_ERRNO(dup2(200, 200), EBADF);
    CHECK_ERRNO(dup2(a, -1), EBADF);
    CHECK_ERRNO(dup2(a, (int)sysconf(_SC_OPEN_MAX)), EBADF);
    // A `dup2` that fails has not closed anything.
    CHECK_IS(read(b, text, 1), 1);

    CHECK_IS(dup3(a, b, O_CLOEXEC), b);
    CHECK_IS(fcntl(b, F_GETFD), FD_CLOEXEC);
    CHECK_IS(dup3(a, b, 0), b);
    CHECK_IS(fcntl(b, F_GETFD), 0);
    CHECK_ERRNO(dup3(a, a, 0), EINVAL);
    CHECK_ERRNO(dup3(200, a, 0), EBADF);
}

// `dup2` closes what the number meant before. For the last end of a pipe, the other end sees that.
static void dup_closes_the_old_one(void) {
    int ends[2];
    char byte;
    CHECK_IS(pipe(ends), 0);
    int null = open("/dev/null", O_RDWR);
    CHECK_IS(dup2(null, ends[1]), ends[1]);
    CHECK_IS(read(ends[0], &byte, 1), 0);
}

static void with_fcntl(void) {
    CHECK_IS(make_file("a", "x"), 0);
    int fd = open("a", O_RDWR);
    NEED(fd >= 0);
    int copy = fcntl(fd, F_DUPFD, 100);
    CHECK_IS(copy, 100);
    CHECK_IS(fcntl(fd, F_DUPFD, 100), 101);
    CHECK_IS(fcntl(100, F_GETFD), 0);
    CHECK_IS(fcntl(fd, F_DUPFD_CLOEXEC, 100), 102);
    CHECK_IS(fcntl(102, F_GETFD), FD_CLOEXEC);
    CHECK_IS(fcntl(102, F_SETFD, 0), 0);
    CHECK_IS(fcntl(102, F_GETFD), 0);
    CHECK_IS(fcntl(102, F_SETFD, FD_CLOEXEC), 0);
    CHECK_IS(fcntl(102, F_GETFD), FD_CLOEXEC);
    CHECK_IS(fcntl(100, F_GETFD), 0);
    CHECK_ERRNO(fcntl(fd, F_DUPFD, -1), EINVAL);
    CHECK_ERRNO(fcntl(fd, F_DUPFD, (int)sysconf(_SC_OPEN_MAX)), EINVAL);
    CHECK_ERRNO(fcntl(150, F_DUPFD, 0), EBADF);
    CHECK_ERRNO(fcntl(150, F_GETFD), EBADF);
    CHECK_ERRNO(fcntl(150, F_SETFD, 0), EBADF);
    CHECK_ERRNO(fcntl(150, F_GETFL), EBADF);
    CHECK_ERRNO(fcntl(-1, F_SETFL, 0), EBADF);
    CHECK_ERRNO(fcntl(fd, 9999, 0), EINVAL);

    CHECK_IS(fcntl(fd, F_GETFL) & O_ACCMODE, O_RDWR);
    int in = open("a", O_RDONLY), out = open("a", O_WRONLY | O_APPEND);
    CHECK_IS(fcntl(in, F_GETFL) & (O_ACCMODE | O_APPEND | O_NONBLOCK), O_RDONLY);
    CHECK_IS(fcntl(out, F_GETFL) & (O_ACCMODE | O_APPEND | O_NONBLOCK), O_WRONLY | O_APPEND);
    // Flags that only matter for `open` are not remembered.
    int made = open("b", O_RDWR | O_CREAT | O_TRUNC | O_EXCL, 0644);
    CHECK_IS(fcntl(made, F_GETFL) & (O_CREAT | O_TRUNC | O_EXCL), 0);
    // F_SETFL ignores how the file is opened.
    CHECK_IS(fcntl(in, F_SETFL, O_RDWR), 0);
    CHECK_IS(fcntl(in, F_GETFL) & O_ACCMODE, O_RDONLY);
}

static void not_waiting(void) {
    char byte;
    int ends[2];
    CHECK_IS(pipe(ends), 0);
    int copy = dup(ends[0]);
    CHECK_IS(fcntl(ends[0], F_GETFL) & O_NONBLOCK, 0);
    CHECK_IS(fcntl(ends[0], F_SETFL, fcntl(ends[0], F_GETFL) | O_NONBLOCK), 0);
    CHECK(fcntl(ends[0], F_GETFL) & O_NONBLOCK);
    CHECK_ERRNO(read(ends[0], &byte, 1), EAGAIN);
    // Copies from `dup` share it. The other end is another stream.
    CHECK(fcntl(copy, F_GETFL) & O_NONBLOCK);
    CHECK_ERRNO(read(copy, &byte, 1), EAGAIN);
    CHECK_IS(fcntl(ends[1], F_GETFL) & O_NONBLOCK, 0);
    CHECK_IS(fcntl(copy, F_SETFL, 0), 0);
    CHECK_IS(fcntl(ends[0], F_GETFL) & O_NONBLOCK, 0);
    int file = open("/dev/null", O_RDONLY | O_NONBLOCK);
    CHECK(fcntl(file, F_GETFL) & O_NONBLOCK);
}

static void across_fork(void) {
    char text[8];
    CHECK_IS(make_file("a", "0123456789"), 0);
    int fd = open("a", O_RDWR);
    NEED(fd >= 0);
    CHECK_IS(read(fd, text, 2), 2);
    pid_t pid = child();
    if (pid == 0) {
        int right = read(fd, text, 3) == 3 && memcmp(text, "234", 3) == 0;
        // Closing in the child leaves the descriptor of the parent.
        close(fd);
        _exit(right ? 0 : 1);
    }
    CHECK_IS(end_of(pid), 0);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 5);
    CHECK_IS(read(fd, text, 1), 1);
    CHECK_IS(text[0], '5');

    // Three programs write in turns with one position, and overwrite nothing.
    CHECK_IS(ftruncate(fd, 0), 0);
    CHECK_IS(lseek(fd, 0, SEEK_SET), 0);
    CHECK_IS(write(fd, "p", 1), 1);
    for (int i = 0; i < 2; i++) {
        pid = child();
        if (pid == 0) _exit(write(fd, i ? "B" : "A", 1) == 1 ? 0 : 1);
        CHECK_IS(end_of(pid), 0);
    }
    CHECK_IS(write(fd, "q", 1), 1);
    CHECK(file_is("a", "pABq"));

    // A child that opens the file itself has a position of its own.
    pid = child();
    if (pid == 0) {
        int own = open("a", O_RDONLY);
        _exit(lseek(own, 2, SEEK_SET) == 2 ? 0 : 1);
    }
    CHECK_IS(end_of(pid), 0);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 4);
}

static void too_many(void) {
    // On Linux, the limit can be very high.
    struct rlimit limit;
    CHECK_IS(getrlimit(RLIMIT_NOFILE, &limit), 0);
    if (limit.rlim_cur > 256) {
        limit.rlim_cur = 256;
        CHECK_IS(setrlimit(RLIMIT_NOFILE, &limit), 0);
    }
    int most = (int)sysconf(_SC_OPEN_MAX), last = -1, fd, ends[2];
    CHECK_IS(most, 256);
    int first = open("/dev/null", O_RDWR);
    NEED(first >= 0);
    while ((fd = open("/dev/null", O_RDWR)) >= 0 && last < 1000) last = fd;
    int error = errno;
    CHECK_IS(error, EMFILE);
    CHECK_IS(last, most - 1);
    CHECK_ERRNO(dup(first), EMFILE);
    CHECK_ERRNO(fcntl(first, F_DUPFD, 0), EMFILE);
    CHECK_ERRNO(open("a", O_RDONLY | O_CREAT, 0644), EMFILE);
    CHECK_ERRNO(pipe(ends), EMFILE);
    CHECK_IS(dup2(first, last), last);
    // One free place is not enough for a pipe, and stays free.
    CHECK_IS(close(100), 0);
    CHECK_ERRNO(pipe(ends), EMFILE);
    CHECK_IS(dup(first), 100);
    int closed = 0;
    for (fd = first; fd < most; fd++) closed += close(fd) == 0;
    CHECK_IS(closed, most - first);
    CHECK_IS(open("/dev/null", O_RDWR), first);
}

static void requests_for_something_else(void) {
    int value = 0, ends[2];
    CHECK_IS(make_file("a", "x"), 0);
    int fd = open("a", O_RDWR);
    CHECK_ERRNO(ioctl(fd, TIOCGWINSZ, &value), ENOTTY);
    CHECK_ERRNO(ioctl(-1, TIOCGWINSZ, &value), EBADF);
    CHECK_IS(pipe(ends), 0);
    CHECK_ERRNO(ioctl(ends[0], TIOCGWINSZ, &value), ENOTTY);
}

int main(int argc, char **argv) {
    START("descriptors");
    enter_folder("/tmp");
    RUN_IN_FOLDER(the_lowest_number);
    RUN_IN_FOLDER(copies_share_the_position);
    RUN_IN_FOLDER(dup_to_a_number);
    RUN_IN_FOLDER(dup_closes_the_old_one);
    RUN_IN_FOLDER(with_fcntl);
    RUN_IN_FOLDER(not_waiting);
    RUN_IN_FOLDER(across_fork);
    RUN_IN_FOLDER(too_many);
    RUN_IN_FOLDER(requests_for_something_else);
    return END();
}
