// Folders, links, `rename`, the functions with `at` in their name, and what file systems say.
//
// All cases run twice: in `/tmp`, and in the current folder, which is on the disk in Hyle.

#include "check.h"
#include <ftw.h>
#include <glob.h>
#include <sys/statvfs.h>
#include <sys/vfs.h>

static int entries = 50;  // How many files the case `many_entries` makes.

static int exists(const char *path) {
    struct stat about;
    return lstat(path, &about) == 0;
}

static ino_t number_of(const char *path) {
    struct stat about;
    return lstat(path, &about) == 0 ? about.st_ino : 0;
}

static void make_and_remove(void) {
    struct stat about;
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(stat("d", &about), 0);
    CHECK(S_ISDIR(about.st_mode));
    CHECK_IS(mkdir("d/e/", 0755), 0);
    CHECK_IS(stat("d/e/", &about), 0);
    CHECK_IS(make_file("f", "x"), 0);
    CHECK_IS(symlink("nowhere", "dangling"), 0);
    CHECK_IS(symlink("d/e", "link"), 0);
    CHECK_ERRNO(mkdir("d", 0755), EEXIST);
    CHECK_ERRNO(mkdir("f", 0755), EEXIST);
    CHECK_ERRNO(mkdir("dangling", 0755), EEXIST);
    CHECK_ERRNO(mkdir(".", 0755), EEXIST);
    CHECK_ERRNO(mkdir("", 0755), ENOENT);
    CHECK_ERRNO(mkdir("missing/x", 0755), ENOENT);
    CHECK_ERRNO(mkdir("f/x", 0755), ENOTDIR);
    CHECK(rmdir("d") == -1 && (errno == ENOTEMPTY || errno == EEXIST));
    CHECK_ERRNO(rmdir("f"), ENOTDIR);
    CHECK_ERRNO(rmdir("link"), ENOTDIR);
    CHECK_ERRNO(rmdir("missing"), ENOENT);
    CHECK_ERRNO(rmdir("d/."), EINVAL);
    CHECK_IS(rmdir("d/e"), 0);
    CHECK_IS(rmdir("d"), 0);
    CHECK_ERRNO(stat("d", &about), ENOENT);
}

static void listing(void) {
    struct stat about;
    int dots = 0, a = 0, d = 0, l = 0, others = 0;
    CHECK_IS(make_file("a", "x"), 0);
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(symlink("a", "l"), 0);
    DIR *folder = opendir(".");
    NEED(folder != NULL);
    struct dirent *entry;
    while (errno = 0, (entry = readdir(folder)) != NULL) {
        const char *name = entry->d_name;
        if (strcmp(name, ".") == 0 || strcmp(name, "..") == 0) {
            dots++;
        } else if (strcmp(name, "a") == 0) {
            a++;
            CHECK_IS(entry->d_ino, number_of("a"));
            CHECK(entry->d_type == DT_REG || entry->d_type == DT_UNKNOWN);
        } else if (strcmp(name, "d") == 0) {
            d++;
            CHECK_IS(entry->d_ino, number_of("d"));
            CHECK(entry->d_type == DT_DIR || entry->d_type == DT_UNKNOWN);
        } else if (strcmp(name, "l") == 0) {
            l++;
            CHECK_IS(entry->d_ino, number_of("l"));
            CHECK(entry->d_type == DT_LNK || entry->d_type == DT_UNKNOWN);
        } else {
            others++;
        }
    }
    int end = errno;
    CHECK_IS(end, 0);
    CHECK_IS(dots, 2);
    CHECK(a == 1 && d == 1 && l == 1 && others == 0);

    // After `rewinddir`, the folder is read again.
    CHECK_IS(make_file("late", ""), 0);
    rewinddir(folder);
    others = 0;
    while ((entry = readdir(folder)) != NULL) others++;
    CHECK_IS(others, 6);

    // `telldir` and `seekdir` lead back to the same entry.
    rewinddir(folder);
    for (int i = 0; i < 3; i++) (void)readdir(folder);
    long where = telldir(folder);
    char name[256] = "";
    entry = readdir(folder);
    if (entry != NULL) snprintf(name, sizeof name, "%s", entry->d_name);
    while (readdir(folder) != NULL) {}
    seekdir(folder, where);
    entry = readdir(folder);
    CHECK(entry != NULL && strcmp(name, entry->d_name) == 0);

    int fd = dirfd(folder);
    CHECK_IS(fstat(fd, &about), 0);
    CHECK_IS(about.st_ino, number_of("."));
    CHECK_IS(fcntl(fd, F_GETFD), FD_CLOEXEC);
    CHECK_IS(closedir(folder), 0);
    CHECK_ERRNO(fcntl(fd, F_GETFD), EBADF);

    fd = open("d", O_RDONLY | O_DIRECTORY);
    folder = fdopendir(fd);
    NEED(folder != NULL);
    others = 0;
    while ((entry = readdir(folder)) != NULL) others++;
    CHECK_IS(others, 2);
    CHECK_IS(closedir(folder), 0);

    CHECK(opendir("missing") == NULL && errno == ENOENT);
    CHECK(opendir("a") == NULL && errno == ENOTDIR);
    CHECK(opendir("") == NULL && errno == ENOENT);
    CHECK(fdopendir(-1) == NULL && errno == EBADF);
    fd = open("a", O_RDONLY);
    CHECK(fdopendir(fd) == NULL && errno == ENOTDIR);
    close(fd);
}

