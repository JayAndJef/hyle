# Building programs in C with cc, ar and make: several files, a static library, only what changed, errors, and running the result.
# cc is gcc on Linux and tcc in Hyle, so this uses only what both know, and prints no messages from them.

# Runs a command that has to work. Its messages appear only if it fails.
good() { local code=0; "$@" 2> messages || code=$?; ((code == 0)) || { echo "$1 fails with $code"; cat messages; }; }
# Runs a command that has to fail. The number may differ between compilers.
bad() { if "$@" > messages 2>&1; then echo "works, but should not"; else echo "fails"; fi; }
# Gives all files the same old time, so that no test depends on how fast the computer is.
old() { find . -type f -exec touch -d 2020-01-01 {} +; }

mkdir -p project/src project/include && cd project || exit

cat > include/tools.h <<'END'
#ifndef TOOLS_H
#define TOOLS_H
#include <stddef.h>
#include <stdint.h>

#define COUNT(array) (sizeof(array) / sizeof((array)[0]))

struct point { double x, y; };
struct box { struct point low, high; char name[12]; };
typedef int (*order)(const void *, const void *);

struct point middle(struct box b);
struct box grow(struct box b, double by);
uint64_t mix(uint64_t x);
int64_t power(int64_t base, unsigned exponent);
int *numbers(size_t count, uint64_t seed);
void sort_numbers(int *list, size_t count, order by);
int up(const void *a, const void *b);
int down(const void *a, const void *b);
#endif
END
cat > include/text.h <<'END'
#include <stdio.h>
#define GREETING "hello"
long sum_of(int count, ...);
void say(const char *format, ...);
int count_text(FILE *from, const char *name);
END
cat > src/shapes.c <<'END'
#include "tools.h"

struct point middle(struct box b)
{
    return (struct point){ .x = (b.low.x + b.high.x) / 2, .y = (b.low.y + b.high.y) / 2 };
}

struct box grow(struct box b, double by)
{
    b.low.x -= by; b.low.y -= by; b.high.x += by; b.high.y += by;
    b.name[0] = 'G';
    return b;
}
END
cat > src/numbers.c <<'END'
#include <stdlib.h>
#include "tools.h"

uint64_t mix(uint64_t x)
{
    x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ULL;
    x ^= x >> 27; x *= 0x94d049bb133111ebULL;
    return x ^ x >> 31;
}

int64_t power(int64_t base, unsigned exponent)
{
    int64_t result = 1;
    while (exponent--) result *= base;
    return result;
}

int *numbers(size_t count, uint64_t seed)
{
    int *list = malloc(count * sizeof *list);
    if (!list) return NULL;
    for (size_t i = 0; i < count; i++) list[i] = (int)(mix(seed + i) % 1000000);
    return list;
}

int up(const void *a, const void *b)
{
    int x = *(const int *)a, y = *(const int *)b;
    return (x > y) - (x < y);
}

int down(const void *a, const void *b) { return up(b, a); }

void sort_numbers(int *list, size_t count, order by) { qsort(list, count, sizeof *list, by); }
END
cat > src/text.c <<'END'
#include <ctype.h>
#include <stdarg.h>
#include "text.h"

long sum_of(int count, ...)
{
    va_list words;
    long sum = 0;
    va_start(words, count);
    while (count--) sum += va_arg(words, long);
    va_end(words);
    return sum;
}

void say(const char *format, ...)
{
    va_list words;
    va_start(words, format);
    printf("%s: ", GREETING);
    vprintf(format, words);
    putchar('\n');
    va_end(words);
}

int count_text(FILE *from, const char *name)
{
    long bytes = 0, words = 0, lines = 0;
    int inside = 0;
    if (!from) { printf("cannot open %s\n", name); return 1; }
    for (int c; (c = getc(from)) != EOF; bytes++) {
        if (c == '\n') lines++;
        if (isspace(c)) inside = 0;
        else if (!inside) { inside = 1; words++; }
    }
    printf("%s: %ld lines, %ld words, %ld bytes\n", name, lines, words, bytes);
    return 0;
}
END
cat > src/system.c <<'END'
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

static volatile sig_atomic_t seen;
static void handler(int number) { seen += number == SIGUSR1 ? 1 : 100; }

int try_signals(void)
{
    struct sigaction action;
    memset(&action, 0, sizeof action);
    action.sa_handler = handler;
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGUSR1, &action, NULL) || sigaction(SIGTERM, &action, NULL)) return 1;
    raise(SIGUSR1); raise(SIGUSR1); raise(SIGTERM);
    printf("the handler counts %d\n", (int)seen);
    return 0;
}

