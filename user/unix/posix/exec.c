// `exec` and `posix_spawn`: words, environment, and what a new program keeps from the old one.
//
// There may be no other program, so this one starts itself again. The first word then says what it
// has to do. It begins with `+`.

#include "check.h"
#include <spawn.h>
#include <sys/time.h>

extern char **environ;

static volatile sig_atomic_t heard;

static void hear(int signal) { heard = signal; }

static int number(const char *text) { return (int)strtol(text, NULL, 10); }

// What the program does when a test has started it. Returns its exit code.
static int started_again(int argc, char **argv) {
    const char *task = argv[1] + 1;
    if (strcmp(task, "code") == 0) return number(argv[2]);
    if (strcmp(task, "words") == 0) {
        // Prints all words behind the first two, each with its length.
        for (int i = 2; i < argc; i++) printf("%zu:%s|", strlen(argv[i]), argv[i]);
        fflush(stdout);
        return argc - 2;
    }
    if (strcmp(task, "environment") == 0) {
        int count = 0;
        for (char **e = environ; *e != NULL; e++, count++) printf("%s|", *e);
        fflush(stdout);
        return count;
    }
    if (strcmp(task, "long") == 0) return strlen(argv[2]) == 100000 && argc == 4 ? 0 : 1;
    if (strcmp(task, "open") == 0) return fcntl(number(argv[2]), F_GETFD) == -1 ? 1 : 0;
    if (strcmp(task, "read") == 0) {
        char c = 0;
        return read(number(argv[2]), &c, 1) == 1 ? c : 0;
    }
    if (strcmp(task, "identity") == 0)
        return getpid() == number(argv[2]) && getppid() == number(argv[3]) &&
               getpgrp() == number(argv[4]) && getsid(0) == number(argv[5]) ? 0 : 1;
    if (strcmp(task, "here") == 0) return access(argv[2], F_OK) == 0 ? 0 : 1;
    if (strcmp(task, "group") == 0) return getpgrp() == getpid() ? 0 : 1;
    if (strcmp(task, "in-group") == 0) return getpgrp() == number(argv[2]) ? 0 : 1;
    if (strcmp(task, "signals") == 0) {
        // Bit 0: SIGUSR1 is ignored. Bit 1: SIGUSR2 is as usual. Bit 2: SIGTERM is blocked.
        // Bit 3: SIGTERM waits. Bit 4: SIGHUP is blocked.
        struct sigaction one, two;
        sigset_t blocked, pending;
        sigaction(SIGUSR1, NULL, &one);
        sigaction(SIGUSR2, NULL, &two);
        sigprocmask(SIG_BLOCK, NULL, &blocked);
        sigpending(&pending);
        return (one.sa_handler == SIG_IGN) | (two.sa_handler == SIG_DFL) << 1 |
               (sigismember(&blocked, SIGTERM) == 1) << 2 |
               (sigismember(&pending, SIGTERM) == 1) << 3 | (sigismember(&blocked, SIGHUP) == 1) << 4;
    }
    if (strcmp(task, "alarm") == 0) {
        double before = now();
        signal(SIGALRM, hear);
        while (!heard && now() - before < 3) rest(10);
        return heard ? 0 : 1;
    }
    if (strcmp(task, "wait") == 0) return end_of(number(argv[2]));
    if (strcmp(task, "print") == 0) {
        fputs(argv[2], stdout);
        fputs(argv[3], stderr);
        fflush(stdout);
        return 0;
    }
    return 99;
}

// Runs this program again with some words and returns its exit code.
#define AGAIN(...) again((char *[]){self, __VA_ARGS__, NULL})
static int again(char **words) {
    pid_t pid = child();
    if (pid == 0) {
        alarm(8);
        execv(self, words);
        _exit(98);
    }
    return end_of(pid);
}

// The same, and stores what the program prints.
static char printed[4096];
static int again_printed(char **words, char **environment) {
    int ends[2];
    size_t length = 0;
    ssize_t n;
    if (pipe(ends) == -1) return -1;
    pid_t pid = child();
    if (pid == 0) {
        dup2(ends[1], 1);
        close(ends[0]), close(ends[1]);
        execve(self, words, environment);
        _exit(98);
    }
    close(ends[1]);
    while ((n = read(ends[0], printed + length, sizeof printed - 1 - length)) > 0) length += (size_t)n;
    printed[length] = 0;
    close(ends[0]);
    return end_of(pid);
}

