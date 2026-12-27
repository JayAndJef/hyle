// Files: open, read, write, positions, sizes, times, `unlink`, and `FILE` on top of them.
//
// All cases run twice: in `/tmp`, and in the current folder, which is on the disk in Hyle.

#include "check.h"
#include <sys/statvfs.h>
#include <sys/time.h>
#include <sys/uio.h>
#include <utime.h>

static off_t size_of(const char *path) {
    struct stat about;
    return stat(path, &about) == 0 ? about.st_size : -1;
}

static void open_and_make(void) {
    char text[16];
    int fd = open("a", O_WRONLY | O_CREAT, 0644);
    NEED(fd >= 0);
    CHECK_IS(write(fd, "hello", 5), 5);
    CHECK_IS(close(fd), 0);
    CHECK_IS(size_of("a"), 5);
    fd = open("a", O_RDONLY);
    NEED(fd >= 0);
    CHECK_IS(read(fd, text, sizeof text), 5);
    CHECK(memcmp(text, "hello", 5) == 0);
    CHECK_IS(read(fd, text, sizeof text), 0);
    CHECK_IS(close(fd), 0);

    // Without O_TRUNC the old bytes stay, with it they go. The file remains the same one.
    struct stat before, after;
    CHECK_IS(stat("a", &before), 0);
    fd = open("a", O_WRONLY | O_CREAT, 0644);
    CHECK_IS(write(fd, "J", 1), 1);
    close(fd);
    CHECK(file_is("a", "Jello"));
    fd = open("a", O_WRONLY | O_TRUNC);
    close(fd);
    CHECK_IS(stat("a", &after), 0);
    CHECK_IS(after.st_size, 0);
    CHECK(before.st_ino == after.st_ino);

    fd = creat("b", 0600);
    NEED(fd >= 0);
    CHECK_IS(write(fd, "x", 1), 1);
    CHECK_ERRNO(read(fd, text, 1), EBADF);
    close(fd);
    fd = creat("b", 0600);
    close(fd);
    CHECK_IS(size_of("b"), 0);
}

static void open_errors(void) {
    CHECK_IS(make_file("a", "x"), 0);
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(symlink("nowhere", "dangling"), 0);
    CHECK_IS(symlink("a", "link"), 0);
    CHECK_IS(symlink("loop", "loop"), 0);
    CHECK_ERRNO(open("", O_RDONLY), ENOENT);
    CHECK_ERRNO(open("missing", O_RDONLY), ENOENT);
    CHECK_ERRNO(open("missing/x", O_WRONLY | O_CREAT, 0644), ENOENT);
    CHECK_ERRNO(open("a/x", O_RDONLY), ENOTDIR);
    CHECK_ERRNO(open("a/x", O_WRONLY | O_CREAT, 0644), ENOTDIR);
    CHECK_ERRNO(open("a/", O_RDONLY), ENOTDIR);
    CHECK_ERRNO(open("a", O_RDONLY | O_DIRECTORY), ENOTDIR);
    CHECK_ERRNO(open("a", O_WRONLY | O_CREAT | O_EXCL, 0644), EEXIST);
    CHECK_ERRNO(open("d", O_RDONLY | O_CREAT | O_EXCL, 0644), EEXIST);
    CHECK_ERRNO(open("dangling", O_WRONLY | O_CREAT | O_EXCL, 0644), EEXIST);
    CHECK_ERRNO(open("dangling", O_RDONLY), ENOENT);
    CHECK_ERRNO(open("loop", O_RDONLY), ELOOP);
    CHECK_ERRNO(open("link", O_RDONLY | O_NOFOLLOW), ELOOP);
    CHECK_ERRNO(open("d", O_WRONLY), EISDIR);
    CHECK_ERRNO(open("d", O_RDWR), EISDIR);
    CHECK_ERRNO(open("d", O_RDONLY | O_CREAT, 0644), EISDIR);
    // Nothing of this has changed the file.
    CHECK(file_is("a", "x"));

    // Without O_EXCL, a link that leads to nothing makes its target.
    int fd = open("dangling", O_WRONLY | O_CREAT, 0644);
    CHECK(fd >= 0);
    close(fd);
    CHECK_IS(size_of("nowhere"), 0);
}