/* The child reads numbers from one pipe, and answers with their sum through the other. */
int try_fork(void)
{
    int there[2], back[2], status, sum = 0;
    if (pipe(there) || pipe(back)) return 1;
    fflush(stdout);
    pid_t child = fork();
    if (child < 0) return 1;
    if (child == 0) {
        int number;
        close(there[1]); close(back[0]);
        while (read(there[0], &number, sizeof number) == sizeof number) sum += number;
        if (write(back[1], &sum, sizeof sum) != sizeof sum) _exit(1);
        _exit(42);
    }
    close(there[0]); close(back[1]);
    for (int i = 1; i <= 1000; i++) if (write(there[1], &i, sizeof i) != sizeof i) return 1;
    close(there[1]);
    if (read(back[0], &sum, sizeof sum) != sizeof sum || waitpid(child, &status, 0) != child) return 1;
    close(back[0]);
    printf("the child says %d and leaves with %d\n", sum, WIFEXITED(status) ? WEXITSTATUS(status) : -1);
    fflush(stdout);
    child = fork();
    if (child == 0) { signal(SIGTERM, SIG_DFL); raise(SIGTERM); _exit(0); }
    if (child < 0 || waitpid(child, &status, 0) != child) return 1;
    printf("SIGTERM ended the other one: %s\n", WIFSIGNALED(status) && WTERMSIG(status) == SIGTERM ? "yes" : "no");
    return 0;
}
END
cat > src/main.c <<'END'
#include <errno.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>
#include "text.h"
#include "tools.h"
#ifndef VERSION
#define VERSION "none"
#endif

int try_signals(void);
int try_fork(void);

static int try_numbers(void)
{
    printf("%.3f %8.2f|%-8.1f|%+.0f %e %g %g\n", 3.14159, 2.71828, 1.25, 7.0, 12345.678, 0.0001, 1e20);
    printf("%d %05d %x %#o %c %s %.2s %%\n", -5, 42, 255u, 8u, 'c', "text", "cut");
    printf("%" PRId64 " %" PRIu64 " %" PRIx64 "\n", power(-3, 39), UINT64_MAX, mix(2026));
    printf("%" PRId64 " %" PRId64 " %" PRIu64 "\n", INT64_MIN / 10, INT64_MIN % 10, UINT64_MAX / 7 >> 3);
    printf("%d %d %.1f %d\n", -7 / 2, -7 % 3, (double)power(2, 40) / 3, (int)-2.9);
    float third = 1.0f / 3;
    printf("%u %d %.9f\n", (unsigned char)300, (signed char)-56, third);
    double sum = 0;
    for (int i = 1; i <= 1000; i++) sum += 1.0 / i;
    printf("%.12f\n", sum);
    return 0;
}

static int try_shapes(void)
{
    struct box b = grow((struct box){ { 0, 1 }, { 4, 8 }, "box" }, 0.5);
    struct point p = middle(b);
    printf("%s from %.1f,%.1f to %.1f,%.1f around %.2f,%.2f\n", b.name, b.low.x, b.low.y, b.high.x, b.high.y, p.x, p.y);
    return 0;
}

static int try_sorting(void)
{
    enum { MANY = 20000 };
    static const struct { const char *name; order by; } ways[] = { { "up", up }, { "down", down } };
    for (size_t w = 0; w < COUNT(ways); w++) {
        int *list = numbers(MANY, 1);
        bool sorted = true;
        if (!list) return 1;
        sort_numbers(list, MANY, ways[w].by);
        for (int i = 1; i < MANY; i++) if (ways[w].by(&list[i - 1], &list[i]) > 0) sorted = false;
        printf("%s: %d %d %d %s\n", ways[w].name, list[0], list[MANY / 2], list[MANY - 1], sorted ? "sorted" : "wrong");
        free(list);
    }
    return 0;
}

static int try_memory(void)
{
    char *text = NULL;
    size_t size = 0;
    for (int i = 0; i < 300; i++) {
        char *more = realloc(text, size + 1001);
        if (!more) return 1;
        text = more;
        memset(text + size, 'a' + i % 26, 1000);
        size += 1000;
        text[size] = 0;
    }
    int n = (int)size / 1000;
    int row[n];
    for (int i = 0; i < n; i++) row[i] = text[i * 1000 + 999];
    printf("%zu bytes, %c%c%c, %d\n", strlen(text), row[0], row[27], row[n - 1], (int)(sizeof row / sizeof row[0]));
    free(text);
    return 0;
}

static int try_words(void)
{
    const char *home = getenv("PROJECT_WORD");
    say("%s has %d parts and %.1f %%", "this", 3, 99.5);
    say("%ld", sum_of(8, 1L, 2L, 3L, 4L, 5L, 6L, 7L, 1L << 40));
    say("PROJECT_WORD is %s", home ? home : "not set");
    return 0;
}

int main(int argc, char **argv)
{
    static const struct { const char *name; int (*run)(void); } parts[] = {
        { "numbers", try_numbers }, { "shapes", try_shapes }, { "sorting", try_sorting }, { "memory", try_memory },
        { "words", try_words }, { "signals", try_signals }, { "fork", try_fork },
    };
    if (argc == 1) { printf("version %s\n", VERSION); return 0; }
    if (!strcmp(argv[1], "exit")) return argc > 2 ? atoi(argv[2]) : 1;
    if (!strcmp(argv[1], "words-of")) { for (int i = 2; i < argc; i++) printf("<%s>", argv[i]); puts(""); return 0; }
    if (!strcmp(argv[1], "count")) {
        if (argc == 2) return count_text(stdin, "stdin");
        FILE *file = fopen(argv[2], "r");
        if (!file && errno != ENOENT) return 9;
        int code = count_text(file, argv[2]);
        if (file) fclose(file);
        return code;
    }
    for (size_t i = 0; i < COUNT(parts); i++) if (!strcmp(argv[1], parts[i].name)) return parts[i].run();
    fprintf(stderr, "no part called %s\n", argv[1]);
    return 64;
}
END
cat > Makefile <<'END'
CC = cc
AR = ar
VERSION = 1.0
CFLAGS = -g -O2 -Wall
CPPFLAGS = -Iinclude
LDFLAGS = -Lout
LDLIBS = -ltools
OBJECTS = $(addprefix out/,main.o text.o system.o)
LIBRARY = $(patsubst src/%.c,out/%.o,src/shapes.c src/numbers.c)

