// Users, groups, and the limits of the system.

#include "check.h"
#include <grp.h>
#include <pwd.h>
#include <sys/resource.h>

static void who_am_i(void) {
    uid_t user, effective, saved;
    gid_t group, effective_group, saved_group, others[256];
    CHECK_IS(getresuid(&user, &effective, &saved), 0);
    CHECK_IS(getresgid(&group, &effective_group, &saved_group), 0);
    CHECK(user == getuid() && effective == geteuid());
    CHECK(group == getgid() && effective_group == getegid());
    int count = getgroups(0, NULL);
    CHECK(count >= 0 && count <= 256);
    CHECK_IS(getgroups(256, others), count);

    // Asking for what is so already works for everybody.
    CHECK_IS(setuid(user), 0);
    CHECK_IS(seteuid(effective), 0);
    CHECK_IS(setreuid(user, effective), 0);
    CHECK_IS(setreuid((uid_t)-1, (uid_t)-1), 0);
    CHECK_IS(setresuid(user, effective, saved), 0);
    CHECK_IS(setresuid((uid_t)-1, (uid_t)-1, (uid_t)-1), 0);
    CHECK_IS(setgid(group), 0);
    CHECK_IS(setegid(effective_group), 0);
    CHECK_IS(setregid((gid_t)-1, effective_group), 0);
    CHECK_IS(setresgid(group, (gid_t)-1, saved_group), 0);
    if (user == 0) {
        skipped("other users", "this user may become everybody");
        return;
    }
    CHECK_ERRNO(setuid(0), EPERM);
    CHECK_ERRNO(setuid(user + 1), EPERM);
    CHECK_ERRNO(seteuid(user + 1), EPERM);
    CHECK_ERRNO(setreuid(user + 1, (uid_t)-1), EPERM);
    CHECK_ERRNO(setresuid((uid_t)-1, (uid_t)-1, 0), EPERM);
    CHECK_ERRNO(setgid(0), EPERM);
    CHECK_ERRNO(setegid(0), EPERM);
    CHECK_ERRNO(setregid(0, 0), EPERM);
    CHECK_ERRNO(setresgid(0, (gid_t)-1, (gid_t)-1), EPERM);
    CHECK(getuid() == user && geteuid() == effective && getgid() == group);
}

static void the_lists(void) {
    char buffer[4096], name[256];
    struct passwd entry, *user = getpwuid(getuid()), *found;
    NEED(user != NULL);
    CHECK(user->pw_name[0] != 0 && user->pw_dir[0] == '/' && user->pw_shell != NULL);
    CHECK(user->pw_uid == getuid());
    snprintf(name, sizeof name, "%s", user->pw_name);
    user = getpwnam(name);
    CHECK(user != NULL && user->pw_uid == getuid());
    CHECK_IS(getpwuid_r(getuid(), &entry, buffer, sizeof buffer, &found), 0);
    CHECK(found == &entry && strcmp(entry.pw_name, name) == 0);
    CHECK_IS(getpwnam_r(name, &entry, buffer, sizeof buffer, &found), 0);
    CHECK(found == &entry && entry.pw_uid == getuid());
    CHECK_IS(getpwnam_r(name, &entry, buffer, 1, &found), ERANGE);
    CHECK(found == NULL);
    // Nobody with this name is no error.
    CHECK_IS(getpwnam_r("surely-nobody", &entry, buffer, sizeof buffer, &found), 0);
    CHECK(found == NULL);
    CHECK(getpwnam("surely-nobody") == NULL);
    int seen = 0, again = 0;
    setpwent();
    while ((user = getpwent()) != NULL) seen += strcmp(user->pw_name, name) == 0;
    setpwent();
    while ((user = getpwent()) != NULL) again += strcmp(user->pw_name, name) == 0;
    endpwent();
    CHECK(seen >= 1);
    CHECK_IS(again, seen);

    struct group one, *group = getgrgid(getgid()), *other;
    NEED(group != NULL);
    CHECK(group->gr_gid == getgid() && group->gr_name[0] != 0);
    snprintf(name, sizeof name, "%s", group->gr_name);
    group = getgrnam(name);
    CHECK(group != NULL && group->gr_gid == getgid());
    CHECK_IS(getgrgid_r(getgid(), &one, buffer, sizeof buffer, &other), 0);
    CHECK(other == &one && strcmp(one.gr_name, name) == 0);
    CHECK_IS(getgrnam_r(name, &one, buffer, sizeof buffer, &other), 0);
    CHECK(other == &one && one.gr_gid == getgid());
    CHECK_IS(getgrnam_r(name, &one, buffer, 1, &other), ERANGE);
    CHECK_IS(getgrnam_r("surely-nobody", &one, buffer, sizeof buffer, &other), 0);
    CHECK(other == NULL);
    seen = 0;
    setgrent();
    while ((group = getgrent()) != NULL) seen += strcmp(group->gr_name, name) == 0;
    endgrent();
    CHECK(seen >= 1);

    // The groups of a user contain the one that is asked for.
    gid_t groups[256];
    int count = 256, found_it = 0;
    user = getpwuid(getuid());
    NEED(user != NULL);
    CHECK(getgrouplist(user->pw_name, user->pw_gid, groups, &count) == count && count >= 1);
    for (int i = 0; i < count; i++) found_it += groups[i] == user->pw_gid;
    CHECK_IS(found_it, 1);
}