static void long_names(void) {
    static char name[8192];
    long most = pathconf(".", _PC_NAME_MAX), path_most = pathconf(".", _PC_PATH_MAX);
    NEED(most >= 14 && most < 4096);
    NEED(path_most >= 256 && path_most < 8000);
    memset(name, 'n', (size_t)most);
    int fd = open(name, O_WRONLY | O_CREAT, 0644);
    CHECK(fd >= 0);
    close(fd);
    CHECK_IS(size_of(name), 0);
    CHECK_IS(unlink(name), 0);
    name[most] = 'n';
    CHECK_ERRNO(open(name, O_WRONLY | O_CREAT, 0644), ENAMETOOLONG);
    CHECK_ERRNO(open(name, O_RDONLY), ENAMETOOLONG);

    // PATH_MAX counts the 0 at the end. Hyle may allow one byte more, so the test for too long
    // paths takes two. POSIX leaves open whether they fail, but the page of Hyle says so.
    CHECK_IS(make_file("p", "path"), 0);
    memset(name, '/', sizeof name);
    name[0] = '.';
    name[path_most - 2] = 'p';
    name[path_most - 1] = 0;
    CHECK_IS(size_of(name), 4);
    memset(name, '/', sizeof name);
    name[0] = '.';
    name[path_most] = 'p';
    name[path_most + 1] = 0;
    CHECK_ERRNO(open(name, O_RDONLY), ENAMETOOLONG);
}

static void descriptors_used_wrongly(void) {
    char byte = 0;
    CHECK_IS(make_file("a", "x"), 0);
    int in = open("a", O_RDONLY), out = open("a", O_WRONLY), folder = open(".", O_RDONLY);
    CHECK_ERRNO(write(in, "y", 1), EBADF);
    CHECK_ERRNO(pwrite(in, "y", 1, 0), EBADF);
    CHECK_ERRNO(read(out, &byte, 1), EBADF);
    CHECK_ERRNO(pread(out, &byte, 1, 0), EBADF);
    CHECK(folder >= 0);
    CHECK_ERRNO(read(folder, &byte, 1), EISDIR);
    CHECK_ERRNO(write(folder, "y", 1), EBADF);
    CHECK_ERRNO(read(-1, &byte, 1), EBADF);
    CHECK_ERRNO(write(-1, &byte, 1), EBADF);
    CHECK_ERRNO(lseek(-1, 0, SEEK_CUR), EBADF);
    CHECK_IS(close(in), 0);
    CHECK_ERRNO(close(in), EBADF);
    CHECK_ERRNO(read(in, &byte, 1), EBADF);
    CHECK_ERRNO(fsync(in), EBADF);
    CHECK_ERRNO(ftruncate(in, 0), EBADF);
    struct stat about;
    CHECK_ERRNO(fstat(in, &about), EBADF);
    CHECK_ERRNO(close(-1), EBADF);
    CHECK(file_is("a", "x"));
}

static void nothing_to_do(void) {
    char byte = 'q';
    CHECK_IS(make_file("a", "abc"), 0);
    int fd = open("a", O_RDWR);
    NEED(fd >= 0);
    CHECK_IS(read(fd, &byte, 0), 0);
    CHECK_IS(byte, 'q');
    CHECK_IS(write(fd, "z", 0), 0);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 0);
    CHECK_IS(lseek(fd, 100, SEEK_SET), 100);
    CHECK_IS(write(fd, "z", 0), 0);
    CHECK_IS(size_of("a"), 3);
    CHECK_IS(fsync(fd), 0);
    CHECK_IS(fdatasync(fd), 0);
    sync();
    CHECK_IS(posix_fadvise(fd, 0, 0, POSIX_FADV_SEQUENTIAL), 0);
    CHECK_IS(posix_fadvise(-1, 0, 0, POSIX_FADV_NORMAL), EBADF);
    // POSIX 2024 has `posix_close`.
#ifndef __GLIBC__
    CHECK_IS(posix_close(fd, 0), 0);
    CHECK_ERRNO(posix_close(fd, 0), EBADF);
#endif
}

// More than one request of 256 KiB, and no multiple of it.
#define LARGE 600001
static unsigned char large[LARGE], again[LARGE + 10];