all: out/program
out/program: $(OBJECTS) out/libtools.a
	@echo "linking $(@F) from $(words $^) files"
	@$(CC) $(LDFLAGS) -o $@ $(OBJECTS) $(LDLIBS)
out/libtools.a: $(LIBRARY)
	@echo "packing $(@F) from $(^F)"
	@$(AR) rcs $@ $^
out/%.o: src/%.c | out
	@echo "compiling $(<F)"
	@$(CC) $(CPPFLAGS) $(CFLAGS) -c -o $@ $<
out/main.o: CPPFLAGS += -DVERSION='"$(VERSION)"'
out/main.o: include/tools.h include/text.h
out/text.o: include/text.h
$(LIBRARY): include/tools.h
out:
	@mkdir -p $@
clean:
	rm -rf out
broken: src/broken.c
	@$(CC) $(CPPFLAGS) -c -o out/broken.o $<
	@echo never
.PHONY: all clean broken
END
unset MAKEFLAGS MAKELEVEL PROJECT_WORD
p=out/program

echo "-- the first time"; good make; $p; ls out; ar t out/libtools.a
echo "-- nothing to do"; good make; make -q; echo "-q: $?"
echo "-- one file changed"; old; sed -i "s/'G'/'g'/" src/shapes.c; good make; $p shapes; good make
echo "-- one header changed"; old; sed -i 's/"hello"/"welcome"/' include/text.h; good make; $p words
echo "-- the other header changed"; old; echo '/* The end. */' >> include/tools.h; good make
echo "-- an object is gone"; rm out/system.o; good make
echo "-- a variable"; rm out/main.o; good make VERSION=2.5; $p
echo "-- clean, and -j2"; make clean; ls; good make -j2 | sort; $p; good make -j2

echo "-- the program"
for part in numbers shapes sorting memory words signals fork; do echo "$part:"; $p $part; echo "code $?"; done
PROJECT_WORD="two words" $p words | tail -n 1; $p words-of a "b c" '' '*'
for n in 0 3 255 256; do $p exit $n; echo -n "$? "; done; echo; $p nothing; echo "code $?"
$p count Makefile; $p count missing; echo "code $?"; seq 1000 | $p count; $p count < /dev/null
$p numbers | head -n 1; for i in 1 2 3; do $p exit $i & wait $!; echo -n "$? "; done; echo

echo "-- errors"
echo 'int main(void) { return 0 }' > src/broken.c; bad cc -c -o out/broken.o src/broken.c
make broken 2>/dev/null; echo "make: $?"; make broken -k 2>/dev/null; echo "make -k: $?"; make missing 2>/dev/null
echo "no such target: $?"; echo '#include "missing.h"' > src/broken.c; bad cc -Iinclude -c -o out/broken.o src/broken.c
echo '#error "stop here"' > src/broken.c; bad cc -c -o out/broken.o src/broken.c; bad cc -c -o out/broken.o src/none.c
echo 'int missing(int); int main(void) { return missing(1); }' > src/broken.c
good cc -c -o out/broken.o src/broken.c; bad cc -o out/broken out/broken.o; bad cc -o out/broken out/broken.o -Lout -lnone
sed -i 's/numbers/renamed/' src/numbers.c; make 2>/dev/null; echo "make: $?"; sed -i 's/renamed/numbers/' src/numbers.c
good make; $p sorting | head -n 1

echo "-- without make"
echo 'int missing(int x) { return x + 6; }' > src/found.c; good cc -o two src/broken.c src/found.c; ./two; echo "code $?"
( cd out || exit; good cc -c ../src/found.c; good ar rcs libfound.a found.o; good cc -o ../three broken.o -L. -lfound ); ./three
echo "code $?"
cat > options.c <<'END'
#include <stdio.h>
#ifdef EXTRA
#define VALUE EXTRA
#else
#define VALUE 0
#endif
#if defined(EXTRA) && EXTRA > 5
int large = 1;
#else
int large = 0;
#endif
int main(void) { printf("%d %d\n", VALUE, large); return VALUE != 0; }
END
for o in "" -DEXTRA -DEXTRA=9 "-DEXTRA=9 -UEXTRA"; do good cc $o -o options options.c; ./options; echo "[$o] $?"; done
good cc -E -DEXTRA=4321 options.c > options.i; grep -c 'main.*4321' options.i; good cc -c options.c; ls options*
