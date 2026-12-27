// The terminal: its name, size and settings, reading without lines, and the group in front.
//
// Descriptor 0 has to be a terminal. Nobody should press a key meanwhile.

#include "check.h"
#include <poll.h>
#include <sys/ioctl.h>
#include <termios.h>

static struct termios usual;

static void names(void) {
    char name[256], *short_way;
    struct stat a, b;
    CHECK_IS(isatty(0), 1);
    short_way = ttyname(0);
    CHECK(short_way != NULL && short_way[0] == '/');
    CHECK_IS(ttyname_r(0, name, sizeof name), 0);
    CHECK(short_way != NULL && strcmp(name, short_way) == 0);
    if (hyle()) CHECK(strcmp(name, "/dev/tty") == 0);
    CHECK_IS(ttyname_r(0, name, 2), ERANGE);
    CHECK(strcmp(ctermid(NULL), "/dev/tty") == 0);
    CHECK_IS(fstat(0, &a), 0);
    CHECK(S_ISCHR(a.st_mode));
    CHECK_IS(stat(name[0] == '/' && short_way ? short_way : "/dev/tty", &b), 0);
    CHECK(a.st_rdev == b.st_rdev);
    int fd = open("/dev/tty", O_RDWR);
    CHECK(fd >= 0);
    CHECK_IS(isatty(fd), 1);
    CHECK_IS(write(fd, "", 0), 0);
    CHECK_ERRNO(lseek(fd, 0, SEEK_CUR), ESPIPE);
    close(fd);

    fd = open("/dev/null", O_RDWR);
    CHECK(isatty(fd) == 0 && errno == ENOTTY);
    CHECK_IS(isatty(200), 0);
    CHECK_IS(ttyname_r(fd, name, sizeof name), ENOTTY);
    CHECK(ttyname(200) == NULL);
}

static void the_size(void) {
    struct winsize size;
    CHECK_IS(ioctl(0, TIOCGWINSZ, &size), 0);
    if (hyle()) CHECK(size.ws_col >= 80 && size.ws_row >= 20);
#ifndef __GLIBC__
    struct winsize other;
    CHECK_IS(tcgetwinsize(0, &other), 0);
    CHECK(other.ws_col == size.ws_col && other.ws_row == size.ws_row);
    int fd = open("/dev/null", O_RDWR);
    CHECK_ERRNO(tcgetwinsize(fd, &other), ENOTTY);
#endif
}

static void settings(void) {
    struct termios one, two;
    signal(SIGTTOU, SIG_IGN);
    CHECK_IS(tcgetattr(0, &one), 0);
    CHECK(one.c_lflag & ICANON);
    CHECK(one.c_lflag & ECHO);
    CHECK(one.c_lflag & ISIG);
    CHECK_IS(one.c_cc[VINTR], 3);
    CHECK_IS(one.c_cc[VEOF], 4);
    two = one;
    two.c_lflag &= ~(tcflag_t)(ICANON | ECHO | ISIG);
    two.c_iflag &= ~(tcflag_t)ICRNL;
    two.c_cc[VMIN] = 3;
    two.c_cc[VTIME] = 7;
    CHECK_IS(tcsetattr(0, TCSAFLUSH, &two), 0);
    memset(&two, 0, sizeof two);
    CHECK_IS(tcgetattr(0, &two), 0);
    CHECK_IS(two.c_lflag & (ICANON | ECHO | ISIG), 0);
    CHECK_IS(two.c_iflag & ICRNL, 0);
    CHECK_IS(two.c_cc[VMIN], 3);
    CHECK_IS(two.c_cc[VTIME], 7);
    // The settings belong to the terminal, so another program sees them.
    pid_t pid = child();
    if (pid == 0) {
        int fd = open("/dev/tty", O_RDWR);
        _exit(tcgetattr(fd, &two) == 0 && !(two.c_lflag & ICANON) && two.c_cc[VMIN] == 3 ? 0 : 1);
    }
    CHECK_IS(end_of(pid), 0);
    CHECK_IS(tcsetattr(0, TCSADRAIN, &one), 0);
    CHECK_IS(tcgetattr(0, &two), 0);
    CHECK(two.c_lflag == one.c_lflag && two.c_iflag == one.c_iflag);
    CHECK_ERRNO(tcsetattr(0, 99, &one), EINVAL);

    CHECK_IS(cfsetospeed(&two, B9600), 0);
    CHECK_IS(cfsetispeed(&two, B9600), 0);
    CHECK_IS(cfgetospeed(&two), B9600);
    CHECK_IS(cfgetispeed(&two), B9600);

    int fd = open("/dev/null", O_RDWR), ends[2];
    CHECK_IS(pipe(ends), 0);
    CHECK_ERRNO(tcgetattr(fd, &two), ENOTTY);
    CHECK_ERRNO(tcgetattr(ends[0], &two), ENOTTY);
    CHECK_ERRNO(tcsetattr(ends[0], TCSANOW, &two), ENOTTY);
    CHECK_ERRNO(tcgetattr(200, &two), EBADF);
}