static void large_requests(void) {
    for (size_t i = 0; i < LARGE; i++) large[i] = (unsigned char)(i * 7 + i / 251);
    int fd = open("large", O_RDWR | O_CREAT | O_TRUNC, 0644);
    NEED(fd >= 0);
    CHECK_IS(write(fd, large, LARGE), LARGE);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), LARGE);
    CHECK_IS(size_of("large"), LARGE);
    CHECK_IS(lseek(fd, 0, SEEK_SET), 0);
    // A file has to give all bytes that it has, and not fewer.
    CHECK_IS(read(fd, again, sizeof again), LARGE);
    CHECK(memcmp(large, again, LARGE) == 0);
    memset(again, 0, sizeof again);
    CHECK_IS(pread(fd, again, 300000, 300001), 300000);
    CHECK(memcmp(large + 300001, again, 300000) == 0);
    CHECK_IS(pwrite(fd, large, 300000, 300001), 300000);
    CHECK_IS(pread(fd, again, LARGE, 0), LARGE);
    CHECK(memcmp(large, again, 300001) == 0 && memcmp(large, again + 300001, 300000) == 0);
    close(fd);
    CHECK_IS(unlink("large"), 0);
}

static void many_small_requests(void) {
    char text[10];
    int right = 0, fd = open("small", O_RDWR | O_CREAT | O_TRUNC, 0644);
    NEED(fd >= 0);
    for (int i = 0; i < 20; i++) {
        snprintf(text, sizeof text, "%03d\n", i);
        right += write(fd, text, 4) == 4;
    }
    CHECK_IS(right, 20);
    CHECK_IS(lseek(fd, 0, SEEK_SET), 0);
    right = 0;
    for (int i = 0; i < 20; i++) {
        char wanted[10];
        snprintf(wanted, sizeof wanted, "%03d\n", i);
        right += read(fd, text, 4) == 4 && memcmp(text, wanted, 4) == 0;
    }
    CHECK_IS(right, 20);
    // The last read of a file returns what is left.
    CHECK_IS(lseek(fd, -2, SEEK_END), 78);
    CHECK_IS(read(fd, text, 4), 2);
    close(fd);
}

static void several_parts(void) {
    char a[3], b[4], c[10];
    struct iovec out[4] = {{"ab", 2}, {"", 0}, {"cdef", 4}, {"g", 1}};
    struct iovec in[4] = {{a, 3}, {b, 0}, {b, 2}, {c, 10}};
    int fd = open("parts", O_RDWR | O_CREAT | O_TRUNC, 0644);
    NEED(fd >= 0);
    CHECK_IS(writev(fd, out, 4), 7);
    CHECK(file_is("parts", "abcdefg"));
    CHECK_IS(lseek(fd, 0, SEEK_SET), 0);
    CHECK_IS(readv(fd, in, 4), 7);
    CHECK(memcmp(a, "abc", 3) == 0 && memcmp(b, "de", 2) == 0 && memcmp(c, "fg", 2) == 0);
    CHECK_IS(readv(fd, in, 4), 0);
    CHECK_ERRNO(readv(-1, in, 1), EBADF);
    CHECK_ERRNO(writev(-1, out, 1), EBADF);
    close(fd);
}

static void positions(void) {
    char text[8];
    CHECK_IS(make_file("a", "0123456789"), 0);
    int fd = open("a", O_RDWR), other = open("a", O_RDONLY);
    NEED(fd >= 0 && other >= 0);
    CHECK_IS(lseek(fd, 3, SEEK_SET), 3);
    CHECK_IS(read(fd, text, 2), 2);
    CHECK(memcmp(text, "34", 2) == 0);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 5);
    CHECK_IS(lseek(fd, -4, SEEK_CUR), 1);
    CHECK_IS(lseek(fd, -1, SEEK_END), 9);
    CHECK_ERRNO(lseek(fd, -1, SEEK_SET), EINVAL);
    CHECK_ERRNO(lseek(fd, -11, SEEK_END), EINVAL);
    CHECK_ERRNO(lseek(fd, 0, 99), EINVAL);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 9);
    // Two calls of `open` have two positions.
    CHECK_IS(lseek(other, 0, SEEK_CUR), 0);

    // Far behind the end, also where 32 bits are not enough.
    CHECK_IS(lseek(fd, 5LL << 30, SEEK_SET), 5LL << 30);
    CHECK_IS(read(fd, text, 1), 0);
    CHECK_IS(size_of("a"), 10);

    // The whole file counts as data, with a hole behind it.
    CHECK_IS(lseek(fd, 2, SEEK_DATA), 2);
    CHECK_IS(lseek(fd, 2, SEEK_HOLE), 10);
    CHECK_ERRNO(lseek(fd, 10, SEEK_DATA), ENXIO);
    CHECK_ERRNO(lseek(fd, 10, SEEK_HOLE), ENXIO);

    // `write` behind the end fills the gap with zeros.
    CHECK_IS(lseek(fd, 13, SEEK_SET), 13);
    CHECK_IS(write(fd, "x", 1), 1);
    CHECK_IS(size_of("a"), 14);
    CHECK_IS(pread(fd, text, 5, 9), 5);
    CHECK(memcmp(text, "9\0\0\0x", 5) == 0);
    close(fd);
    close(other);
}