static int not_hidden(const struct dirent *entry) { return entry->d_name[0] != '.'; }

// Each of many entries is found exactly once, also with the older `readdir_r`.
static void many_entries(void) {
    char name[80], seen[200] = {0};
    int right = 0, once = 0;
    for (int i = 0; i < entries; i++) {
        snprintf(name, sizeof name, "%03d-a-name-that-is-long-enough-to-fill-the-room-for-entries", i);
        int fd = open(name, O_WRONLY | O_CREAT, 0644);
        right += fd >= 0;
        close(fd);
    }
    CHECK_IS(right, entries);
    DIR *folder = opendir(".");
    NEED(folder != NULL);
    struct dirent *entry;
    while ((entry = readdir(folder)) != NULL)
        if (entry->d_name[0] != '.') seen[atoi(entry->d_name)]++;
    for (int i = 0; i < entries; i++) once += seen[i] == 1;
    CHECK_IS(once, entries);

#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wdeprecated-declarations"
    struct dirent space, *result;
    rewinddir(folder);
    once = 0;
    while (readdir_r(folder, &space, &result) == 0 && result != NULL) once++;
    CHECK_IS(once, entries + 2);
#pragma GCC diagnostic pop
    closedir(folder);

    struct dirent **list = NULL;
    int count = scandir(".", &list, not_hidden, alphasort), sorted = 0;
    CHECK_IS(count, entries);
    for (int i = 0; i < count; i++) {
        sorted += atoi(list[i]->d_name) == i;
        free(list[i]);
    }
    free(list);
    CHECK_IS(sorted, entries);

    // A program may remove what it has read, and still finds all the others.
    folder = opendir(".");
    NEED(folder != NULL);
    right = 0;
    while ((entry = readdir(folder)) != NULL)
        if (entry->d_name[0] != '.') right += unlink(entry->d_name) == 0;
    closedir(folder);
    CHECK_IS(right, entries);
}

