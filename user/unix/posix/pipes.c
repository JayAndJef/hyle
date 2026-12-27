// Pipes: order, the end, waiting, `SIGPIPE`, large amounts, and writes that nobody splits.

#include "check.h"

static volatile sig_atomic_t heard;

static void hear(int signal) { heard = signal; }

// Writes or reads all of it, and returns how much that was.
static size_t write_all(int fd, const unsigned char *bytes, size_t length) {
    size_t done = 0;
    while (done < length) {
        ssize_t n = write(fd, bytes + done, length - done);
        if (n <= 0) break;
        done += (size_t)n;
    }
    return done;
}

static size_t read_all(int fd, unsigned char *bytes, size_t length) {
    size_t done = 0;
    while (done < length) {
        ssize_t n = read(fd, bytes + done, length - done);
        if (n <= 0) break;
        done += (size_t)n;
    }
    return done;
}

static void one_program(void) {
    int ends[2];
    char text[16];
    struct stat about;
    CHECK_IS(pipe(ends), 0);
    CHECK_IS(write(ends[1], "hello", 5), 5);
    CHECK_IS(write(ends[1], "world", 5), 5);
    // `read` returns what is there, also if that is less than asked for.
    CHECK_IS(read(ends[0], text, 3), 3);
    CHECK(memcmp(text, "hel", 3) == 0);
    CHECK_IS(read(ends[0], text, 16), 7);
    CHECK(memcmp(text, "loworld", 7) == 0);
    CHECK_IS(read(ends[0], text, 0), 0);
    CHECK_IS(write(ends[1], text, 0), 0);

    CHECK_IS(fcntl(ends[0], F_GETFL) & O_ACCMODE, O_RDONLY);
    CHECK_IS(fcntl(ends[1], F_GETFL) & O_ACCMODE, O_WRONLY);
    CHECK_IS(fcntl(ends[0], F_GETFD), 0);
    CHECK_IS(fcntl(ends[1], F_GETFD), 0);
    CHECK_ERRNO(write(ends[0], "x", 1), EBADF);
    CHECK_ERRNO(read(ends[1], text, 1), EBADF);
    CHECK_ERRNO(lseek(ends[0], 0, SEEK_CUR), ESPIPE);
    CHECK_ERRNO(pread(ends[0], text, 1, 0), ESPIPE);
    CHECK_ERRNO(pwrite(ends[1], text, 1, 0), ESPIPE);
    CHECK_IS(fstat(ends[0], &about), 0);
    CHECK(S_ISFIFO(about.st_mode));
    CHECK_IS(fstat(ends[1], &about), 0);
    CHECK(S_ISFIFO(about.st_mode));
    CHECK_ERRNO(fsync(ends[1]), EINVAL);
    CHECK_IS(posix_fadvise(ends[0], 0, 0, POSIX_FADV_NORMAL), ESPIPE);

    // What is in the pipe can still be read when the writer is gone. Then comes the end, again and
    // again.
    CHECK_IS(write(ends[1], "rest", 4), 4);
    CHECK_IS(close(ends[1]), 0);
    CHECK_IS(read(ends[0], text, 16), 4);
    CHECK_IS(read(ends[0], text, 16), 0);
    CHECK_IS(read(ends[0], text, 16), 0);
}

static void flags(void) {
    int ends[2];
    char byte;
    CHECK_IS(pipe2(ends, O_CLOEXEC | O_NONBLOCK), 0);
    CHECK_IS(fcntl(ends[0], F_GETFD), FD_CLOEXEC);
    CHECK_IS(fcntl(ends[1], F_GETFD), FD_CLOEXEC);
    CHECK(fcntl(ends[0], F_GETFL) & O_NONBLOCK);
    CHECK(fcntl(ends[1], F_GETFL) & O_NONBLOCK);
    CHECK_ERRNO(read(ends[0], &byte, 1), EAGAIN);
    close(ends[1]);
    // The end is no reason to wait.
    CHECK_IS(read(ends[0], &byte, 1), 0);
    CHECK_IS(pipe2(ends, 0), 0);
    CHECK_IS(fcntl(ends[0], F_GETFD), 0);
}

static void a_reader_waits(void) {
    int ends[2];
    char text[8];
    CHECK_IS(pipe(ends), 0);
    double before = now();
    pid_t pid = child();
    if (pid == 0) {
        close(ends[0]);
        rest(100);
        _exit(write(ends[1], "late", 4) == 4 ? 0 : 1);
    }
    close(ends[1]);
    CHECK_IS(read(ends[0], text, 8), 4);
    CHECK_TIME(now() - before, 0.095, 3.0);
    // The end comes with the end of the last writer.
    CHECK_IS(read(ends[0], text, 8), 0);
    CHECK_IS(end_of(pid), 0);
}