static char *decimal(long value) {
    static char texts[8][24];
    static int next;
    char *text = texts[next++ % 8];
    snprintf(text, sizeof *texts, "%ld", value);
    return text;
}

static void words(void) {
    char *many[203];
    CHECK_IS(AGAIN("+code", "42"), 42);
    CHECK_IS(again_printed((char *[]){"x", "+words", "a", "", "b c", "\n\"$*", "\303\244", NULL},
                           environ), 5);
    CHECK(strcmp(printed, "1:a|0:|3:b c|4:\n\"$*|2:\303\244|") == 0);
    many[0] = self;
    many[1] = "+words";
    for (int i = 2; i < 202; i++) many[i] = "word";
    many[202] = NULL;
    CHECK_IS(again_printed(many, environ), 200);
    CHECK_IS(strlen(printed), 200 * 7);
    static char large[100001];
    memset(large, 'x', 100000);
    CHECK_IS(AGAIN("+long", large, "end"), 0);
}

static void environment(void) {
    CHECK_IS(again_printed((char *[]){"x", "+environment", NULL},
                           (char *[]){"A=1", "EMPTY=", "LONG=a=b c", NULL}), 3);
    CHECK(strcmp(printed, "A=1|EMPTY=|LONG=a=b c|") == 0);
    CHECK_IS(again_printed((char *[]){"x", "+environment", NULL}, (char *[]){NULL}), 0);
    // `execv` passes on what `setenv` has changed.
    CHECK_IS(clearenv(), 0);
    CHECK_IS(setenv("NEW", "value", 1), 0);
    CHECK_IS(again_printed((char *[]){"x", "+environment", NULL}, environ), 1);
    CHECK(strcmp(printed, "NEW=value|") == 0);
}

// Each of the other functions with `exec` in its name.
static void relatives(void) {
    char folder[4200], *slash;
    snprintf(folder, sizeof folder, "%s", self);
    slash = strrchr(folder, '/');
    NEED(slash != NULL);
    *slash = 0;
    const char *name = slash + 1;
    for (int way = 0; way < 6; way++) {
        pid_t pid = child();
        if (pid == 0) {
            char path[4300];
            snprintf(path, sizeof path, "/nowhere:/tmp:%s", folder);
            setenv("PATH", path, 1);
            char *all[] = {"x", "+code", "21", NULL}, *none[] = {NULL};
            if (way == 0) execl(self, "x", "+code", "21", (char *)NULL);
            if (way == 1) execle(self, "x", "+code", "21", (char *)NULL, none);
            if (way == 2) execlp(name, "x", "+code", "21", (char *)NULL);
            if (way == 3) execvp(name, all);
            if (way == 4) execvp(self, all);
            if (way == 5) fexecve(open(self, O_RDONLY | O_CLOEXEC), all, environ);
            _exit(98);
        }
        CHECK_IS(end_of(pid), 21);
    }
}

static void failures(void) {
    char *all[] = {"x", "wrong", NULL};
    int fd = open("/dev/null", O_RDONLY | O_CLOEXEC);
    CHECK_IS(make_file("text", "this is no program\n"), 0);
    CHECK_IS(chmod("text", 0755), 0);
    CHECK_IS(make_file("empty", ""), 0);
    CHECK_IS(chmod("empty", 0755), 0);
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_ERRNO(execv("missing", all), ENOENT);
    CHECK_ERRNO(execv("", all), ENOENT);
    CHECK_ERRNO(execv("text/x", all), ENOTDIR);
    CHECK_ERRNO(execv("d", all), EACCES);
    CHECK_ERRNO(execv("text", all), ENOEXEC);
    CHECK_ERRNO(execv("empty", all), ENOEXEC);
    CHECK_ERRNO(execv("/dev/null", all), EACCES);
    CHECK_ERRNO(fexecve(200, all, environ), EBADF);
    setenv("PATH", "/nowhere:/tmp", 1);
    CHECK_ERRNO(execvp("surely-missing", all), ENOENT);
    CHECK_ERRNO(execvp("", all), ENOENT);

    // 100 MB of words are too many everywhere. They are all the same one.
    static char large[100001], *too_many[1002];
    memset(large, 'x', 100000);
    for (int i = 0; i < 1000; i++) too_many[i] = large;
    CHECK_ERRNO(execv(self, too_many), E2BIG);

    // After a failure, the program goes on as before.
    CHECK_IS(fcntl(fd, F_GETFD), FD_CLOEXEC);
}