static void listing_as_bytes(void) {
#ifndef __GLIBC__
    char buffer[2048];
    int fd, count = 0;
    CHECK_IS(make_file("a", ""), 0);
    CHECK_IS(make_file("b", ""), 0);
    fd = open(".", O_RDONLY | O_DIRECTORY);
    NEED(fd >= 0);
    ssize_t length;
    while ((length = posix_getdents(fd, buffer, sizeof buffer, 0)) > 0)
        for (ssize_t at = 0; at < length; count++)
            at += ((struct posix_dent *)(void *)(buffer + at))->d_reclen;
    CHECK_IS(length, 0);
    CHECK_IS(count, 4);
    close(fd);
#endif
}

static void the_current_folder(void) {
    char before[4096], here[4096], wanted[4200], small[2];
    CHECK(getcwd(before, sizeof before) == before);
    CHECK_IS(before[0], '/');
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(mkdir("d/e", 0755), 0);
    CHECK_IS(make_file("f", "x"), 0);
    CHECK_IS(symlink("d/e", "link"), 0);
    CHECK_IS(chdir("d"), 0);
    snprintf(wanted, sizeof wanted, "%s/d", before);
    CHECK(getcwd(here, sizeof here) != NULL && strcmp(here, wanted) == 0);
    CHECK_IS(make_file("inside", "x"), 0);
    CHECK(exists("../d/inside"));
    CHECK_IS(chdir(".."), 0);
    CHECK(getcwd(here, sizeof here) != NULL && strcmp(here, before) == 0);
    // Through a link, `getcwd` names the place to which it leads.
    CHECK_IS(chdir("link"), 0);
    snprintf(wanted, sizeof wanted, "%s/d/e", before);
    CHECK(getcwd(here, sizeof here) != NULL && strcmp(here, wanted) == 0);
    CHECK(getcwd(small, sizeof small) == NULL && errno == ERANGE);
    CHECK(getcwd(small, 0) == NULL && errno == EINVAL);
    CHECK_IS(chdir(before), 0);

    int fd = open("d", O_RDONLY), file = open("f", O_RDONLY);
    CHECK_IS(fchdir(fd), 0);
    CHECK(exists("inside"));
    CHECK_IS(chdir(before), 0);
    CHECK_ERRNO(fchdir(file), ENOTDIR);
    CHECK_ERRNO(fchdir(-1), EBADF);
    CHECK_ERRNO(chdir("f"), ENOTDIR);
    CHECK_ERRNO(chdir("missing"), ENOENT);
    CHECK_ERRNO(chdir(""), ENOENT);
    CHECK(getcwd(here, sizeof here) != NULL && strcmp(here, before) == 0);

    // A child begins in the same folder, and going elsewhere does not move its parent.
    CHECK_IS(chdir("d"), 0);
    pid_t pid = child();
    if (pid == 0) _exit(exists("inside") && chdir("/") == 0 && exists("tmp") ? 0 : 1);
    CHECK_IS(end_of(pid), 0);
    CHECK(exists("inside"));

    // There is nothing above the top.
    CHECK_IS(chdir("/.."), 0);
    CHECK(getcwd(here, sizeof here) != NULL && strcmp(here, "/") == 0);
    CHECK(exists("/../../tmp"));
    close(fd);
    close(file);
}