static void read_and_write_at(void) {
    char text[8];
    CHECK_IS(make_file("a", "0123456789"), 0);
    int fd = open("a", O_RDWR);
    NEED(fd >= 0);
    CHECK_IS(lseek(fd, 2, SEEK_SET), 2);
    CHECK_IS(pread(fd, text, 3, 6), 3);
    CHECK(memcmp(text, "678", 3) == 0);
    CHECK_IS(pread(fd, text, 5, 8), 2);
    CHECK_IS(pread(fd, text, 5, 10), 0);
    CHECK_IS(pread(fd, text, 5, 1000), 0);
    CHECK_ERRNO(pread(fd, text, 1, -1), EINVAL);
    CHECK_ERRNO(pwrite(fd, text, 1, -1), EINVAL);
    CHECK_IS(pwrite(fd, "AB", 2, 9), 2);
    CHECK_IS(pwrite(fd, "C", 1, 0), 1);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 2);
    CHECK(file_is("a", "C12345678AB"));
    close(fd);
}

static void append(void) {
    char text[8];
    CHECK_IS(make_file("a", "one"), 0);
    int fd = open("a", O_RDWR | O_APPEND), other = open("a", O_WRONLY | O_APPEND);
    NEED(fd >= 0 && other >= 0);
    CHECK(fcntl(fd, F_GETFL) & O_APPEND);
    CHECK_IS(lseek(fd, 0, SEEK_SET), 0);
    CHECK_IS(write(fd, "two", 3), 3);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 6);
    CHECK_IS(write(other, "three", 5), 5);
    CHECK_IS(write(fd, "four", 4), 4);
    CHECK(file_is("a", "onetwothreefour"));
    CHECK_IS(lseek(fd, 1, SEEK_SET), 1);
    CHECK_IS(read(fd, text, 2), 2);
    CHECK(memcmp(text, "ne", 2) == 0);
    // `pwrite` means the given place, says POSIX. Linux appends all the same, and calls it a bug.
    if (hyle()) {
        CHECK_IS(pwrite(fd, "O", 1, 0), 1);
        CHECK(file_is("a", "Onetwothreefour"));
    }
    close(fd);
    close(other);
}

// Several programs append at once, and nothing gets lost.
static void append_together(void) {
    pid_t pids[3];
    close(open("a", O_WRONLY | O_CREAT | O_TRUNC, 0644));
    for (int i = 0; i < 3; i++) {
        pids[i] = child();
        if (pids[i] == 0) {
            char line[8];
            int right = 0, fd = open("a", O_WRONLY | O_APPEND);
            snprintf(line, sizeof line, "%c%c%c%c", 'a' + i, 'a' + i, 'a' + i, '\n');
            for (int n = 0; n < 8; n++) right += write(fd, line, 4) == 4;
            _exit(right);
        }
    }
    for (int i = 0; i < 3; i++) CHECK_IS(end_of(pids[i]), 8);
    CHECK_IS(size_of("a"), 96);
    char all[100];
    int fd = open("a", O_RDONLY), whole = 0;
    CHECK_IS(read(fd, all, sizeof all), 96);
    for (int i = 0; i < 24; i++)
        whole += all[4 * i] == all[4 * i + 1] && all[4 * i] == all[4 * i + 2] && all[4 * i + 3] == '\n';
    CHECK_IS(whole, 24);
}

