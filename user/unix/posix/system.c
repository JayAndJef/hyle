// What a program finds: names of the system, the files in `/dev`, random numbers, and messages.

#include "check.h"
#include <fmtmsg.h>
#include <sys/random.h>
#include <syslog.h>
#include <wordexp.h>

static void names(void) {
    struct utsname about;
    char name[300];
    CHECK(uname(&about) >= 0);
    CHECK(about.sysname[0] && about.nodename[0] && about.release[0] && about.version[0]);
    CHECK(strcmp(about.machine, "x86_64") == 0);
    CHECK_IS(gethostname(name, sizeof name), 0);
    CHECK(strcmp(name, about.nodename) == 0);
    if (hyle()) CHECK(strcmp(name, "hyle") == 0);
}

static void nothing_and_zeros(void) {
    unsigned char bytes[300];
    struct stat about;
    int fd = open("/dev/null", O_RDWR), other = 0;
    NEED(fd >= 0);
    CHECK_IS(read(fd, bytes, sizeof bytes), 0);
    CHECK_IS(write(fd, bytes, sizeof bytes), sizeof bytes);
    CHECK_IS(read(fd, bytes, sizeof bytes), 0);
    CHECK_IS(fstat(fd, &about), 0);
    CHECK(S_ISCHR(about.st_mode));
    CHECK_IS(isatty(fd), 0);
    close(fd);
    // `> /dev/null` in a shell opens it in this way.
    fd = open("/dev/null", O_WRONLY | O_CREAT | O_TRUNC, 0666);
    CHECK(fd >= 0);
    close(fd);
    fd = open("/dev/null", O_WRONLY | O_APPEND);
    CHECK_IS(write(fd, "x", 1), 1);
    CHECK_ERRNO(read(fd, bytes, 1), EBADF);
    close(fd);

    fd = open("/dev/zero", O_RDWR);
    NEED(fd >= 0);
    memset(bytes, 1, sizeof bytes);
    CHECK_IS(read(fd, bytes, sizeof bytes), sizeof bytes);
    for (size_t i = 0; i < sizeof bytes; i++) other += bytes[i] != 0;
    CHECK_IS(other, 0);
    CHECK_IS(write(fd, bytes, 10), 10);
    close(fd);
    CHECK_IS(stat("/dev", &about), 0);
    CHECK(S_ISDIR(about.st_mode));
    CHECK_IS(access("/dev/null", R_OK | W_OK), 0);
    CHECK_ERRNO(open("/dev/surely-not", O_RDONLY), ENOENT);
    CHECK_ERRNO(open("/dev/null/x", O_RDONLY), ENOTDIR);
}

// A second name for a descriptor.
static void names_of_descriptors(void) {
    char path[32], text[8];
    int ends[2];
    CHECK_IS(pipe(ends), 0);
    snprintf(path, sizeof path, "/dev/fd/%d", ends[0]);
    int copy = open(path, O_RDONLY);
    CHECK(copy >= 0 && copy != ends[0]);
    CHECK_IS(write(ends[1], "abc", 3), 3);
    CHECK_IS(read(copy, text, 1), 1);
    CHECK_IS(read(ends[0], text + 1, 2), 2);
    CHECK(memcmp(text, "abc", 3) == 0);
    CHECK_IS(dup2(ends[0], 0), 0);
    copy = open("/dev/stdin", O_RDONLY);
    CHECK(copy >= 0);
    CHECK_IS(write(ends[1], "d", 1), 1);
    CHECK_IS(read(copy, text, 1), 1);
    CHECK_IS(text[0], 'd');
    CHECK_IS(open("/dev/fd/200", O_RDONLY), -1);
}

static void random_numbers(void) {
    unsigned char a[256], b[256];
    int same = 0;
    memset(a, 0, sizeof a);
    memset(b, 0, sizeof b);
    if (getentropy(a, sizeof a) == -1 && errno == ENOSYS && hyle()) {
        skipped("random numbers", "this computer has no good source");
        CHECK_ERRNO(open("/dev/urandom", O_RDONLY), ENXIO);
        return;
    }
    CHECK_IS(getentropy(b, sizeof b), 0);
    for (int i = 0; i < 256; i++) same += a[i] == b[i];
    CHECK(same < 30);  // One in 256 is the usual number.
    CHECK_IS(getentropy(a, 0), 0);
    CHECK_IS(getrandom(a, 16, 0), 16);
    CHECK_IS(getrandom(b, 16, GRND_NONBLOCK), 16);
    CHECK(memcmp(a, b, 16) != 0);
    static const char *const paths[] = {"/dev/random", "/dev/urandom"};
    for (int i = 0; i < 2; i++) {
        int fd = open(paths[i], O_RDONLY);
        CHECK(fd >= 0);
        CHECK_IS(read(fd, a, 32), 32);
        CHECK_IS(read(fd, b, 32), 32);
        CHECK(memcmp(a, b, 32) != 0);
        close(fd);
    }
}

static void the_log(void) {
    int old = setlogmask(LOG_UPTO(LOG_ERR));
    CHECK_IS(setlogmask(0), LOG_UPTO(LOG_ERR));
    CHECK_IS(setlogmask(old), LOG_UPTO(LOG_ERR));
    // On Linux, that would leave a line in the log of the user.
    if (hyle()) {
        openlog("system", LOG_PID, LOG_USER);
        syslog(LOG_INFO, "a line from the tests, number %d", 1);
        closelog();
        syslog(LOG_INFO, "and one without openlog");
        CHECK(1);
    }
}

static void messages(void) {
    char text[256] = "";
    int ends[2], saved = dup(2);
    CHECK_IS(pipe(ends), 0);
    unsetenv("MSGVERB");
    dup2(ends[1], 2);
    int result = fmtmsg(MM_PRINT, "tests:one", MM_ERROR, "it is broken", "mend it", "tests:one:1");
    dup2(saved, 2);
    close(ends[1]);
    CHECK_IS(result, MM_OK);
    CHECK(read(ends[0], text, sizeof text - 1) > 0);
    CHECK(strstr(text, "tests:one: ERROR: it is broken") == text && strstr(text, "mend it") != NULL);
}

static void words(void) {
    wordexp_t found;
    setenv("FRUIT", "ripe apple", 1);
    CHECK_IS(wordexp("one \"$FRUIT\" 'two three'", &found, 0), 0);
    CHECK_IS(found.we_wordc, 3);
    CHECK(found.we_wordc == 3 && strcmp(found.we_wordv[1], "ripe apple") == 0 &&
          strcmp(found.we_wordv[2], "two three") == 0);
    wordfree(&found);
    CHECK_IS(wordexp("$(echo x)", &found, WRDE_NOCMD), WRDE_CMDSUB);
}

int main(int argc, char **argv) {
    START("system");
    RUN(names);
    RUN(nothing_and_zeros);
    RUN(names_of_descriptors);
    RUN(random_numbers);
    RUN(the_log);
    RUN(messages);
    if (access("/bin/sh", F_OK) == 0) RUN(words);
    else skipped("wordexp", "there is no /bin/sh");
    return END();
}