static void links(void) {
    char text[64], long_path[64];
    struct stat about;
    CHECK_IS(make_file("a", "target"), 0);
    CHECK_IS(symlink("a", "l"), 0);
    CHECK_IS(readlink("l", text, sizeof text), 1);
    CHECK_IS(text[0], 'a');
    CHECK(file_is("l", "target"));
    CHECK_IS(lstat("l", &about), 0);
    CHECK(S_ISLNK(about.st_mode));
    CHECK_IS(about.st_size, 1);
    CHECK_IS(stat("l", &about), 0);
    CHECK(S_ISREG(about.st_mode));
    CHECK_IS(fstatat(AT_FDCWD, "l", &about, AT_SYMLINK_NOFOLLOW), 0);
    CHECK(S_ISLNK(about.st_mode));

    // The text of a link is not cut at 0, and a small buffer gets its beginning.
    CHECK_IS(symlink("some/long/target", "m"), 0);
    memset(text, '#', sizeof text);
    CHECK_IS(readlink("m", text, 4), 4);
    CHECK(memcmp(text, "some#", 5) == 0);
    CHECK_IS(readlink("m", text, sizeof text), 16);
    CHECK_IS(text[16], '#');
    CHECK_ERRNO(stat("m", &about), ENOENT);
    CHECK_ERRNO(readlink("a", text, sizeof text), EINVAL);
    CHECK_ERRNO(readlink("missing", text, sizeof text), ENOENT);
    CHECK_ERRNO(readlink("a/x", text, sizeof text), ENOTDIR);
    CHECK_ERRNO(symlink("x", "a"), EEXIST);
    CHECK_ERRNO(symlink("x", "m"), EEXIST);
    CHECK_ERRNO(symlink("x", "missing/l"), ENOENT);

    // `unlink` removes the link, and not its target.
    CHECK_IS(unlink("l"), 0);
    CHECK(file_is("a", "target"));

    // A chain of 8 links works everywhere. A circle does not.
    CHECK_IS(symlink("a", "c0"), 0);
    for (int i = 1; i < 8; i++) {
        char from[8], to[8];
        snprintf(from, sizeof from, "c%d", i);
        snprintf(to, sizeof to, "c%d", i - 1);
        CHECK_IS(symlink(to, from), 0);
    }
    CHECK(file_is("c7", "target"));
    CHECK_IS(symlink("y", "x"), 0);
    CHECK_IS(symlink("x", "y"), 0);
    CHECK_ERRNO(stat("x", &about), ELOOP);
    CHECK_ERRNO(chdir("x"), ELOOP);
    CHECK_ERRNO(stat("x/z", &about), ELOOP);

    // `..` after a link leads to the folder above the target.
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(mkdir("d/e", 0755), 0);
    CHECK_IS(make_file("d/above", "x"), 0);
    CHECK_IS(symlink("d/e", "le"), 0);
    CHECK_IS(stat("le/../above", &about), 0);
    CHECK_ERRNO(stat("le/../a", &about), ENOENT);
    // A link in a folder starts there, and not in the current folder.
    CHECK_IS(symlink("above", "d/near"), 0);
    CHECK(file_is("d/near", "x"));
    // With `/` at the end, the target is meant.
    CHECK_IS(lstat("le/", &about), 0);
    CHECK(S_ISDIR(about.st_mode));
    CHECK_IS(symlink("/", "top"), 0);
    CHECK(exists("top/tmp"));
    snprintf(long_path, sizeof long_path, "le/../../d/../le/.././near");
    CHECK(file_is(long_path, "x"));

    // The time of a link itself.
    struct timespec t[2] = {{3000, 0}, {3000, 0}};
    CHECK_IS(utimensat(AT_FDCWD, "le", t, AT_SYMLINK_NOFOLLOW), 0);
    CHECK_IS(lstat("le", &about), 0);
    CHECK_IS(about.st_mtime, 3000);
    CHECK_IS(stat("le", &about), 0);
    CHECK(about.st_mtime != 3000);
}

static void real_paths(void) {
    char here[4096], got[PATH_MAX], wanted[4200];
    CHECK(getcwd(here, sizeof here) != NULL);
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(make_file("d/a", ""), 0);
    CHECK_IS(symlink("d", "l"), 0);
    snprintf(wanted, sizeof wanted, "%s/d/a", here);
    CHECK(realpath("./l/../d//a", got) == got && strcmp(got, wanted) == 0);
    CHECK(realpath("l/a", got) == got && strcmp(got, wanted) == 0);
    char *made = realpath("l", NULL);
    snprintf(wanted, sizeof wanted, "%s/d", here);
    CHECK(made != NULL && strcmp(made, wanted) == 0);
    free(made);
    CHECK(realpath("/", got) == got && strcmp(got, "/") == 0);
    CHECK(realpath("missing", got) == NULL && errno == ENOENT);
    CHECK(realpath("", got) == NULL && errno == ENOENT);
    CHECK(realpath("d/a/x", got) == NULL && errno == ENOTDIR);
}