static void what_stays(void) {
    char text[8];
    CHECK_IS(make_file("a", "0123456789"), 0);
    int fd = open("a", O_RDONLY), closing = open("a", O_RDONLY | O_CLOEXEC);
    NEED(fd >= 0 && closing >= 0);
    CHECK_IS(AGAIN("+open", decimal(fd)), 0);
    CHECK_IS(AGAIN("+open", decimal(closing)), 1);
    CHECK_IS(read(fd, text, 3), 3);
    CHECK_IS(AGAIN("+read", decimal(fd)), '3');
    CHECK_IS(lseek(fd, 0, SEEK_CUR), 4);

    int ends[2];
    CHECK_IS(pipe(ends), 0);
    CHECK_IS(write(ends[1], "p", 1), 1);
    CHECK_IS(AGAIN("+read", decimal(ends[0])), 'p');

    pid_t me = getpid(), pid = child();
    if (pid == 0) {
        execl(self, "x", "+identity", decimal(getpid()), decimal(me), decimal(getpgrp()),
              decimal(getsid(0)), (char *)NULL);
        _exit(98);
    }
    CHECK_IS(end_of(pid), 0);
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(chdir("d"), 0);
    CHECK_IS(AGAIN("+here", "../a"), 0);
    CHECK_IS(chdir(".."), 0);

    // The children of the old program are those of the new one.
    pid = child();
    if (pid == 0) {
        pid_t below = child();
        if (below == 0) {
            rest(30);
            _exit(17);
        }
        execl(self, "x", "+wait", decimal(below), (char *)NULL);
        _exit(98);
    }
    CHECK_IS(end_of(pid), 17);
}

static void what_stays_of_signals(void) {
    pid_t pid = child();
    if (pid == 0) {
        sigset_t set;
        sigemptyset(&set);
        sigaddset(&set, SIGTERM);
        signal(SIGUSR1, SIG_IGN);
        signal(SIGUSR2, hear);
        signal(SIGTERM, hear);
        sigprocmask(SIG_BLOCK, &set, NULL);
        raise(SIGTERM);
        execl(self, "x", "+signals", (char *)NULL);
        _exit(98);
    }
    // Ignored stays ignored, a handler is gone, and blocked signals still wait.
    CHECK_IS(end_of(pid), 1 + 2 + 4 + 8);
    CHECK_IS(AGAIN("+signals"), 2);

    // The alarm goes on too. A handler that is set too late would mean the end by SIGALRM.
    pid = child();
    if (pid == 0) {
        struct itimerval soon = {{0, 0}, {0, 400000}};
        setitimer(ITIMER_REAL, &soon, NULL);
        execl(self, "x", "+alarm", (char *)NULL);
        _exit(98);
    }
    CHECK_IS(end_of(pid), 0);
}

// The line after `#!`. POSIX leaves open what it means, and Hyle does what Linux does.
static void scripts(void) {
    char text[4400], *all[] = {"zero", "one", "two", NULL};
    snprintf(text, sizeof text, "#!%s +words\nand the rest\n", self);
    if (strlen(self) > 200) {
        skipped("scripts", "the path of this program is too long");
        return;
    }
    CHECK_IS(make_file("script", text), 0);
    CHECK_IS(chmod("script", 0755), 0);
    for (int way = 0; way < 2; way++) {
        int ends[2];
        CHECK_IS(pipe(ends), 0);
        pid_t pid = child();
        if (pid == 0) {
            dup2(ends[1], 1);
            if (way == 0) execv("./script", all);
            snprintf(text, sizeof text, "/nowhere:.");
            setenv("PATH", text, 1);
            execvp("script", all);
            _exit(errno == EACCES ? 97 : 98);
        }
        close(ends[1]);
        ssize_t length = read(ends[0], text, sizeof text - 1);
        int end = end_of(pid);
        close(ends[0]);
        if (end == 97 && !hyle()) {
            skipped("scripts", "nothing can be started from /tmp here");
            return;
        }
        text[length > 0 ? length : 0] = 0;
        CHECK_IS(end, 3);
        CHECK(strcmp(text, "8:./script|3:one|3:two|") == 0);
    }
    // Everything behind the path is one word, without the spaces around it.
    snprintf(text, sizeof text, "#! %s  two words \n", self);
    CHECK_IS(make_file("script", text), 0);
    pid_t pid = child();
    if (pid == 0) {
        execv("./script", all);
        _exit(98);
    }
    CHECK_IS(end_of(pid), 96);
    CHECK_IS(make_file("script", "#!/nowhere/at/all\n"), 0);
    CHECK_ERRNO(execv("./script", all), ENOENT);
}

