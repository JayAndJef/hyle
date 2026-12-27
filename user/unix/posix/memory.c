// Memory: `mmap`, `munmap`, `mprotect`, files in memory, large amounts, and the stack.

#include "check.h"
#include <sys/mman.h>

static size_t page;

static char *map(size_t length, int access) {
    return mmap(NULL, length, access, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
}

// How a child ends that reads or writes this byte.
static int end_after_reading(volatile char *address) {
    pid_t pid = child();
    if (pid == 0) {
        (void)*address;
        _exit(0);
    }
    return end_of(pid);
}

static int end_after_writing(volatile char *address) {
    pid_t pid = child();
    if (pid == 0) {
        *address = 1;
        _exit(0);
    }
    return end_of(pid);
}

static void new_memory(void) {
    char *a = map(3 * page, PROT_READ | PROT_WRITE);
    NEED(a != MAP_FAILED);
    CHECK_IS((uintptr_t)a % page, 0);
    int other = 0;
    for (size_t i = 0; i < 3 * page; i++) other += a[i] != 0;
    CHECK_IS(other, 0);
    memset(a, 'a', 3 * page);
    char *b = map(1, PROT_READ | PROT_WRITE);
    NEED(b != MAP_FAILED);
    b[page - 1] = 'b';  // The rest of the page belongs to it.
    CHECK_IS(a[3 * page - 1], 'a');

    // A hole in the middle. Both sides stay.
    CHECK_IS(munmap(a + page, page), 0);
    CHECK_IS(a[0], 'a');
    CHECK_IS(a[2 * page], 'a');
    CHECK_IS(end_after_reading(a + 2 * page), 0);
    CHECK_IS(end_after_reading(a + page), KILLED(SIGSEGV));
    CHECK_IS(end_after_writing(a + 2 * page - 1), KILLED(SIGSEGV));
    // Nothing there any more, and that is no error.
    CHECK_IS(munmap(a + page, page), 0);
    CHECK_IS(munmap(a, 3 * page), 0);
    CHECK_IS(end_after_reading(a), KILLED(SIGSEGV));
    CHECK_IS(munmap(b, 1), 0);
    CHECK_IS(end_after_reading(b), KILLED(SIGSEGV));

    char *only_read = map(page, PROT_READ);
    NEED(only_read != MAP_FAILED);
    CHECK_IS(only_read[5], 0);
    CHECK_IS(end_after_writing(only_read), KILLED(SIGSEGV));
}

static void errors(void) {
    CHECK(mmap(NULL, 0, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) == MAP_FAILED && errno == EINVAL);
    CHECK(mmap(NULL, page, PROT_READ, MAP_ANONYMOUS, -1, 0) == MAP_FAILED && errno == EINVAL);
    CHECK(mmap(NULL, page, PROT_READ, MAP_PRIVATE, -1, 0) == MAP_FAILED && errno == EBADF);
    // More than there are addresses.
    CHECK(map((size_t)1 << 47, PROT_READ | PROT_WRITE) == MAP_FAILED && errno == ENOMEM);
    char *a = map(page, PROT_READ | PROT_WRITE);
    NEED(a != MAP_FAILED);
    CHECK_ERRNO(munmap(a, 0), EINVAL);
    CHECK_IS(munmap(a, page), 0);
    CHECK_ERRNO(mprotect(a, page, PROT_READ), ENOMEM);

    int ends[2], out = open("out", O_WRONLY | O_CREAT, 0644), folder = open(".", O_RDONLY);
    CHECK_IS(pipe(ends), 0);
    CHECK(mmap(NULL, page, PROT_READ, MAP_PRIVATE, out, 0) == MAP_FAILED && errno == EACCES);
    CHECK(mmap(NULL, page, PROT_READ, MAP_PRIVATE, ends[0], 0) == MAP_FAILED && errno == ENODEV);
    CHECK(mmap(NULL, page, PROT_READ, MAP_PRIVATE, folder, 0) == MAP_FAILED && errno == ENODEV);
}

static void files_in_memory(void) {
    enum { LENGTH = 10000 };
    static char bytes[LENGTH];
    for (int i = 0; i < LENGTH; i++) bytes[i] = (char)(i * 3 + i / 256);
    int fd = open("a", O_RDWR | O_CREAT | O_TRUNC, 0644);
    NEED(fd >= 0);
    CHECK_IS(write(fd, bytes, LENGTH), LENGTH);
    char *a = mmap(NULL, LENGTH, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0);
    NEED(a != MAP_FAILED);
    CHECK(memcmp(a, bytes, LENGTH) == 0);
    // The last page is filled up with zeros.
    int other = 0;
    for (size_t i = LENGTH; i % page != 0; i++) other += a[i] != 0;
    CHECK_IS(other, 0);
    CHECK_IS(lseek(fd, 0, SEEK_CUR), LENGTH);
    // Changes stay in this program.
    a[0] = 'X';
    char byte;
    CHECK_IS(pread(fd, &byte, 1, 0), 1);
    CHECK_IS(byte, bytes[0]);

    // A part of the file, for reading only. The descriptor is not needed any more.
    char *b = mmap(NULL, 100, PROT_READ, MAP_PRIVATE, fd, (off_t)page);
    NEED(b != MAP_FAILED);
    // Nothing changes, so this works although the layer has written there.
    CHECK(mprotect(b, page, PROT_READ) == 0);
    char *c = mmap(NULL, LENGTH, PROT_READ, MAP_SHARED, fd, 0);
    NEED(c != MAP_FAILED);
    CHECK_IS(close(fd), 0);
    CHECK(memcmp(b, bytes + page, 100) == 0);
    CHECK(memcmp(c, bytes, LENGTH) == 0);
    CHECK_IS(msync(c, LENGTH, MS_SYNC), 0);
    CHECK_IS(msync(a, LENGTH, MS_ASYNC), 0);
    CHECK_IS(munmap(a, LENGTH), 0);
    CHECK_IS(munmap(b, 100), 0);
    CHECK_IS(munmap(c, LENGTH), 0);

    // Also a file that this program can only read.
    fd = open(self, O_RDONLY);
    a = mmap(NULL, 100, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0);
    NEED(a != MAP_FAILED);
    CHECK(memcmp(a, "\177ELF", 4) == 0);
    a[0] = 'x';
}

static void kept_addresses(void) {
    // 64 MiB of addresses without memory, and a few pages of it in use.
    size_t length = 64 << 20;
    char *a = map(length, PROT_NONE);
    NEED(a != MAP_FAILED);
    CHECK_IS(end_after_reading(a), KILLED(SIGSEGV));
    CHECK_IS(mprotect(a + 5 * page, 2 * page, PROT_READ | PROT_WRITE), 0);
    CHECK_IS(a[5 * page] + a[7 * page - 1], 0);
    memset(a + 5 * page, 'm', 2 * page);
    CHECK_IS(end_after_reading(a + 7 * page), KILLED(SIGSEGV));
    CHECK_IS(end_after_reading(a + 5 * page - 1), KILLED(SIGSEGV));
    CHECK_IS(mprotect(a + 7 * page, page, PROT_READ | PROT_WRITE), 0);
    CHECK_IS(a[6 * page], 'm');
    a[7 * page] = 'n';
    // Asking for what is so already is no error.
    CHECK_IS(mprotect(a + 5 * page, page, PROT_READ | PROT_WRITE), 0);

    // MAP_FIXED puts new memory in the place of the old one.
    char *b = mmap(a + 6 * page, page, PROT_READ | PROT_WRITE,
                   MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
    CHECK(b == a + 6 * page);
    CHECK_IS(b[0], 0);
    CHECK_IS(a[5 * page], 'm');
    CHECK_IS(a[7 * page], 'n');
    CHECK_IS(munmap(a, length), 0);
}

static void copies(void) {
    char *a = map(4 * page, PROT_READ | PROT_WRITE);
    char *reserved = map(1 << 20, PROT_NONE);
    NEED(a != MAP_FAILED && reserved != MAP_FAILED);
    strcpy(a, "parent");
    pid_t pid = child();
    if (pid == 0) {
        int right = strcmp(a, "parent") == 0;
        strcpy(a, "child");
        // The copy can use the addresses that its parent has kept, and get new memory.
        right = right && mprotect(reserved, page, PROT_READ | PROT_WRITE) == 0;
        reserved[0] = 'c';
        char *more = map(page, PROT_READ | PROT_WRITE);
        right = right && more != MAP_FAILED && more[0] == 0 && munmap(a, 4 * page) == 0;
        _exit(right ? 0 : 1);
    }
    CHECK_IS(end_of(pid), 0);
    CHECK(strcmp(a, "parent") == 0);
    CHECK_IS(end_after_reading(reserved), KILLED(SIGSEGV));
}

static void many_ranges(void) {
    enum { MANY = 60 };
    char *a[MANY];
    int right = 0;
    // Every second one is given back, so that they do not lie next to each other.
    for (int i = 0; i < MANY; i++) {
        a[i] = map(2 * page, PROT_READ | PROT_WRITE);
        if (a[i] == MAP_FAILED) break;
        right += munmap(a[i] + page, page) == 0;
        a[i][0] = (char)i;
    }
    CHECK_IS(right, MANY);
    NEED(right == MANY);
    right = 0;
    for (int i = 0; i < MANY; i++) right += a[i][0] == i && munmap(a[i], page) == 0;
    CHECK_IS(right, MANY);
}

static void large_amounts(void) {
    // Again and again, so that memory that does not come back shows.
    int right = 0;
    for (int i = 0; i < 100; i++) {
        size_t length = 4 << 20;
        char *a = malloc(length);
        if (a == NULL) break;
        a[0] = a[length / 2] = a[length - 1] = 1;
        free(a);
        a = map(length, PROT_READ | PROT_WRITE);
        if (a == MAP_FAILED) break;
        a[0] = a[length - 1] = 1;
        right += munmap(a, length) == 0;
    }
    CHECK_IS(right, 100);
    // One that grows and keeps what is in it.
    size_t length = 1000;
    char *a = malloc(length);
    NEED(a != NULL);
    memset(a, 'g', length);
    while (length < 6 << 20) {
        char *b = realloc(a, length * 3);
        NEED(b != NULL);
        a = b;
        memset(a + length, 'g', length * 2);
        length *= 3;
    }
    size_t wrong = 0;
    for (size_t i = 0; i < length; i++) wrong += a[i] != 'g';
    CHECK_IS(wrong, 0);
    free(a);
    volatile size_t too_much = PTRDIFF_MAX - 100;
    void *volatile impossible = malloc(too_much);
    int error = errno;
    CHECK(impossible == NULL);
    CHECK_IS(error, ENOMEM);
}

static void without_effect(void) {
    char *a = map(page, PROT_READ | PROT_WRITE);
    NEED(a != MAP_FAILED);
    a[0] = 'k';
    CHECK_IS(mlock(a, page), 0);
    CHECK_IS(munlock(a, page), 0);
    // Linux lets a user keep only so much in RAM.
    CHECK(mlockall(MCL_CURRENT) == 0 || (!hyle() && errno == ENOMEM));
    CHECK_IS(munlockall(), 0);
    CHECK_IS(posix_madvise(a, page, POSIX_MADV_WILLNEED), 0);
    CHECK_IS(posix_madvise(a, page, POSIX_MADV_DONTNEED), 0);
    CHECK_IS(madvise(a, page, MADV_NORMAL), 0);
    CHECK_IS(a[0], 'k');
}

static int __attribute__((noinline)) deep(int level) {
    volatile char here[1024];
    here[0] = here[1023] = (char)level;
    return level == 0 ? 0 : deep(level - 1) + (here[0] == here[1023]);
}

// The stack has 1 MiB in Hyle, and more on most systems.
static void the_stack(void) { CHECK_IS(deep(700), 700); }

int main(int argc, char **argv) {
    page = (size_t)sysconf(_SC_PAGESIZE);
    START("memory");
    enter_folder("/tmp");
    RUN_IN_FOLDER(new_memory);
    RUN_IN_FOLDER(errors);
    RUN_IN_FOLDER(files_in_memory);
    RUN(kept_addresses);
    RUN(copies);
    RUN(many_ranges);
    RUN(large_amounts);
    RUN(without_effect);
    RUN(the_stack);
    return END();
}