static void renaming(void) {
    char text[8];
    CHECK_IS(make_file("a", "A"), 0);
    CHECK_IS(make_file("b", "B"), 0);
    ino_t number = number_of("a");
    int old = open("b", O_RDONLY);
    CHECK_IS(rename("a", "b"), 0);
    CHECK(!exists("a"));
    CHECK(file_is("b", "A"));
    CHECK(number_of("b") == number);
    // Whoever had the replaced file open still reads it.
    CHECK_IS(read(old, text, 8), 1);
    CHECK_IS(text[0], 'B');
    close(old);
    CHECK_IS(rename("b", "b"), 0);
    CHECK(file_is("b", "A"));
    CHECK_ERRNO(rename("missing", "x"), ENOENT);
    CHECK_ERRNO(rename("missing", "b"), ENOENT);
    CHECK(file_is("b", "A"));
    CHECK_ERRNO(rename("b", "missing/x"), ENOENT);
    CHECK_ERRNO(rename("b", "b/x"), ENOTDIR);
    CHECK_ERRNO(rename("b", ""), ENOENT);

    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(mkdir("empty", 0755), 0);
    CHECK_IS(mkdir("full", 0755), 0);
    CHECK_IS(make_file("d/in", "in"), 0);
    CHECK_IS(make_file("full/in", "other"), 0);
    CHECK_ERRNO(rename("b", "empty"), EISDIR);
    CHECK_ERRNO(rename("d", "b"), ENOTDIR);
    CHECK(rename("d", "full") == -1 && (errno == ENOTEMPTY || errno == EEXIST));
    CHECK_ERRNO(rename("d", "d/below"), EINVAL);
    CHECK_IS(rename("d", "empty"), 0);
    CHECK(!exists("d"));
    CHECK(file_is("empty/in", "in"));
    CHECK_IS(rename("empty", "full/moved"), 0);
    CHECK(file_is("full/moved/in", "in"));
    CHECK_IS(rename("full/moved/in", "up"), 0);
    CHECK(file_is("up", "in"));

    // POSIX wants EINVAL for `.` and `..` at the end. Linux says EBUSY.
    if (hyle()) {
        CHECK_ERRNO(rename("full/.", "x"), EINVAL);
        CHECK_ERRNO(rename("full/..", "x"), EINVAL);
        CHECK_ERRNO(rename("up", "full/."), EINVAL);
    }

    // `rename` means links themselves, on both sides.
    CHECK_IS(symlink("up", "l"), 0);
    CHECK_IS(rename("l", "m"), 0);
    CHECK_IS(readlink("m", text, 8), 2);
    CHECK_IS(rename("b", "m"), 0);
    CHECK(file_is("up", "in"));
    CHECK(file_is("m", "A"));
}

