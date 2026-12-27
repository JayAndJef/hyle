// Time: the clocks, pauses, and the time zone from `TZ`.

#include "check.h"
#include <sys/time.h>

static double seconds_of(clockid_t clock) {
    struct timespec t;
    if (clock_gettime(clock, &t) == -1 || t.tv_nsec < 0 || t.tv_nsec >= 1000000000) return -1;
    return (double)t.tv_sec + (double)t.tv_nsec / 1e9;
}

static void clocks(void) {
    struct timespec t;
    struct timeval v;
    double real = seconds_of(CLOCK_REALTIME), steady = seconds_of(CLOCK_MONOTONIC);
    // The date of the computer is after 2020.
    CHECK(real > 1577836800.0);
    CHECK(steady > 0);
    // Linux reads this one from a clock that can be a little behind.
    CHECK(time(NULL) - (time_t)real <= 1 && time(NULL) - (time_t)real >= -1);
    time_t stored = 0, returned = time(&stored);
    CHECK(stored == returned);
    CHECK_IS(gettimeofday(&v, NULL), 0);
    CHECK((double)v.tv_sec + (double)v.tv_usec / 1e6 - real < 1.0 && v.tv_usec < 1000000);
    CHECK_IS(timespec_get(&t, TIME_UTC), TIME_UTC);
    CHECK((double)t.tv_sec - real < 2.0);

    CHECK_IS(clock_getres(CLOCK_REALTIME, &t), 0);
    CHECK(t.tv_sec == 0 && t.tv_nsec > 0);
    CHECK_IS(clock_getres(CLOCK_MONOTONIC, &t), 0);
    CHECK(t.tv_sec == 0 && t.tv_nsec > 0);
    CHECK_IS(clock_getres(CLOCK_MONOTONIC, NULL), 0);
    CHECK_ERRNO(clock_gettime(9999, &t), EINVAL);
    CHECK_ERRNO(clock_getres(9999, &t), EINVAL);

    // Never backwards.
    int back = 0;
    double before = seconds_of(CLOCK_MONOTONIC);
    for (int i = 0; i < 2000; i++) {
        double next = seconds_of(CLOCK_MONOTONIC);
        back += next < before;
        before = next;
    }
    CHECK_IS(back, 0);

    // Both clocks count at the same speed.
    real = seconds_of(CLOCK_REALTIME), steady = seconds_of(CLOCK_MONOTONIC);
    rest(100);
    real = seconds_of(CLOCK_REALTIME) - real, steady = seconds_of(CLOCK_MONOTONIC) - steady;
    CHECK_TIME(real, 0.09, 1.0);
    CHECK_TIME(steady - real, -0.02, 0.02);
}

static void pauses(void) {
    static const int lengths[] = {1, 10, 55};
    struct timespec t = {0, 0}, left = {7, 7};
    for (size_t i = 0; i < sizeof lengths / sizeof *lengths; i++) {
        double before = now();
        t = (struct timespec){0, lengths[i] * 1000000L};
        CHECK_IS(nanosleep(&t, &left), 0);
        CHECK_TIME(now() - before, lengths[i] / 1000.0, lengths[i] / 1000.0 + 0.5);
    }
    t = (struct timespec){0, 0};
    CHECK_IS(nanosleep(&t, NULL), 0);
    t.tv_nsec = 1000000000;
    CHECK_ERRNO(nanosleep(&t, NULL), EINVAL);
    t.tv_nsec = -1;
    CHECK_ERRNO(nanosleep(&t, NULL), EINVAL);
    CHECK_IS(sleep(0), 0);
    double before = now();
    CHECK_IS(sleep(1), 0);
    CHECK_TIME(now() - before, 0.999, 2.0);
    before = now();
    CHECK_IS(usleep(20000), 0);
    CHECK_TIME(now() - before, 0.0199, 0.5);

    // `clock_nanosleep` returns its error, and leaves `errno` alone.
    before = now();
    t = (struct timespec){0, 20000000};
    CHECK_IS(clock_nanosleep(CLOCK_REALTIME, 0, &t, NULL), 0);
    CHECK_IS(clock_nanosleep(CLOCK_MONOTONIC, 0, &t, NULL), 0);
    CHECK_TIME(now() - before, 0.0399, 1.0);
    t.tv_nsec = 1000000000;
    CHECK_IS(clock_nanosleep(CLOCK_MONOTONIC, 0, &t, NULL), EINVAL);
    t.tv_nsec = 0;
    CHECK_IS(clock_nanosleep(9999, 0, &t, NULL), EINVAL);

    // Until a certain moment, for both clocks. One in the past is no reason to wait.
    for (int way = 0; way < 2; way++) {
        clockid_t clock = way ? CLOCK_REALTIME : CLOCK_MONOTONIC;
        CHECK_IS(clock_gettime(clock, &t), 0);
        t.tv_nsec += 60000000;
        if (t.tv_nsec >= 1000000000) t.tv_sec++, t.tv_nsec -= 1000000000;
        before = now();
        CHECK_IS(clock_nanosleep(clock, TIMER_ABSTIME, &t, NULL), 0);
        CHECK_TIME(now() - before, 0.055, 0.5);
        before = now();
        CHECK_IS(clock_nanosleep(clock, TIMER_ABSTIME, &t, NULL), 0);
        CHECK_TIME(now() - before, 0, 0.05);
    }
}