// ---- posix_spawn ----

static pid_t spawned;

// Runs this program with `posix_spawn` and returns its exit code, or 1,000 and the error.
// POSIX lets an error of the new program show as the exit code 127 too.
static int spawn(posix_spawn_file_actions_t *actions, posix_spawnattr_t *attributes, char **words) {
    int error = posix_spawn(&spawned, self, actions, attributes, words, environ);
    if (error != 0) return 1000 + error;
    return end_of(spawned);
}
#define SPAWN(actions, attributes, ...) \
    spawn(actions, attributes, (char *[]){"x", __VA_ARGS__, NULL})

static void spawning(void) {
    pid_t pid = 0;
    char *all[] = {"x", "+code", "12", NULL};
    CHECK_IS(posix_spawn(&pid, self, NULL, NULL, all, environ), 0);
    CHECK(pid > 0);
    CHECK_IS(end_of(pid), 12);
    CHECK_IS(posix_spawn(NULL, self, NULL, NULL, all, environ), 0);
    CHECK(wait(NULL) > 0);
    int error = posix_spawn(&pid, "missing", NULL, NULL, all, environ);
    CHECK(error == ENOENT || (error == 0 && end_of(pid) == 127));
    CHECK_ERRNO(wait(NULL), ECHILD);

    char folder[4200], path[4300];
    snprintf(folder, sizeof folder, "%s", self);
    char *slash = strrchr(folder, '/');
    NEED(slash != NULL);
    *slash = 0;
    snprintf(path, sizeof path, "/nowhere:%s", folder);
    setenv("PATH", path, 1);
    CHECK_IS(posix_spawnp(&pid, slash + 1, NULL, NULL, all, environ), 0);
    CHECK_IS(end_of(pid), 12);
    error = posix_spawnp(&pid, "surely-missing", NULL, NULL, all, environ);
    CHECK(error == ENOENT || (error == 0 && end_of(pid) == 127));

    int right = 0;
    for (int i = 0; i < 20; i++) right += SPAWN(NULL, NULL, "+code", decimal(i)) == i;
    CHECK_IS(right, 20);

    // It takes the environment that it gets, and descriptors as `exec` does.
    int fd = open("/dev/null", O_RDONLY), closing = open("/dev/null", O_RDONLY | O_CLOEXEC);
    CHECK_IS(SPAWN(NULL, NULL, "+open", decimal(fd)), 0);
    CHECK_IS(SPAWN(NULL, NULL, "+open", decimal(closing)), 1);
    char *environment_words[] = {"x", "+environment", NULL}, *two[] = {"A=1", "B=2", NULL};
    posix_spawn_file_actions_t quiet;
    CHECK_IS(posix_spawn_file_actions_init(&quiet), 0);
    CHECK_IS(posix_spawn_file_actions_addopen(&quiet, 1, "/dev/null", O_WRONLY, 0), 0);
    CHECK_IS(posix_spawn(&pid, self, &quiet, NULL, environment_words, two), 0);
    CHECK_IS(end_of(pid), 2);
    CHECK_IS(posix_spawn_file_actions_destroy(&quiet), 0);
}