static void reading_without_lines(void) {
    struct termios t = usual;
    char text[8];
    signal(SIGTTOU, SIG_IGN);
    t.c_lflag &= ~(tcflag_t)(ICANON | ECHO);
    t.c_cc[VMIN] = 0;
    t.c_cc[VTIME] = 0;
    CHECK_IS(tcsetattr(0, TCSAFLUSH, &t), 0);
    double before = now();
    CHECK_IS(read(0, text, sizeof text), 0);
    CHECK_TIME(now() - before, 0, 0.05);
    // VTIME counts tenths of a second.
    t.c_cc[VTIME] = 2;
    CHECK_IS(tcsetattr(0, TCSANOW, &t), 0);
    before = now();
    CHECK_IS(read(0, text, sizeof text), 0);
    CHECK_TIME(now() - before, 0.18, 1.0);

    struct pollfd p = {0, POLLIN, 0};
    t.c_cc[VMIN] = 1;
    t.c_cc[VTIME] = 0;
    CHECK_IS(tcsetattr(0, TCSANOW, &t), 0);
    CHECK_IS(poll(&p, 1, 30), 0);
    p.events = POLLOUT;
    CHECK_IS(poll(&p, 1, 1000), 1);
    int fd = open("/dev/tty", O_RDWR | O_NONBLOCK);
    CHECK_ERRNO(read(fd, text, sizeof text), EAGAIN);
    CHECK_IS(tcsetattr(0, TCSAFLUSH, &usual), 0);
    CHECK_ERRNO(read(fd, text, sizeof text), EAGAIN);
}

static void nothing(int signal) { (void)signal; }

static void waiting_for_a_key(void) {
    char byte;
    on_signal(SIGALRM, nothing, 0);
    ualarm(50000, 0);
    CHECK_ERRNO(read(0, &byte, 1), EINTR);
}

static void other_requests(void) {
    int file = open("/dev/null", O_RDWR);
    CHECK_IS(tcdrain(0), 0);
    CHECK_IS(tcflush(0, TCIFLUSH), 0);
    CHECK_IS(tcflush(0, TCIOFLUSH), 0);
    CHECK_IS(tcflow(0, TCOON), 0);
    CHECK_IS(tcsendbreak(0, 0), 0);
    CHECK_ERRNO(tcflush(0, 99), EINVAL);
    CHECK_ERRNO(tcflow(0, 99), EINVAL);
    CHECK_ERRNO(tcdrain(file), ENOTTY);
    CHECK_ERRNO(tcflush(file, TCIFLUSH), ENOTTY);
    CHECK_ERRNO(tcflow(file, TCOON), ENOTTY);
    CHECK_ERRNO(tcsendbreak(file, 0), ENOTTY);
    CHECK_ERRNO(tcdrain(200), EBADF);
    CHECK_ERRNO(tcgetpgrp(file), ENOTTY);
    CHECK_ERRNO(tcsetpgrp(file, getpgrp()), ENOTTY);
    CHECK_ERRNO(tcgetsid(file), ENOTTY);
    CHECK_ERRNO(tcgetpgrp(200), EBADF);
}

static void the_group_in_front(void) {
    char byte;
    signal(SIGTTOU, SIG_IGN);
    CHECK_IS(tcgetsid(0), getsid(0));
    int fd = open("/dev/tty", O_RDWR);
    CHECK_IS(tcgetpgrp(fd), tcgetpgrp(0));
    close(fd);
    if (tcgetpgrp(0) != getpgrp()) {
        skipped("the group in front", "it belongs to another session");
        return;
    }
    CHECK_IS(tcsetpgrp(0, getpgrp()), 0);
    CHECK_ERRNO(tcsetpgrp(0, -1), EINVAL);
    // POSIX wants EPERM. Linux says ESRCH if there is no such group at all.
    CHECK(tcsetpgrp(0, 0x7ffffff0) == -1 && (errno == EPERM || (!hyle() && errno == ESRCH)));

    // A program that is not in front and ignores SIGTTIN gets EIO. In Hyle, every one does.
    int ends[2], ready[2];
    CHECK_IS(pipe(ends), 0);
    CHECK_IS(pipe(ready), 0);
    pid_t pid = child();
    if (pid == 0) {
        close(ends[1]);
        setpgid(0, 0);
        if (!hyle()) signal(SIGTTIN, SIG_IGN);
        int first = read(0, &byte, 1) == -1 && errno == EIO;
        int second = write(ready[1], "r", 1) == 1;
        (void)!read(ends[0], &byte, 1);
        // Now the parent has put this group in front.
        int third = tcgetpgrp(0) == getpgrp();
        struct termios t = usual;
        t.c_lflag &= ~(tcflag_t)(ICANON | ECHO);
        t.c_cc[VMIN] = t.c_cc[VTIME] = 0;
        int fourth = tcsetattr(0, TCSANOW, &t) == 0 && read(0, &byte, 1) == 0;
        tcsetattr(0, TCSANOW, &usual);
        _exit(first | second << 1 | third << 2 | fourth << 3);
    }
    close(ends[0]);
    CHECK_IS(read(ready[0], &byte, 1), 1);
    CHECK_IS(tcsetpgrp(0, pid), 0);
    CHECK_IS(tcgetpgrp(0), pid);
    if (!hyle()) signal(SIGTTIN, SIG_IGN);
    CHECK_ERRNO(read(0, &byte, 1), EIO);
    CHECK_IS(write(ends[1], "x", 1), 1);
    CHECK_IS(end_of(pid), 15);
    CHECK_IS(tcsetpgrp(0, getpgrp()), 0);
    CHECK_IS(tcgetpgrp(0), getpgrp());
}

int main(int argc, char **argv) {
    START("terminal");
    if (!isatty(0) || tcgetattr(0, &usual) == -1) {
        skipped("terminal", "descriptor 0 is none");
        return END();
    }
    pid_t front = tcgetpgrp(0);
    RUN(names);
    RUN(the_size);
    RUN(settings);
    RUN(reading_without_lines);
    RUN(waiting_for_a_key);
    RUN(other_requests);
    RUN(the_group_in_front);
    // Whatever has failed, the terminal is as it was.
    signal(SIGTTOU, SIG_IGN);
    if (front > 0) tcsetpgrp(0, front);
    tcsetattr(0, TCSAFLUSH, &usual);
    return END();
}