// Only one of several programs can make the same file with O_EXCL.
static void only_one_makes_it(void) {
    pid_t pids[4];
    int made = 0, others = 0;
    for (int i = 0; i < 4; i++) {
        pids[i] = child();
        if (pids[i] == 0) {
            int fd = open("lock", O_WRONLY | O_CREAT | O_EXCL, 0644);
            _exit(fd >= 0 ? 1 : errno == EEXIST ? 2 : 3);
        }
    }
    for (int i = 0; i < 4; i++) {
        int end = end_of(pids[i]);
        made += end == 1;
        others += end == 2;
    }
    CHECK_IS(made, 1);
    CHECK_IS(others, 3);
}

static void sizes(void) {
    char text[8] = "qqqqqqq";
    CHECK_IS(make_file("a", "0123456789"), 0);
    int fd = open("a", O_RDWR);
    NEED(fd >= 0);
    CHECK_IS(lseek(fd, 8, SEEK_SET), 8);
    CHECK_IS(ftruncate(fd, 4), 0);
    CHECK_IS(size_of("a"), 4);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 8);
    CHECK_IS(ftruncate(fd, 7), 0);
    CHECK_IS(pread(fd, text, 8, 0), 7);
    CHECK(memcmp(text, "0123\0\0\0", 7) == 0);
    CHECK_IS(truncate("a", 2), 0);
    CHECK(file_is("a", "01"));
    CHECK_IS(truncate("a", 0), 0);
    CHECK_IS(size_of("a"), 0);

    // 3 MiB, which Hyle adds in several steps.
    CHECK_IS(ftruncate(fd, 3 << 20), 0);
    CHECK_IS(size_of("a"), 3 << 20);
    CHECK_IS(pread(fd, text, 1, (3 << 20) - 1), 1);
    CHECK_IS(text[0], 0);
    CHECK_IS(ftruncate(fd, 0), 0);

    CHECK_ERRNO(ftruncate(fd, -1), EINVAL);
    CHECK_ERRNO(truncate("a", -1), EINVAL);
    CHECK_ERRNO(truncate("missing", 0), ENOENT);
    CHECK_ERRNO(truncate("a/x", 0), ENOTDIR);
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_ERRNO(truncate("d", 0), EISDIR);
    close(fd);
    // POSIX allows two errors for a descriptor that is only for reading.
    fd = open("a", O_RDONLY);
    CHECK(ftruncate(fd, 0) == -1 && (errno == EBADF || errno == EINVAL));
    close(fd);
}

static void removing(void) {
    char text[8];
    struct stat about;
    CHECK_IS(make_file("a", "still"), 0);
    int fd = open("a", O_RDWR);
    NEED(fd >= 0);
    CHECK_IS(unlink("a"), 0);
    CHECK_ERRNO(stat("a", &about), ENOENT);
    CHECK_ERRNO(unlink("a"), ENOENT);
    // The file itself stays until nobody has it open.
    CHECK_IS(fstat(fd, &about), 0);
    CHECK_IS(about.st_size, 5);
    CHECK_IS(write(fd, "S", 1), 1);
    CHECK_IS(pread(fd, text, 8, 0), 5);
    CHECK(memcmp(text, "Still", 5) == 0);
    // A new file with the same name is another one.
    CHECK_IS(make_file("a", "new"), 0);
    struct stat other;
    CHECK_IS(stat("a", &other), 0);
    CHECK(other.st_ino != about.st_ino);
    CHECK_IS(pread(fd, text, 8, 0), 5);
    close(fd);
    CHECK_ERRNO(unlink("a/"), ENOTDIR);
    CHECK_ERRNO(unlink(""), ENOENT);
    CHECK_ERRNO(unlink("a/b"), ENOTDIR);
    CHECK_IS(remove("a"), 0);
    CHECK_ERRNO(remove("a"), ENOENT);
    // `unlink` never removes a folder. POSIX and Linux have two different errors for that.
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(unlink("d"), -1);
    CHECK_IS(remove("d"), 0);
}