static void spawning_with_actions(void) {
    posix_spawn_file_actions_t actions;
    CHECK_IS(make_file("in", "K"), 0);
    int in = open("in", O_RDONLY), closing = open("in", O_RDONLY | O_CLOEXEC);
    CHECK_IS(posix_spawn_file_actions_init(&actions), 0);
    // They happen in this order.
    CHECK_IS(posix_spawn_file_actions_addopen(&actions, 1, "out", O_WRONLY | O_CREAT | O_TRUNC, 0644), 0);
    CHECK_IS(posix_spawn_file_actions_adddup2(&actions, 1, 2), 0);
    CHECK_IS(posix_spawn_file_actions_addclose(&actions, in), 0);
    CHECK_IS(SPAWN(&actions, NULL, "+print", "to 1, ", "to 2"), 0);
    // Both have one position, so nothing is overwritten.
    CHECK(file_is("out", "to 2to 1, ") || file_is("out", "to 1, to 2"));
    CHECK_IS(SPAWN(&actions, NULL, "+open", decimal(in)), 1);
    CHECK_IS(fcntl(in, F_GETFD), 0);
    CHECK_IS(posix_spawn_file_actions_destroy(&actions), 0);

    CHECK_IS(posix_spawn_file_actions_init(&actions), 0);
    CHECK_IS(posix_spawn_file_actions_adddup2(&actions, in, 60), 0);
    CHECK_IS(SPAWN(&actions, NULL, "+read", "60"), 'K');
    // `adddup2` with twice the same number takes FD_CLOEXEC away.
    CHECK_IS(posix_spawn_file_actions_adddup2(&actions, closing, closing), 0);
    CHECK_IS(SPAWN(&actions, NULL, "+open", decimal(closing)), 0);
    CHECK_IS(posix_spawn_file_actions_destroy(&actions), 0);

    // An action that fails is an error of `posix_spawn`, and the program never begins.
    CHECK_IS(posix_spawn_file_actions_init(&actions), 0);
    CHECK_IS(posix_spawn_file_actions_addopen(&actions, 0, "missing", O_RDONLY, 0), 0);
    int end = SPAWN(&actions, NULL, "+code", "1");
    CHECK(end == 1000 + ENOENT || end == 127);
    CHECK_IS(posix_spawn_file_actions_addclose(&actions, -1), EBADF);
    CHECK_IS(posix_spawn_file_actions_adddup2(&actions, -1, 1), EBADF);
    CHECK_IS(posix_spawn_file_actions_addopen(&actions, -1, "x", 0, 0), EBADF);
    CHECK_IS(posix_spawn_file_actions_destroy(&actions), 0);

    // Going to another folder first.
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(make_file("d/mark", ""), 0);
    int folder = open("d", O_RDONLY | O_DIRECTORY);
    for (int way = 0; way < 2; way++) {
        CHECK_IS(posix_spawn_file_actions_init(&actions), 0);
#ifdef LIBRARY_OF_HYLE
        CHECK_IS(way == 0 ? posix_spawn_file_actions_addchdir(&actions, "d")
                          : posix_spawn_file_actions_addfchdir(&actions, folder), 0);
#else
        CHECK_IS(way == 0 ? posix_spawn_file_actions_addchdir_np(&actions, "d")
                          : posix_spawn_file_actions_addfchdir_np(&actions, folder), 0);
#endif
        CHECK_IS(SPAWN(&actions, NULL, "+here", "mark"), 0);
        CHECK_IS(posix_spawn_file_actions_destroy(&actions), 0);
    }
    CHECK_IS(access("mark", F_OK), -1);
}