static int shows(time_t t, const char *wanted) {
    char text[64];
    struct tm *parts = localtime(&t);
    return parts != NULL && strftime(text, sizeof text, "%Y-%m-%d %H:%M:%S %Z %z", parts) > 0 &&
           strcmp(text, wanted) == 0;
}

static void zones(void) {
    struct tm parts;
    char text[32];
    time_t t = 1700000000;
    setenv("TZ", "CET-1CEST,M3.5.0,M10.5.0/3", 1);
    tzset();
    CHECK(strcmp(tzname[0], "CET") == 0 && strcmp(tzname[1], "CEST") == 0);
    CHECK_IS(timezone, -3600);
    CHECK(daylight != 0);
    CHECK(shows(1700000000, "2023-11-14 23:13:20 CET +0100"));
    CHECK(shows(1690000000, "2023-07-22 06:26:40 CEST +0200"));
    // The second before and after the change to summer, and to winter.
    CHECK(shows(1711846799, "2024-03-31 01:59:59 CET +0100"));
    CHECK(shows(1711846800, "2024-03-31 03:00:00 CEST +0200"));
    CHECK(shows(1729990799, "2024-10-27 02:59:59 CEST +0200"));
    CHECK(shows(1729990800, "2024-10-27 02:00:00 CET +0100"));
    CHECK(localtime_r(&t, &parts) == &parts);
    CHECK(parts.tm_hour == 23 && parts.tm_isdst == 0 && parts.tm_yday == 317 && parts.tm_wday == 2);
    CHECK_IS(mktime(&parts), 1700000000);
    memset(&parts, 0, sizeof parts);
    parts.tm_year = 123;
    parts.tm_mon = 6;
    parts.tm_mday = 22 + 31;  // The 53rd of July is the 22nd of August.
    parts.tm_isdst = -1;
    CHECK_IS(mktime(&parts), 1692655200);
    CHECK(parts.tm_mon == 7 && parts.tm_mday == 22 && parts.tm_isdst == 1);

    setenv("TZ", "UTC0", 1);
    CHECK(strcmp(ctime(&t), "Tue Nov 14 22:13:20 2023\n") == 0);
    CHECK(ctime_r(&t, text) == text && strcmp(text, "Tue Nov 14 22:13:20 2023\n") == 0);
    setenv("TZ", "<+0330>-3:30", 1);
    CHECK(shows(1700000000, "2023-11-15 01:43:20 +0330 +0330"));
    CHECK_IS(timezone, -12600);
}

static void with_getdate(void) {
    CHECK_IS(make_file("masks", "%d.%m.%Y\n%Y-%m-%d %H:%M:%S\n"), 0);
    unsetenv("DATEMSK");
    CHECK(getdate("2024-02-29 12:30:15") == NULL);
    CHECK_IS(getdate_err, 1);
    setenv("DATEMSK", "missing", 1);
    CHECK(getdate("2024-02-29 12:30:15") == NULL);
    CHECK(getdate_err == 2 || getdate_err == 3);
    setenv("DATEMSK", "masks", 1);
    struct tm *parts = getdate("2024-02-29 12:30:15");
    CHECK(parts != NULL && parts->tm_year == 124 && parts->tm_mon == 1 && parts->tm_mday == 29);
    CHECK(parts != NULL && parts->tm_hour == 12 && parts->tm_min == 30 && parts->tm_sec == 15);
    CHECK(getdate("no date") == NULL);
    CHECK_IS(getdate_err, 7);
}

int main(int argc, char **argv) {
    START("clocks");
    enter_folder("/tmp");
    RUN(clocks);
    RUN(pauses);
    RUN(zones);
    RUN_IN_FOLDER(with_getdate);
    return END();
}