static void what_stat_says(void) {
    struct stat a, b, open_one;
    time_t start = time(NULL);
    CHECK_IS(make_file("a", "12345"), 0);
    CHECK_IS(make_file("b", ""), 0);
    CHECK_IS(stat("a", &a), 0);
    CHECK_IS(stat("b", &b), 0);
    CHECK(S_ISREG(a.st_mode));
    CHECK_IS(a.st_size, 5);
    CHECK_IS(b.st_size, 0);
    CHECK(a.st_dev == b.st_dev && a.st_ino != b.st_ino);
    CHECK_IS(a.st_nlink, 1);
    CHECK(a.st_blksize > 0);
    CHECK_IS(a.st_uid, geteuid());
    CHECK((a.st_mode & 0600) == 0600);
    CHECK(a.st_mtime >= start - 2 && a.st_mtime <= time(NULL) + 2);
    int fd = open("a", O_RDONLY);
    CHECK_IS(fstat(fd, &open_one), 0);
    CHECK(open_one.st_ino == a.st_ino && open_one.st_dev == a.st_dev && open_one.st_size == 5);
    close(fd);
    CHECK_IS(fstatat(AT_FDCWD, "a", &open_one, 0), 0);
    CHECK(open_one.st_ino == a.st_ino);
    CHECK_IS(lstat("a", &open_one), 0);
    CHECK(open_one.st_ino == a.st_ino);
    CHECK_ERRNO(stat("a/", &a), ENOTDIR);
    CHECK_ERRNO(stat("", &a), ENOENT);
    CHECK_ERRNO(lstat("missing", &a), ENOENT);
}

static void times(void) {
    struct stat about;
    time_t start = time(NULL);
    struct timespec t[2] = {{1000, 0}, {1234567890, 123456789}};
    CHECK_IS(make_file("a", "x"), 0);
    CHECK_IS(utimensat(AT_FDCWD, "a", t, 0), 0);
    CHECK_IS(stat("a", &about), 0);
    CHECK_IS(about.st_mtim.tv_sec, 1234567890);
    CHECK_IS(about.st_mtim.tv_nsec, 123456789);

    // UTIME_OMIT leaves the time as it is, and UTIME_NOW takes the present one.
    t[1].tv_nsec = UTIME_OMIT;
    CHECK_IS(utimensat(AT_FDCWD, "a", t, 0), 0);
    CHECK_IS(stat("a", &about), 0);
    CHECK_IS(about.st_mtim.tv_sec, 1234567890);
    t[0].tv_nsec = UTIME_OMIT;
    CHECK_IS(utimensat(AT_FDCWD, "a", t, 0), 0);
    t[1].tv_nsec = UTIME_NOW;
    CHECK_IS(utimensat(AT_FDCWD, "a", t, 0), 0);
    CHECK_IS(stat("a", &about), 0);
    CHECK(about.st_mtime >= start - 2);

    int fd = open("a", O_RDWR);
    NEED(fd >= 0);
    t[0] = t[1] = (struct timespec){5000, 0};
    CHECK_IS(futimens(fd, t), 0);
    CHECK_IS(fstat(fd, &about), 0);
    CHECK_IS(about.st_mtime, 5000);
    // Writing sets the present time again, and so does `ftruncate`.
    CHECK_IS(write(fd, "y", 1), 1);
    CHECK_IS(fstat(fd, &about), 0);
    CHECK(about.st_mtime >= start - 2);
    CHECK_IS(futimens(fd, t), 0);
    CHECK_IS(ftruncate(fd, 0), 0);
    CHECK_IS(fstat(fd, &about), 0);
    CHECK(about.st_mtime >= start - 2);
    CHECK_IS(futimens(fd, NULL), 0);

    struct timeval old[2] = {{7000, 0}, {7000, 0}};
    CHECK_IS(utimes("a", old), 0);
    CHECK_IS(stat("a", &about), 0);
    CHECK_IS(about.st_mtime, 7000);
    struct utimbuf older = {8000, 8000};
    CHECK_IS(utime("a", &older), 0);
    CHECK_IS(stat("a", &about), 0);
    CHECK_IS(about.st_mtime, 8000);

    t[1].tv_nsec = 1000000000;
    CHECK_ERRNO(utimensat(AT_FDCWD, "a", t, 0), EINVAL);
    CHECK_ERRNO(futimens(fd, t), EINVAL);
    t[1].tv_nsec = 0;
    CHECK_ERRNO(utimensat(AT_FDCWD, "missing", t, 0), ENOENT);
    CHECK_ERRNO(futimens(-1, t), EBADF);
    close(fd);
}