static void spawning_with_attributes(void) {
    posix_spawnattr_t attributes;
    sigset_t set, got;
    short flags;
    pid_t group;
    CHECK_IS(posix_spawnattr_init(&attributes), 0);
    CHECK_IS(posix_spawnattr_getflags(&attributes, &flags), 0);
    CHECK_IS(flags, 0);
    CHECK_IS(SPAWN(NULL, &attributes, "+in-group", decimal(getpgrp())), 0);

    CHECK_IS(posix_spawnattr_setflags(&attributes, POSIX_SPAWN_SETPGROUP), 0);
    CHECK_IS(posix_spawnattr_getflags(&attributes, &flags), 0);
    CHECK_IS(flags, POSIX_SPAWN_SETPGROUP);
    CHECK_IS(posix_spawnattr_setpgroup(&attributes, 0), 0);
    CHECK_IS(SPAWN(NULL, &attributes, "+group"), 0);
    pid_t leader = child();
    if (leader == 0) pause();
    CHECK_IS(setpgid(leader, 0), 0);
    CHECK_IS(posix_spawnattr_setpgroup(&attributes, leader), 0);
    CHECK_IS(posix_spawnattr_getpgroup(&attributes, &group), 0);
    CHECK_IS(group, leader);
    CHECK_IS(SPAWN(NULL, &attributes, "+in-group", decimal(leader)), 0);
    kill(leader, SIGKILL);
    CHECK_IS(end_of(leader), KILLED(SIGKILL));

    // Blocked, ignored and usual signals.
    signal(SIGUSR1, SIG_IGN);
    signal(SIGUSR2, hear);
    sigemptyset(&set);
    sigaddset(&set, SIGHUP);
    sigprocmask(SIG_BLOCK, &set, NULL);
    CHECK_IS(posix_spawnattr_setflags(&attributes, 0), 0);
    CHECK_IS(SPAWN(NULL, &attributes, "+signals"), 1 + 2 + 16);
    CHECK_IS(posix_spawnattr_setflags(&attributes, POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETSIGDEF), 0);
    sigemptyset(&set);
    sigaddset(&set, SIGTERM);
    CHECK_IS(posix_spawnattr_setsigmask(&attributes, &set), 0);
    CHECK_IS(posix_spawnattr_getsigmask(&attributes, &got), 0);
    CHECK(sigismember(&got, SIGTERM) == 1 && sigismember(&got, SIGHUP) == 0);
    sigemptyset(&set);
    sigaddset(&set, SIGUSR1);
    CHECK_IS(posix_spawnattr_setsigdefault(&attributes, &set), 0);
    CHECK_IS(posix_spawnattr_getsigdefault(&attributes, &got), 0);
    CHECK(sigismember(&got, SIGUSR1) == 1 && sigismember(&got, SIGTERM) == 0);
    CHECK_IS(SPAWN(NULL, &attributes, "+signals"), 2 + 4);
    CHECK_IS(posix_spawnattr_setflags(&attributes, POSIX_SPAWN_RESETIDS), 0);
    CHECK_IS(SPAWN(NULL, &attributes, "+code", "3"), 3);
    CHECK_IS(posix_spawnattr_destroy(&attributes), 0);
    // The parent keeps its own settings.
    CHECK_IS(sigprocmask(SIG_BLOCK, NULL, &got), 0);
    CHECK(sigismember(&got, SIGHUP) == 1 && sigismember(&got, SIGTERM) == 0);
}

// ---- What needs /bin/sh ----

static void with_a_shell(void) {
    char text[64] = "";
    int status = system("exit 6");
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 6);
    CHECK(system(NULL) != 0);
    FILE *file = popen("echo from the shell", "r");
    NEED(file != NULL);
    CHECK(fgets(text, sizeof text, file) != NULL && strcmp(text, "from the shell\n") == 0);
    CHECK_IS(pclose(file), 0);
    file = popen("read a; test \"$a\" = word; exit $?", "w");
    NEED(file != NULL);
    CHECK(fputs("word\n", file) >= 0);
    CHECK_IS(pclose(file), 0);
    // `execvp` starts a shell for a file that is no program. `execv` does not. `musl` alone lacks it.
#ifndef PLAIN_MUSL
    CHECK_IS(make_file("plain", "exit 5\n"), 0);
    CHECK_IS(chmod("plain", 0755), 0);
    pid_t pid = child();
    if (pid == 0) {
        execlp("./plain", "plain", (char *)NULL);
        _exit(98);
    }
    CHECK_IS(end_of(pid), 5);
#endif
}

int main(int argc, char **argv) {
    // The name `x` is no path, and nothing needs `self` then.
    if (argc > 1 && argv[1][0] == '+') return started_again(argc, argv);
    // The last case of `scripts` starts it with two words in one.
    if (argc > 1 && strcmp(argv[1], "two words") == 0) return 96;
    if (argc > 1) return started_wrongly();
    START("exec");
    enter_folder("/tmp");
    RUN_IN_FOLDER(words);
    RUN_IN_FOLDER(environment);
    RUN_IN_FOLDER(relatives);
    RUN_IN_FOLDER(failures);
    RUN_IN_FOLDER(what_stays);
    RUN_IN_FOLDER(what_stays_of_signals);
    RUN_IN_FOLDER(scripts);
    RUN_IN_FOLDER(spawning);
    RUN_IN_FOLDER(spawning_with_actions);
    RUN_IN_FOLDER(spawning_with_attributes);
    if (access("/bin/sh", F_OK) == 0) RUN_IN_FOLDER(with_a_shell);
    else skipped("system, popen, execlp of a text", "there is no /bin/sh");
    return END();
}