static void nobody_reads(void) {
    int ends[2];
    CHECK_IS(pipe(ends), 0);
    pid_t pid = child();
    if (pid == 0) {
        close(ends[0]);
        rest(50);  // The parent has closed its reading end by now.
        (void)!write(ends[1], "x", 1);
        _exit(1);
    }
    close(ends[0]);
    CHECK_IS(end_of(pid), KILLED(SIGPIPE));

    signal(SIGPIPE, SIG_IGN);
    CHECK_ERRNO(write(ends[1], "x", 1), EPIPE);
    heard = 0;
    CHECK_IS(on_signal(SIGPIPE, hear, 0), 0);
    CHECK_ERRNO(write(ends[1], "x", 1), EPIPE);
    CHECK_IS(heard, SIGPIPE);
    CHECK_ERRNO(write(ends[1], "x", 1), EPIPE);
}

#define MUCH 300000
static unsigned char much[MUCH], back[MUCH + 1];

// More than a pipe holds, so that both sides have to wait for each other.
static void large_amounts(void) {
    int ends[2];
    for (size_t i = 0; i < MUCH; i++) much[i] = (unsigned char)(i * 13 + i / 253);
    CHECK_IS(pipe(ends), 0);
    pid_t pid = child();
    if (pid == 0) {
        close(ends[0]);
        // Without O_NONBLOCK, `write` returns only when it has written everything.
        _exit(write(ends[1], much, MUCH) == MUCH ? 0 : 1);
    }
    close(ends[1]);
    CHECK_IS(read_all(ends[0], back, sizeof back), MUCH);
    CHECK(memcmp(much, back, MUCH) == 0);
    CHECK_IS(end_of(pid), 0);
    close(ends[0]);

    // The other direction, with a reader that takes odd pieces.
    CHECK_IS(pipe(ends), 0);
    pid = child();
    if (pid == 0) {
        unsigned char piece[777];
        size_t at = 0;
        ssize_t n;
        close(ends[1]);
        while ((n = read(ends[0], piece, sizeof piece)) > 0) {
            if (at + (size_t)n > MUCH || memcmp(piece, much + at, (size_t)n) != 0) _exit(1);
            at += (size_t)n;
        }
        _exit(n == 0 && at == MUCH ? 0 : 2);
    }
    close(ends[0]);
    CHECK_IS(write_all(ends[1], much, MUCH), MUCH);
    close(ends[1]);
    CHECK_IS(end_of(pid), 0);
}

static void a_full_pipe(void) {
    static unsigned char bytes[100000];
    int ends[2];
    size_t room = 0, all = 0;
    ssize_t n;
    CHECK_IS(pipe(ends), 0);
    long whole = fpathconf(ends[1], _PC_PIPE_BUF);
    CHECK(whole >= 512 && whole <= 65536);
    NEED(whole > 0);
    CHECK_IS(fcntl(ends[1], F_SETFL, O_NONBLOCK), 0);
    while ((n = write(ends[1], bytes, (size_t)whole)) > 0 && room < (64u << 20)) room += (size_t)n;
    CHECK_ERRNO(write(ends[1], bytes, (size_t)whole), EAGAIN);
    CHECK(room >= (size_t)whole);
    if (hyle()) CHECK_IS(room, 65536);

    // With a little room, a short write is done as a whole or not at all, and a long one in part.
    CHECK_IS(read(ends[0], bytes, 100), 100);
    CHECK_ERRNO(write(ends[1], bytes, (size_t)whole), EAGAIN);
    CHECK_IS(read_all(ends[0], bytes, (size_t)whole), whole);
    CHECK_IS(write(ends[1], bytes, (size_t)whole), whole);
    CHECK_IS(read_all(ends[0], bytes, 2 * (size_t)whole), 2 * whole);
    n = write(ends[1], bytes, sizeof bytes);
    CHECK(n > 0 && n < (ssize_t)sizeof bytes);
    room += (size_t)n - 100 - 2 * (size_t)whole;
    CHECK_IS(fcntl(ends[0], F_SETFL, O_NONBLOCK), 0);
    while ((n = read(ends[0], bytes, sizeof bytes)) > 0) all += (size_t)n;
    CHECK_IS(all, room);
    CHECK_IS(write(ends[1], bytes, 10), 10);
}

// A writer that waits for room notices that the reader goes.
static void a_writer_waits(void) {
    static unsigned char bytes[200000];
    int ends[2];
    CHECK_IS(pipe(ends), 0);
    pid_t pid = child();
    if (pid == 0) {
        close(ends[0]);
        signal(SIGPIPE, SIG_IGN);
        // Something was written before, so both a part and EPIPE are right here.
        ssize_t first = write(ends[1], bytes, sizeof bytes);
        if (first == (ssize_t)sizeof bytes) _exit(1);
        if (first == -1) _exit(errno == EPIPE ? 0 : 2);
        _exit(write(ends[1], bytes, 1) == -1 && errno == EPIPE ? 0 : 3);
    }
    close(ends[1]);
    rest(50);
    int status;
    CHECK_IS(waitpid(pid, &status, WNOHANG), 0);
    close(ends[0]);
    CHECK_IS(end_of(pid), 0);
}