static void the_numbers(void) {
    struct rlimit limit;
    CHECK(sysconf(_SC_PAGESIZE) == 4096 && sysconf(_SC_PAGE_SIZE) == 4096);
    CHECK_IS(getpagesize(), 4096);
    CHECK(sysconf(_SC_OPEN_MAX) >= _POSIX_OPEN_MAX);
    CHECK(sysconf(_SC_CHILD_MAX) == -1 || sysconf(_SC_CHILD_MAX) >= _POSIX_CHILD_MAX);
    CHECK(sysconf(_SC_ARG_MAX) == -1 || sysconf(_SC_ARG_MAX) >= _POSIX_ARG_MAX);
    CHECK(sysconf(_SC_CLK_TCK) > 0);
    CHECK(sysconf(_SC_NPROCESSORS_ONLN) >= 1);
    CHECK(sysconf(_SC_IOV_MAX) >= _XOPEN_IOV_MAX);
    CHECK(sysconf(_SC_VERSION) >= 200809);
    CHECK_ERRNO(sysconf(99999), EINVAL);
    CHECK_IS(getrlimit(RLIMIT_NOFILE, &limit), 0);
    CHECK_IS(limit.rlim_cur, sysconf(_SC_OPEN_MAX));
    CHECK_IS(getrlimit(RLIMIT_STACK, &limit), 0);
    CHECK(limit.rlim_cur >= 1 << 20);
    CHECK_IS(getrlimit(RLIMIT_AS, &limit), 0);
    CHECK_IS(getrlimit(RLIMIT_CORE, &limit), 0);
    CHECK_IS(getrlimit(RLIMIT_CPU, &limit), 0);
    CHECK_IS(getrlimit(RLIMIT_DATA, &limit), 0);
    CHECK_IS(getrlimit(RLIMIT_FSIZE, &limit), 0);
    CHECK_IS(setrlimit(RLIMIT_FSIZE, &limit), 0);
    CHECK_ERRNO(getrlimit(9999, &limit), EINVAL);
    CHECK_IS(getrlimit(RLIMIT_NOFILE, &limit), 0);
    CHECK_IS(setrlimit(RLIMIT_NOFILE, &limit), 0);
    if (geteuid() != 0 && limit.rlim_max != RLIM_INFINITY) {
        limit.rlim_max++;
        CHECK_ERRNO(setrlimit(RLIMIT_NOFILE, &limit), EPERM);
    }

    char path[256];
    size_t length = confstr(_CS_PATH, path, sizeof path);
    CHECK(length > 1 && length <= sizeof path && strlen(path) + 1 == length);
    CHECK_IS(confstr(_CS_PATH, NULL, 0), length);
    CHECK(confstr(99999, path, sizeof path) == 0 && errno == EINVAL);
}

static void priorities(void) {
    errno = 0;
    int priority = getpriority(PRIO_PROCESS, 0), error = errno;
    CHECK_IS(error, 0);
    CHECK_IS(setpriority(PRIO_PROCESS, 0, priority), 0);
    CHECK_IS(nice(0), priority);
    CHECK_ERRNO(getpriority(99, 0), EINVAL);
}

static void the_mask(void) {
    mode_t old = umask(027);
    CHECK_IS(umask(022), 027);
    CHECK_IS(umask(old), 022);
    // A child has the same one.
    umask(077);
    pid_t pid = child();
    if (pid == 0) _exit(umask(0) == 077 ? 0 : 1);
    CHECK_IS(end_of(pid), 0);
    CHECK_IS(umask(0), 077);
}

int main(int argc, char **argv) {
    START("limits");
    RUN(who_am_i);
    RUN(the_lists);
    RUN(the_numbers);
    RUN(priorities);
    RUN(the_mask);
    return END();
}