static void rights(void) {
    CHECK_IS(make_file("a", "x"), 0);
    CHECK_IS(access("a", F_OK), 0);
    CHECK_IS(access("a", R_OK | W_OK), 0);
    CHECK_IS(access(".", R_OK | W_OK | X_OK), 0);
    CHECK_ERRNO(access("missing", F_OK), ENOENT);
    CHECK_ERRNO(access("a/b", F_OK), ENOTDIR);
    CHECK_IS(faccessat(AT_FDCWD, "a", R_OK, 0), 0);
    CHECK_IS(faccessat(AT_FDCWD, "a", W_OK, AT_EACCESS), 0);
    CHECK_IS(eaccess("a", R_OK), 0);

    CHECK_IS(chmod("a", 0644), 0);
    CHECK_IS(chmod("a", 0700), 0);
    CHECK_IS(fchmodat(AT_FDCWD, "a", 0600, 0), 0);
    int fd = open("a", O_RDWR);
    CHECK_IS(fchmod(fd, 0666), 0);
    CHECK_ERRNO(chmod("missing", 0644), ENOENT);
    CHECK_ERRNO(fchmod(-1, 0644), EBADF);

    uid_t user = geteuid();
    gid_t group = getegid();
    CHECK_IS(chown("a", user, group), 0);
    CHECK_IS(chown("a", (uid_t)-1, (gid_t)-1), 0);
    CHECK_IS(lchown("a", user, (gid_t)-1), 0);
    CHECK_IS(fchown(fd, (uid_t)-1, group), 0);
    CHECK_IS(fchownat(AT_FDCWD, "a", user, group, 0), 0);
    CHECK_ERRNO(chown("missing", user, group), ENOENT);
    CHECK_ERRNO(fchown(-1, user, group), EBADF);
    if (user != 0) {
        CHECK_ERRNO(chown("a", user + 1, (gid_t)-1), EPERM);
        CHECK_ERRNO(fchown(fd, 0, 0), EPERM);
    }
    close(fd);
}

static void files_for_a_while(void) {
    char name[] = "tXXXXXX", other[] = "tXXXXXX", folder[] = "dXXXXXX", text[8];
    struct stat about;
    int fd = mkstemp(name), second = mkostemp(other, O_CLOEXEC);
    CHECK(fd >= 0 && second >= 0);
    CHECK(strcmp(name, other) != 0);
    CHECK_IS(write(fd, "abc", 3), 3);
    CHECK_IS(lseek(fd, 0, SEEK_SET), 0);
    CHECK_IS(read(fd, text, 8), 3);
    CHECK_IS(fcntl(second, F_GETFD), FD_CLOEXEC);
    CHECK_IS(stat(name, &about), 0);
    CHECK(mkdtemp(folder) == folder);
    CHECK_IS(stat(folder, &about), 0);
    CHECK(S_ISDIR(about.st_mode));
    char wrong[] = "without";
    CHECK_ERRNO(mkstemp(wrong), EINVAL);
    CHECK(mkdtemp(wrong) == NULL && errno == EINVAL);

    FILE *file = tmpfile();
    NEED(file != NULL);
    CHECK(fputs("hello", file) >= 0);
    rewind(file);
    CHECK(fgets(text, sizeof text, file) != NULL && strcmp(text, "hello") == 0);
    CHECK_IS(fclose(file), 0);
}