static void relative_to_a_folder(void) {
    char text[8], path[4200];
    struct stat about;
    CHECK_IS(mkdir("d", 0755), 0);
    CHECK_IS(make_file("f", "x"), 0);
    int folder = open("d", O_RDONLY | O_DIRECTORY), file = open("f", O_RDONLY);
    NEED(folder >= 0 && file >= 0);
    int fd = openat(folder, "a", O_WRONLY | O_CREAT, 0644);
    CHECK(fd >= 0);
    CHECK_IS(write(fd, "in d", 4), 4);
    close(fd);
    CHECK(file_is("d/a", "in d"));
    CHECK_IS(mkdirat(folder, "e", 0755), 0);
    CHECK_IS(symlinkat("a", folder, "l"), 0);
    CHECK_IS(readlinkat(folder, "l", text, 8), 1);
    CHECK_IS(fstatat(folder, "l", &about, 0), 0);
    CHECK(S_ISREG(about.st_mode));
    CHECK_IS(fstatat(folder, "l", &about, AT_SYMLINK_NOFOLLOW), 0);
    CHECK(S_ISLNK(about.st_mode));
    CHECK_IS(faccessat(folder, "a", R_OK, 0), 0);
    CHECK_IS(fchmodat(folder, "a", 0644, 0), 0);
    CHECK_IS(fchownat(folder, "l", (uid_t)-1, (gid_t)-1, AT_SYMLINK_NOFOLLOW), 0);
    CHECK_IS(utimensat(folder, "a", NULL, 0), 0);
    CHECK_IS(renameat(folder, "a", AT_FDCWD, "up"), 0);
    CHECK(file_is("up", "in d"));
    CHECK_IS(renameat(AT_FDCWD, "up", folder, "back"), 0);
    CHECK(exists("d/back"));
    CHECK_IS(unlinkat(folder, "back", 0), 0);
    CHECK_IS(unlinkat(folder, "e", 0), -1);
    CHECK_ERRNO(unlinkat(folder, "l", AT_REMOVEDIR), ENOTDIR);
    CHECK_IS(unlinkat(folder, "e", AT_REMOVEDIR), 0);
    CHECK_ERRNO(unlinkat(folder, "e", AT_REMOVEDIR), ENOENT);

    // A path from the top does not look at the descriptor.
    CHECK(getcwd(path, 4096) != NULL);
    strcat(path, "/f");
    CHECK_IS(fstatat(-1, path, &about, 0), 0);
    CHECK_ERRNO(fstatat(-1, "f", &about, 0), EBADF);
    CHECK_ERRNO(openat(-1, "f", O_RDONLY), EBADF);
    CHECK_ERRNO(openat(file, "x", O_RDONLY), ENOTDIR);
    CHECK_ERRNO(mkdirat(file, "x", 0755), ENOTDIR);
    CHECK_ERRNO(openat(folder, "f", O_RDONLY), ENOENT);
    fd = openat(folder, "../f", O_RDONLY);
    CHECK(fd >= 0);
    close(fd);
    // The current folder does not matter.
    CHECK_IS(chdir("/"), 0);
    CHECK_IS(fstatat(folder, "l", &about, AT_SYMLINK_NOFOLLOW), 0);
}

static int seen_files, seen_folders, seen_after, seen_links, deepest;

static int visit(const char *path, const struct stat *about, int kind, struct FTW *where) {
    (void)path;
    (void)about;
    seen_files += kind == FTW_F;
    seen_folders += kind == FTW_D;
    seen_after += kind == FTW_DP;
    seen_links += kind == FTW_SL;
    if (where->level > deepest) deepest = where->level;
    return 0;
}

static int stop_at_once(const char *path, const struct stat *about, int kind, struct FTW *where) {
    (void)path;
    (void)about;
    (void)kind;
    (void)where;
    return 7;
}

static void walking(void) {
    CHECK_IS(mkdir("t", 0755), 0);
    CHECK_IS(mkdir("t/u", 0755), 0);
    CHECK_IS(mkdir("t/u/v", 0755), 0);
    CHECK_IS(make_file("t/a", ""), 0);
    CHECK_IS(make_file("t/u/b", ""), 0);
    CHECK_IS(symlink("a", "t/l"), 0);
    CHECK_IS(nftw("t", visit, 5, FTW_PHYS), 0);
    CHECK(seen_files == 2 && seen_folders == 3 && seen_links == 1 && seen_after == 0);
    CHECK_IS(deepest, 2);
    seen_folders = 0;
    CHECK_IS(nftw("t", visit, 5, FTW_PHYS | FTW_DEPTH), 0);
    CHECK(seen_after == 3 && seen_folders == 0);
    CHECK_IS(nftw("t", stop_at_once, 5, FTW_PHYS), 7);
    CHECK_ERRNO(nftw("missing", visit, 5, FTW_PHYS), ENOENT);

    glob_t found;
    CHECK_IS(glob("t/[a-m]", 0, NULL, &found), 0);
    CHECK(found.gl_pathc == 2 && strcmp(found.gl_pathv[0], "t/a") == 0);
    globfree(&found);
    CHECK_IS(glob("t/z*", 0, NULL, &found), GLOB_NOMATCH);
}