// Writes of up to PIPE_BUF bytes from several programs never mix.
static void never_split(void) {
    enum { WRITERS = 3, TIMES = 20, LENGTH = 4096 };
    static unsigned char block[LENGTH];
    int ends[2], count[WRITERS] = {0}, mixed = 0;
    pid_t pids[WRITERS];
    CHECK_IS(pipe(ends), 0);
    for (int i = 0; i < WRITERS; i++) {
        pids[i] = child();
        if (pids[i] == 0) {
            int right = 0;
            close(ends[0]);
            memset(block, 'a' + i, LENGTH);
            for (int n = 0; n < TIMES; n++) right += write(ends[1], block, LENGTH) == LENGTH;
            _exit(right);
        }
    }
    close(ends[1]);
    while (read_all(ends[0], block, LENGTH) == LENGTH) {
        int who = block[0] - 'a';
        for (int i = 1; i < LENGTH; i++) mixed += block[i] != block[0];
        if (who >= 0 && who < WRITERS) count[who]++;
    }
    CHECK_IS(mixed, 0);
    for (int i = 0; i < WRITERS; i++) {
        CHECK_IS(count[i], TIMES);
        CHECK_IS(end_of(pids[i]), TIMES);
    }
}

// Each byte goes to exactly one of several readers.
static void several_readers(void) {
    int ends[2], sum[2];
    pid_t pids[3];
    static unsigned char bytes[5000];
    CHECK_IS(pipe(ends), 0);
    CHECK_IS(pipe(sum), 0);
    for (int i = 0; i < 3; i++) {
        pids[i] = child();
        if (pids[i] == 0) {
            int got = 0;
            ssize_t n;
            char some[64];
            close(ends[1]);
            while ((n = read(ends[0], some, sizeof some)) > 0) got += (int)n;
            _exit(write(sum[1], &got, sizeof got) == sizeof got ? 0 : 1);
        }
    }
    close(ends[0]);
    CHECK_IS(write_all(ends[1], bytes, sizeof bytes), sizeof bytes);
    close(ends[1]);
    int all = 0;
    for (int i = 0; i < 3; i++) {
        int got = 0;
        CHECK_IS(read(sum[0], &got, sizeof got), sizeof got);
        all += got;
        CHECK_IS(end_of(pids[i]), 0);
    }
    CHECK_IS(all, sizeof bytes);
}

// Three programs in a row, as in `a | b | c`.
static void a_pipeline(void) {
    int first[2], second[2];
    char text[64];
    CHECK_IS(pipe(first), 0);
    CHECK_IS(pipe(second), 0);
    pid_t writer = child();
    if (writer == 0) {
        dup2(first[1], 1);
        close(first[0]), close(first[1]), close(second[0]), close(second[1]);
        printf("one two\n");
        fflush(stdout);
        _exit(0);
    }
    pid_t middle = child();
    if (middle == 0) {
        dup2(first[0], 0);
        dup2(second[1], 1);
        close(first[0]), close(first[1]), close(second[0]), close(second[1]);
        int c;
        while ((c = getchar()) != EOF) putchar(c == ' ' ? '-' : c);
        fflush(stdout);
        _exit(0);
    }
    close(first[0]), close(first[1]), close(second[1]);
    CHECK_IS(read_all(second[0], (unsigned char *)text, sizeof text), 8);
    CHECK(memcmp(text, "one-two\n", 8) == 0);
    CHECK_IS(end_of(writer), 0);
    CHECK_IS(end_of(middle), 0);
}

// Two programs answer each other many times.
static void to_and_fro(void) {
    int there[2], here[2], right = 0;
    unsigned char byte;
    CHECK_IS(pipe(there), 0);
    CHECK_IS(pipe(here), 0);
    pid_t pid = child();
    if (pid == 0) {
        close(there[1]), close(here[0]);
        while (read(there[0], &byte, 1) == 1) {
            byte++;
            if (write(here[1], &byte, 1) != 1) _exit(1);
        }
        _exit(0);
    }
    close(there[0]), close(here[1]);
    for (int i = 0; i < 200; i++) {
        byte = (unsigned char)i;
        right += write(there[1], &byte, 1) == 1 && read(here[0], &byte, 1) == 1 && byte == i + 1;
    }
    CHECK_IS(right, 200);
    close(there[1]);
    CHECK_IS(end_of(pid), 0);
}

int main(int argc, char **argv) {
    START("pipes");
    RUN(one_program);
    RUN(flags);
    RUN(a_reader_waits);
    RUN(nobody_reads);
    RUN(large_amounts);
    RUN(a_full_pipe);
    RUN(a_writer_waits);
    RUN(never_split);
    RUN(several_readers);
    RUN(a_pipeline);
    RUN(to_and_fro);
    return END();
}