static void with_FILE(void) {
    char text[32], *line = NULL;
    size_t room = 0;
    FILE *file = fopen("f", "w");
    NEED(file != NULL);
    CHECK_IS(fprintf(file, "%d %s\n", 42, "apples"), 10);
    CHECK_IS(ftell(file), 10);
    CHECK_IS(fflush(file), 0);
    CHECK_IS(size_of("f"), 10);
    CHECK(fputs("second", file) >= 0);
    CHECK_IS(fclose(file), 0);
    CHECK(file_is("f", "42 apples\nsecond"));

    file = fopen("f", "a+");
    NEED(file != NULL);
    CHECK(fputs(" line\n", file) >= 0);
    CHECK_IS(fseek(file, 3, SEEK_SET), 0);
    CHECK(fgets(text, sizeof text, file) != NULL && strcmp(text, "apples\n") == 0);
    CHECK_IS(getline(&line, &room, file), 12);
    CHECK(line != NULL && strcmp(line, "second line\n") == 0);
    CHECK_IS(getline(&line, &room, file), -1);
    CHECK(feof(file) && !ferror(file));
    CHECK_IS(fclose(file), 0);
    free(line);

    file = fopen("f", "r+");
    NEED(file != NULL);
    CHECK_IS(getc(file), '4');
    CHECK_IS(fseek(file, 0, SEEK_CUR), 0);
    CHECK_IS(putc('3', file), '3');
    CHECK_IS(fseeko(file, -5, SEEK_END), 0);
    CHECK_IS(fread(text, 1, sizeof text, file), 5);
    CHECK_IS(fclose(file), 0);
    CHECK(file_is("f", "43 apples\nsecond line\n"));

    // `fflush` puts the position of the descriptor where the program has read to.
    file = fopen("f", "r");
    NEED(file != NULL);
    CHECK_IS(getc(file), '4');
    CHECK_IS(fflush(file), 0);
    CHECK_IS(lseek(fileno(file), 0, SEEK_CUR), 1);
    CHECK_IS(fputc('x', file), EOF);
    CHECK(ferror(file));
    CHECK(freopen("g", "w", file) == file);
    CHECK_IS(fputc('x', file), 'x');
    CHECK_IS(fclose(file), 0);
    CHECK(file_is("g", "x"));

    CHECK(fopen("g", "wx") == NULL && errno == EEXIST);
    CHECK(fopen("missing", "r") == NULL && errno == ENOENT);
    file = fopen("g", "re");
    CHECK(file != NULL && fcntl(fileno(file), F_GETFD) == FD_CLOEXEC);
    if (file != NULL) fclose(file);

    int fd = open("g", O_RDWR | O_TRUNC);
    CHECK_IS(dprintf(fd, "%s-%d", "a", 7), 3);
    CHECK_IS(lseek(fd, 0, SEEK_SET), 0);
    file = fdopen(fd, "r");
    NEED(file != NULL);
    CHECK_IS(fileno(file), fd);
    CHECK_IS(fread(text, 1, sizeof text, file), 3);
    CHECK_IS(fclose(file), 0);
    CHECK_ERRNO(close(fd), EBADF);

    // Without a buffer, each character is written at once.
    file = fopen("g", "w");
    NEED(file != NULL);
    CHECK_IS(setvbuf(file, NULL, _IONBF, 0), 0);
    CHECK_IS(putc('n', file), 'n');
    CHECK_IS(size_of("g"), 1);
    CHECK_IS(fclose(file), 0);
}

// 200,000 bytes through a `FILE`, which is more than its buffer.
static void a_long_FILE(void) {
    FILE *file = fopen("long", "w+");
    int wrong = 0;
    NEED(file != NULL);
    for (int i = 0; i < 20000; i++) wrong += fprintf(file, "%09d\n", i) != 10;
    CHECK_IS(wrong, 0);
    rewind(file);
    CHECK_IS(size_of("long"), 200000);
    for (int i = 0; i < 20000; i++) {
        int got = -1;
        wrong += fscanf(file, "%d\n", &got) != 1 || got != i;
    }
    CHECK_IS(wrong, 0);
    CHECK_IS(fclose(file), 0);
}

static void all_cases(void) {
    RUN_IN_FOLDER(open_and_make);
    RUN_IN_FOLDER(open_errors);
    RUN_IN_FOLDER(long_names);
    RUN_IN_FOLDER(descriptors_used_wrongly);
    RUN_IN_FOLDER(nothing_to_do);
    RUN_IN_FOLDER(large_requests);
    RUN_IN_FOLDER(many_small_requests);
    RUN_IN_FOLDER(several_parts);
    RUN_IN_FOLDER(positions);
    RUN_IN_FOLDER(read_and_write_at);
    RUN_IN_FOLDER(append);
    RUN_IN_FOLDER(append_together);
    RUN_IN_FOLDER(only_one_makes_it);
    RUN_IN_FOLDER(sizes);
    RUN_IN_FOLDER(removing);
    RUN_IN_FOLDER(what_stat_says);
    RUN_IN_FOLDER(times);
    RUN_IN_FOLDER(rights);
    RUN_IN_FOLDER(files_for_a_while);
    RUN_IN_FOLDER(with_FILE);
    RUN_IN_FOLDER(a_long_FILE);
}

int main(int argc, char **argv) {
    START("files");
    place = "/tmp";
    enter_folder("/tmp");
    all_cases();
    leave_folder();
    place = "the current folder";
    enter_folder(start_folder);
    all_cases();
    leave_folder();
    return END();
}