static void deep_folders(void) {
    char here[4096], before[4096];
    int right = 0;
    CHECK(getcwd(before, sizeof before) != NULL);
    for (int i = 0; i < 12; i++) right += mkdir("deeper", 0755) == 0 && chdir("deeper") == 0;
    CHECK_IS(right, 12);
    CHECK(getcwd(here, sizeof here) != NULL && strlen(here) == strlen(before) + 12 * 7);
    CHECK_IS(chdir("../../../../../../../../../../../.."), 0);
    CHECK(getcwd(here, sizeof here) != NULL && strcmp(here, before) == 0);
    right = 0;
    for (int left = 12; left > 0; left--) {
        char path[128] = "";
        for (int i = 0; i < left; i++) strcat(path, "deeper/");
        right += rmdir(path) == 0;
    }
    CHECK_IS(right, 12);
}

static void the_file_system(void) {
    struct statvfs about, other;
    struct statfs linux_way;
    CHECK_IS(statvfs(".", &about), 0);
    CHECK(about.f_bsize > 0 && about.f_frsize > 0);
    CHECK(about.f_blocks > 0 && about.f_bfree <= about.f_blocks && about.f_bavail <= about.f_bfree);
    CHECK_IS(about.f_namemax, pathconf(".", _PC_NAME_MAX));
    int fd = open(".", O_RDONLY);
    CHECK_IS(fstatvfs(fd, &other), 0);
    CHECK(other.f_blocks == about.f_blocks && other.f_bsize == about.f_bsize);
    CHECK_ERRNO(statvfs("missing", &about), ENOENT);
    CHECK_ERRNO(fstatvfs(-1, &about), EBADF);
    CHECK_IS(statfs(".", &linux_way), 0);
    CHECK(linux_way.f_blocks == other.f_blocks);
    CHECK_IS(fstatfs(fd, &linux_way), 0);
    CHECK_IS(fpathconf(fd, _PC_NAME_MAX), pathconf(".", _PC_NAME_MAX));
    CHECK_ERRNO(pathconf(".", 9999), EINVAL);
    CHECK(pathconf(".", _PC_PIPE_BUF) >= _POSIX_PIPE_BUF);
    CHECK(pathconf(".", _PC_PATH_MAX) >= _POSIX_PATH_MAX);
    CHECK(pathconf(".", _PC_LINK_MAX) >= 1);
    close(fd);
}

static void all_cases(void) {
    RUN_IN_FOLDER(make_and_remove);
    RUN_IN_FOLDER(listing);
    RUN_IN_FOLDER(many_entries);
    RUN_IN_FOLDER(listing_as_bytes);
    RUN_IN_FOLDER(the_current_folder);
    RUN_IN_FOLDER(links);
    RUN_IN_FOLDER(real_paths);
    RUN_IN_FOLDER(renaming);
    RUN_IN_FOLDER(relative_to_a_folder);
    RUN_IN_FOLDER(walking);
    RUN_IN_FOLDER(deep_folders);
    RUN_IN_FOLDER(the_file_system);
}

int main(int argc, char **argv) {
    START("folders");
    entries = 150;
    place = "/tmp";
    enter_folder("/tmp");
    all_cases();
    leave_folder();
    // On the disk, each change takes about 12 ms, so there are fewer.
    entries = 30;
    place = "the current folder";
    enter_folder(start_folder);
    all_cases();
    leave_folder();
    return END();
}
