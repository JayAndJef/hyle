# The functions of POSIX

This page lists every function, macro and variable that POSIX describes in its index of [System Interfaces](https://pubs.opengroup.org/onlinepubs/9799919799/idx/functions.html), 1,243 names, and says what [a Unix program](unix.md) in Hyle can expect of it. The groups come from Hyle, and not from the standard.

- **As in POSIX:** it does what the standard says.
- **Different:** it works, and the difference is named here or on the page behind the link.
- **Missing:** it always fails, with the error that is named here.

**Not done:** Threads and the network, which [come with M17](#threads-and-the-network).

## Programs

[Explained here](unix.md#programs).

| Functions | | |
|---|---|---|
| `fork`, `_Fork` | Different | [Memory counts at once](unix.md#programs) |
| `execl`, `execle`, `execlp`, `execv`, `execve`, `execvp`, `fexecve` | Different | [The mark for untrusted files](unix.md#programs). `execlp`, `execvp` and `posix_spawnp` start `/bin/sh` for a file that is no program, as POSIX wants. `musl` alone does not |
| `posix_spawn`, `posix_spawnp`, `posix_spawnattr_destroy`, `posix_spawnattr_getflags`, `posix_spawnattr_getpgroup`, `posix_spawnattr_getsigdefault`, `posix_spawnattr_getsigmask`, `posix_spawnattr_init`, `posix_spawnattr_setflags`, `posix_spawnattr_setpgroup`, `posix_spawnattr_setsigdefault`, `posix_spawnattr_setsigmask`, `posix_spawn_file_actions_addclose`, `posix_spawn_file_actions_adddup2`, `posix_spawn_file_actions_addopen`, `posix_spawn_file_actions_destroy`, `posix_spawn_file_actions_init`, `posix_spawn_file_actions_addchdir`, `posix_spawn_file_actions_addfchdir` | As in POSIX | `POSIX_SPAWN_SETSID` fails with `EPERM`. Hyle replaces `posix_spawn` of `musl`, and adds the last two names |
| `posix_spawnattr_getschedparam`, `posix_spawnattr_getschedpolicy`, `posix_spawnattr_setschedparam`, `posix_spawnattr_setschedpolicy` | Missing | `ENOSYS` |
| `wait`, `waitid`, `waitpid` | Different | Nothing stops or goes on. After `exec`, a program does not know the groups of the children that it had before. So waiting for a group that has nobody fails with `ECHILD` only when none of its children runs any more. If it had waited for a group before `exec`, results that it had not fetched yet are lost |
| `_exit`, `_Exit`, `exit`, `quick_exit` | Different | All that the program has started ends too |
| `abort`, `assert`, `at_quick_exit`, `atexit` | As in POSIX |  |
| `system`, `popen`, `pclose` | As in POSIX | With `/bin/sh` |
| `getpid`, `getppid`, `getpgid`, `getpgrp`, `getsid` | As in POSIX | The number of the session is that of the first program in the pot. For programs of other sessions, `ESRCH` |
| `setpgid` | Different | Works also for a child that has called `exec` already, where POSIX has `EACCES` |
| `setsid` | Missing | `EPERM` |
| `nice`, `getpriority`, `setpriority` | Different | The value is always 0. Setting 0 works, everything else fails with `EPERM` |
| `getrlimit` | Different | Fixed: 256 descriptors, the size of the stack, the limit of the pot for `RLIMIT_AS`, and otherwise no limit |
| `setrlimit` | Different | Success if nothing changes, otherwise `EPERM` |
| `getrusage`, `times`, `clock` | Different | [No processor time](unix.md#time) |
| `sched_yield` | As in POSIX |  |
| `sched_get_priority_max`, `sched_get_priority_min`, `sched_getparam`, `sched_getscheduler`, `sched_rr_get_interval`, `sched_setparam`, `sched_setscheduler` | Missing | `ENOSYS` |

## Signals

[Explained here](unix.md#signals).

| Functions | | |
|---|---|---|
| `kill`, `killpg`, `raise` | Different | Not for signals that stop. `ESRCH` outside of the session |
| `sigaction`, `signal` | Different | [When a handler runs](unix.md#signals) |
| `sigprocmask`, `sigpending`, `sigsuspend`, `pause`, `siglongjmp`, `sigsetjmp` | As in POSIX |  |
| `sigtimedwait`, `sigwait`, `sigwaitinfo` | Different | `si_pid` is 0, apart from `SIGCHLD` |
| `sigaltstack` | Different | Is stored and used, but a stack that is full still ends the program |
| `sigqueue` | Missing | `ENOSYS` |
| `sigaddset`, `sigdelset`, `sigemptyset`, `sigfillset`, `sigismember`, `psiginfo`, `psignal` | As in POSIX | They ask nobody |
| `sig2str`, `str2sig` | As in POSIX | `musl` lacks them, so Hyle adds them |
| `alarm` | Different | [`SIGALRM` comes only in certain functions](unix.md#signals) |
| `timer_create`, `timer_delete`, `timer_getoverrun`, `timer_gettime`, `timer_settime` | Missing | `ENOSYS`. Later with Threads |

## Descriptors

[Explained here](unix.md#descriptors-and-files).

| Functions | | |
|---|---|---|
| `open`, `openat`, `creat` | Different | `O_NONBLOCK`, `O_APPEND`, and the files in `/dev`. `O_SYNC` is always so. The rights in the third argument are not used |
| `close`, `posix_close`, `dup`, `dup2`, `dup3` | As in POSIX |  |
| `fcntl` | Different | `F_SETFL` changes only `O_NONBLOCK`. Locks fail with `ENOLCK`, and `F_SETOWN` with `EINVAL` |
| `lockf` | Missing | `ENOLCK` |
| `read`, `readv`, `write`, `writev` | As in POSIX |  |
| `pread`, `pwrite` | As in POSIX |  |
| `lseek` | As in POSIX | A `write` far behind the end fills the gap, as for `ftruncate`. `SEEK_HOLE` and `SEEK_DATA` treat the whole file as data |
| `pipe`, `pipe2` | As in POSIX | `ENFILE` if there are 128 pipes in Hyle |
| `poll`, `ppoll`, `pselect`, `select` | As in POSIX | Files are always ready. A pipe without a writer gives `POLLHUP`, and one without a reader `POLLERR`. `FD_SETSIZE` is 1,024 |
| `FD_CLR`, `FD_ISSET`, `FD_SET`, `FD_ZERO` | As in POSIX | They ask nobody |
| `fsync`, `fdatasync`, `sync` | As in POSIX | There is nothing left to do. For something that is no file or folder, `EINVAL` |
| `posix_fadvise` | As in POSIX | Success without effect, which POSIX allows |
| `posix_fallocate` | Missing | `ENOTSUP` |
| `ftruncate`, `truncate` | As in POSIX | A long gap is written in steps of 1 MiB, so it takes time and room |
| `isatty`, `ttyname`, `ttyname_r`, `ctermid` | As in POSIX | The name is `/dev/tty` |
| `posix_devctl` | Missing | Not declared |

## Files and folders

[Explained here](unix.md#descriptors-and-files).

| Functions | | |
|---|---|---|
| `stat`, `lstat`, `fstat`, `fstatat` | Different | [Fixed owner and rights](unix.md#users-and-rights). Only one time. `st_nlink` is always 1. [Things that are no files](unix.md#descriptors-and-files) |
| `access`, `faccessat` | Different | Looks whether the program may change the place. `EROFS` in `/bin` and `/usr` |
| `chmod`, `fchmod`, `fchmodat` | Different | [See there](unix.md#users-and-rights) |
| `chown`, `fchown`, `fchownat`, `lchown` | Different | [See there](unix.md#users-and-rights) |
| `umask` | Different | Has no effect |
| `utimensat`, `futimens`, `utimes` | Different | The time of the last access is ignored |
| `mkdir`, `mkdirat`, `rmdir`, `remove`, `rename`, `renameat` | As in POSIX | `rename` between the disk, `/tmp` and `/usb` fails with `EXDEV` |
| `unlink`, `unlinkat` | Different | For a folder, `unlink` fails with `EISDIR`, as on Linux. POSIX has `EPERM` there, but many programs know only the other one |
| `symlink`, `symlinkat`, `readlink`, `readlinkat`, `realpath` | As in POSIX | `EPERM` on a stick |
| `link`, `linkat` | Missing | `EPERM` |
| `mkfifo`, `mkfifoat`, `mknod`, `mknodat` | Missing | `EPERM` |
| `chdir`, `fchdir`, `getcwd` | Different | A folder is remembered by its path |
| `opendir`, `fdopendir`, `closedir`, `readdir`, `readdir_r`, `rewinddir`, `seekdir`, `telldir`, `scandir`, `alphasort`, `dirfd`, `posix_getdents` | As in POSIX | `.` and `..` come first |
| `nftw` | As in POSIX |  |
| `mkdtemp`, `mkostemp`, `mkstemp`, `tmpfile`, `tmpnam` | As in POSIX | In `/tmp` |
| `statvfs`, `fstatvfs` | Different | The free room is right. The numbers of files are 0 |
| `pathconf`, `fpathconf`, `sysconf`, `confstr` | As in POSIX | With [these limits](unix.md#limits) |

## Users

[Explained here](unix.md#users-and-rights).

| Functions | | |
|---|---|---|
| `getuid`, `geteuid`, `getgid`, `getegid`, `getresuid`, `getresgid`, `getgroups` | Different | Always 1000. There are no further groups |
| `setuid`, `seteuid`, `setgid`, `setegid`, `setreuid`, `setregid`, `setresuid`, `setresgid` | Different | Success with 1000, otherwise `EPERM` |
| `getpwnam`, `getpwnam_r`, `getpwuid`, `getpwuid_r`, `getpwent`, `setpwent`, `endpwent`, `getgrnam`, `getgrnam_r`, `getgrgid`, `getgrgid_r`, `getgrent`, `setgrent`, `endgrent` | As in POSIX | From `/usr/etc/passwd` and `/usr/etc/group` |
| `getlogin`, `getlogin_r` | Different | What `LOGNAME` says |
| `getutxent`, `getutxid`, `getutxline`, `pututxline`, `setutxent`, `endutxent` | Missing | There are no entries, and all of them return a null pointer |

## Memory

[Explained here](unix.md#memory).

| Functions | | |
|---|---|---|
| `mmap`, `munmap` | Different | [See there](unix.md#memory) |
| `mprotect` | Different | Only from `PROT_NONE` to something else. `ENOMEM` at the limit, otherwise `ENOTSUP` |
| `msync` | As in POSIX | There is nothing left to do |
| `mlock`, `mlockall`, `munlock`, `munlockall` | As in POSIX | All memory is always in RAM. `MCL_ONFAULT` and similar change nothing |
| `posix_madvise` | As in POSIX | Success without effect |
| `shm_open`, `shm_unlink` | Missing | `ENOSYS` |
| `posix_mem_offset`, `posix_typed_mem_get_info`, `posix_typed_mem_open` | Missing | Not declared |

## The terminal

[Explained here](unix.md#the-terminal).

| Functions | | |
|---|---|---|
| `tcgetattr`, `tcsetattr` | Different | [The table there](unix.md#the-terminal) |
| `tcgetpgrp`, `tcsetpgrp`, `tcgetsid` | Different | A program that is not in front gets `EIO` when it reads |
| `tcgetwinsize` | As in POSIX |  |
| `tcsetwinsize` | Missing | `EPERM` |
| `tcdrain`, `tcflush` | As in POSIX |  |
| `tcflow`, `tcsendbreak` | Different | Success without effect |
| `cfgetispeed`, `cfgetospeed`, `cfsetispeed`, `cfsetospeed` | As in POSIX | They ask nobody |
| `posix_openpt`, `grantpt`, `unlockpt`, `ptsname`, `ptsname_r` | Missing | `posix_openpt` fails with `ENOSYS`, so nobody can have a descriptor for the others |

## Time

[Explained here](unix.md#time).

| Functions | | |
|---|---|---|
| `clock_gettime`, `clock_getres`, `time`, `timespec_get` | As in POSIX | `CLOCK_PROCESS_CPUTIME_ID` and `CLOCK_THREAD_CPUTIME_ID` fail with `EINVAL` |
| `clock_settime` | Missing | `EPERM` |
| `clock_nanosleep`, `nanosleep`, `sleep` | As in POSIX |  |
| `clock_getcpuclockid` | Missing | `ENOSYS` |
| `localtime`, `localtime_r`, `mktime`, `tzset`, `timezone`, `tzname`, `daylight`, `ctime`, `ctime_r` | As in POSIX | The zone comes from `TZ` or [`clock`](clock.md#zone) |
| `getdate`, `getdate_err` | As in POSIX |  |

## The computer

[Explained here](unix.md#what-a-program-finds).

| Functions | | |
|---|---|---|
| `uname`, `gethostname` | As in POSIX | `Hyle` and `hyle` |
| `gethostid` | Different | Always 0 |
| `getentropy` | As in POSIX | `ENOSYS` if the computer has no good source |
| `syslog`, `openlog`, `closelog`, `setlogmask` | Different | The text is lost, because no session may write to [`log`](log-server.md). `LOG_PERROR` works |
| `fmtmsg`, `wordexp`, `wordfree` | As in POSIX | `wordexp` uses `/bin/sh` |

## Between programs

| Functions | | |
|---|---|---|
| `ftok` | As in POSIX |  |
| `msgctl`, `msgget`, `msgrcv`, `msgsnd`, `semctl`, `semget`, `semop`, `shmat`, `shmctl`, `shmdt`, `shmget` | Missing | `ENOSYS` |
| `mq_close`, `mq_getattr`, `mq_notify`, `mq_open`, `mq_receive`, `mq_send`, `mq_setattr`, `mq_timedreceive`, `mq_timedsend`, `mq_unlink` | Missing | `ENOSYS` |
| `dlopen`, `dlsym`, `dladdr` | Missing | Return an error. `dlerror` says that it is not supported |
| `dlclose`, `dlerror` | As in POSIX |  |
| `dbm_clearerr`, `dbm_close`, `dbm_delete`, `dbm_error`, `dbm_fetch`, `dbm_firstkey`, `dbm_nextkey`, `dbm_open`, `dbm_store` | Missing | Not declared |

## Threads and the network

**All of these come with M17.** Until then, they are missing. `pthread_create`, `aio_read`, `aio_write`, `aio_fsync` and `lio_listio` fail with `EAGAIN`, `thrd_create` with `thrd_nomem`, `sem_open` with `ENOSYS`, and `socket` and `socketpair` with `EAFNOSUPPORT`. What needs neither a second Thread nor a socket works already as in POSIX, such as `pthread_mutex_lock`, `pthread_once`, `pthread_self` and `htons`.

**Threads:** `call_once`, `cnd_broadcast`, `cnd_destroy`, `cnd_init`, `cnd_signal`, `cnd_timedwait`, `cnd_wait`, `mtx_destroy`, `mtx_init`, `mtx_lock`, `mtx_timedlock`, `mtx_trylock`, `mtx_unlock`, `pthread_atfork`, `pthread_attr_destroy`, `pthread_attr_getdetachstate`, `pthread_attr_getguardsize`, `pthread_attr_getinheritsched`, `pthread_attr_getschedparam`, `pthread_attr_getschedpolicy`, `pthread_attr_getscope`, `pthread_attr_getstack`, `pthread_attr_getstacksize`, `pthread_attr_init`, `pthread_attr_setdetachstate`, `pthread_attr_setguardsize`, `pthread_attr_setinheritsched`, `pthread_attr_setschedparam`, `pthread_attr_setschedpolicy`, `pthread_attr_setscope`, `pthread_attr_setstack`, `pthread_attr_setstacksize`, `pthread_barrier_destroy`, `pthread_barrier_init`, `pthread_barrier_wait`, `pthread_barrierattr_destroy`, `pthread_barrierattr_getpshared`, `pthread_barrierattr_init`, `pthread_barrierattr_setpshared`, `pthread_cancel`, `pthread_cleanup_pop`, `pthread_cleanup_push`, `pthread_cond_broadcast`, `pthread_cond_clockwait`, `pthread_cond_destroy`, `pthread_cond_init`, `pthread_cond_signal`, `pthread_cond_timedwait`, `pthread_cond_wait`, `pthread_condattr_destroy`, `pthread_condattr_getclock`, `pthread_condattr_getpshared`, `pthread_condattr_init`, `pthread_condattr_setclock`, `pthread_condattr_setpshared`, `pthread_create`, `pthread_detach`, `pthread_equal`, `pthread_exit`, `pthread_getcpuclockid`, `pthread_getschedparam`, `pthread_getspecific`, `pthread_join`, `pthread_key_create`, `pthread_key_delete`, `pthread_kill`, `pthread_mutex_clocklock`, `pthread_mutex_consistent`, `pthread_mutex_destroy`, `pthread_mutex_getprioceiling`, `pthread_mutex_init`, `pthread_mutex_lock`, `pthread_mutex_setprioceiling`, `pthread_mutex_timedlock`, `pthread_mutex_trylock`, `pthread_mutex_unlock`, `pthread_mutexattr_destroy`, `pthread_mutexattr_getprioceiling`, `pthread_mutexattr_getprotocol`, `pthread_mutexattr_getpshared`, `pthread_mutexattr_getrobust`, `pthread_mutexattr_gettype`, `pthread_mutexattr_init`, `pthread_mutexattr_setprioceiling`, `pthread_mutexattr_setprotocol`, `pthread_mutexattr_setpshared`, `pthread_mutexattr_setrobust`, `pthread_mutexattr_settype`, `pthread_once`, `pthread_rwlock_clockrdlock`, `pthread_rwlock_clockwrlock`, `pthread_rwlock_destroy`, `pthread_rwlock_init`, `pthread_rwlock_rdlock`, `pthread_rwlock_timedrdlock`, `pthread_rwlock_timedwrlock`, `pthread_rwlock_tryrdlock`, `pthread_rwlock_trywrlock`, `pthread_rwlock_unlock`, `pthread_rwlock_wrlock`, `pthread_rwlockattr_destroy`, `pthread_rwlockattr_getpshared`, `pthread_rwlockattr_init`, `pthread_rwlockattr_setpshared`, `pthread_self`, `pthread_setcancelstate`, `pthread_setcanceltype`, `pthread_setschedparam`, `pthread_setschedprio`, `pthread_setspecific`, `pthread_sigmask`, `pthread_spin_destroy`, `pthread_spin_init`, `pthread_spin_lock`, `pthread_spin_trylock`, `pthread_spin_unlock`, `pthread_testcancel`, `sem_clockwait`, `sem_close`, `sem_destroy`, `sem_getvalue`, `sem_init`, `sem_open`, `sem_post`, `sem_timedwait`, `sem_trywait`, `sem_unlink`, `sem_wait`, `thrd_create`, `thrd_current`, `thrd_detach`, `thrd_equal`, `thrd_exit`, `thrd_join`, `thrd_sleep`, `thrd_yield`, `tss_create`, `tss_delete`, `tss_get`, `tss_set`

**Reading and writing in the background:** `aio_cancel`, `aio_error`, `aio_fsync`, `aio_read`, `aio_return`, `aio_suspend`, `aio_write`, `lio_listio`

**The network:** `accept`, `accept4`, `bind`, `connect`, `endhostent`, `endnetent`, `endprotoent`, `endservent`, `freeaddrinfo`, `gai_strerror`, `getaddrinfo`, `gethostent`, `getnameinfo`, `getnetbyaddr`, `getnetbyname`, `getnetent`, `getpeername`, `getprotobyname`, `getprotobynumber`, `getprotoent`, `getservbyname`, `getservbyport`, `getservent`, `getsockname`, `getsockopt`, `htonl`, `htons`, `if_freenameindex`, `if_indextoname`, `if_nameindex`, `if_nametoindex`, `in6addr_any`, `in6addr_loopback`, `inet_addr`, `inet_ntoa`, `inet_ntop`, `inet_pton`, `listen`, `ntohl`, `ntohs`, `recv`, `recvfrom`, `recvmsg`, `send`, `sendmsg`, `sendto`, `sethostent`, `setnetent`, `setprotoent`, `setservent`, `setsockopt`, `shutdown`, `sockatmark`, `socket`, `socketpair`

## What the library does alone

These ask nobody, or only through functions above. They are as in POSIX, because `musl` is. Exceptions stand at the end.

**Atomic operations, from the compiler:** `atomic_compare_exchange_strong`, `atomic_compare_exchange_strong_explicit`, `atomic_compare_exchange_weak`, `atomic_compare_exchange_weak_explicit`, `atomic_exchange`, `atomic_exchange_explicit`, `atomic_fetch_add`, `atomic_fetch_add_explicit`, `atomic_fetch_and`, `atomic_fetch_and_explicit`, `atomic_fetch_or`, `atomic_fetch_or_explicit`, `atomic_fetch_sub`, `atomic_fetch_sub_explicit`, `atomic_fetch_xor`, `atomic_fetch_xor_explicit`, `atomic_flag_clear`, `atomic_flag_clear_explicit`, `atomic_flag_test_and_set`, `atomic_flag_test_and_set_explicit`, `atomic_init`, `atomic_is_lock_free`, `atomic_load`, `atomic_load_explicit`, `atomic_signal_fence`, `atomic_store`, `atomic_store_explicit`, `atomic_thread_fence`, `kill_dependency`

**Calculating with time:** `asctime`, `asctime_r`, `difftime`, `gmtime`, `gmtime_r`, `strftime`, `strptime`, `wcsftime`

**Characters of several bytes:** `btowc`, `c16rtomb`, `c32rtomb`, `mblen`, `mbrlen`, `mbrtoc16`, `mbrtoc32`, `mbrtowc`, `mbsinit`, `mbsnrtowcs`, `mbsrtowcs`, `mbstowcs`, `mbtowc`, `wcrtomb`, `wcsnrtombs`, `wcsrtombs`, `wcstombs`, `wctob`, `wctomb`

**Complex numbers:** `CMPLX`, `CMPLXF`, `CMPLXL`, `cabs`, `cabsf`, `cabsl`, `cacos`, `cacosf`, `cacosh`, `cacoshf`, `cacoshl`, `cacosl`, `carg`, `cargf`, `cargl`, `casin`, `casinf`, `casinh`, `casinhf`, `casinhl`, `casinl`, `catan`, `catanf`, `catanh`, `catanhf`, `catanhl`, `catanl`, `ccos`, `ccosf`, `ccosh`, `ccoshf`, `ccoshl`, `ccosl`, `cexp`, `cexpf`, `cexpl`, `cimag`, `cimagf`, `cimagl`, `clog`, `clogf`, `clogl`, `conj`, `conjf`, `conjl`, `cpow`, `cpowf`, `cpowl`, `cproj`, `cprojf`, `cprojl`, `creal`, `crealf`, `creall`, `csin`, `csinf`, `csinh`, `csinhf`, `csinhl`, `csinl`, `csqrt`, `csqrtf`, `csqrtl`, `ctan`, `ctanf`, `ctanh`, `ctanhf`, `ctanhl`, `ctanl`

**Errors:** `strerror`

**Jumps:** `longjmp`, `setjmp`

**Kinds of characters:** `isalnum`, `isalnum_l`, `isalpha`, `isalpha_l`, `isblank`, `isblank_l`, `iscntrl`, `iscntrl_l`, `isdigit`, `isdigit_l`, `isgraph`, `isgraph_l`, `islower`, `islower_l`, `isprint`, `isprint_l`, `ispunct`, `ispunct_l`, `isspace`, `isspace_l`, `isupper`, `isupper_l`, `iswalnum`, `iswalnum_l`, `iswalpha`, `iswalpha_l`, `iswblank`, `iswblank_l`, `iswcntrl`, `iswcntrl_l`, `iswctype`, `iswctype_l`, `iswdigit`, `iswdigit_l`, `iswgraph`, `iswgraph_l`, `iswlower`, `iswlower_l`, `iswprint`, `iswprint_l`, `iswpunct`, `iswpunct_l`, `iswspace`, `iswspace_l`, `iswupper`, `iswupper_l`, `iswxdigit`, `iswxdigit_l`, `isxdigit`, `isxdigit_l`, `tolower`, `tolower_l`, `toupper`, `toupper_l`, `towctrans`, `towctrans_l`, `towlower`, `towlower_l`, `towupper`, `towupper_l`, `wcswidth`, `wctrans`, `wctrans_l`, `wctype`, `wctype_l`, `wcwidth`

**Languages and catalogues:** `bind_textdomain_codeset`, `bindtextdomain`, `catclose`, `catgets`, `catopen`, `dcgettext`, `dcgettext_l`, `dcngettext`, `dcngettext_l`, `dgettext`, `dgettext_l`, `dngettext`, `dngettext_l`, `duplocale`, `freelocale`, `getlocalename_l`, `gettext`, `gettext_l`, `iconv`, `iconv_close`, `iconv_open`, `localeconv`, `newlocale`, `ngettext`, `ngettext_l`, `nl_langinfo`, `nl_langinfo_l`, `setlocale`, `strcoll`, `strfmon`, `strxfrm`, `textdomain`, `uselocale`, `wcscoll`, `wcsxfrm`

**Mathematics:** `acos`, `acosf`, `acosh`, `acoshf`, `acoshl`, `acosl`, `asin`, `asinf`, `asinh`, `asinhf`, `asinhl`, `asinl`, `atan`, `atan2`, `atan2f`, `atan2l`, `atanf`, `atanh`, `atanhf`, `atanhl`, `atanl`, `cbrt`, `cbrtf`, `cbrtl`, `ceil`, `ceilf`, `ceill`, `copysign`, `copysignf`, `copysignl`, `cos`, `cosf`, `cosh`, `coshf`, `coshl`, `cosl`, `erf`, `erfc`, `erfcf`, `erfcl`, `erff`, `erfl`, `exp`, `exp2`, `exp2f`, `exp2l`, `expf`, `expl`, `expm1`, `expm1f`, `expm1l`, `fabs`, `fabsf`, `fabsl`, `fdim`, `fdimf`, `fdiml`, `floor`, `floorf`, `floorl`, `fma`, `fmaf`, `fmal`, `fmax`, `fmaxf`, `fmaxl`, `fmin`, `fminf`, `fminl`, `fmod`, `fmodf`, `fmodl`, `fpclassify`, `frexp`, `frexpf`, `frexpl`, `hypot`, `hypotf`, `hypotl`, `ilogb`, `ilogbf`, `ilogbl`, `isfinite`, `isgreater`, `isgreaterequal`, `isinf`, `isless`, `islessequal`, `islessgreater`, `isnan`, `isnormal`, `isunordered`, `j0`, `j1`, `jn`, `ldexp`, `ldexpf`, `ldexpl`, `lgamma`, `lgammaf`, `lgammal`, `llrint`, `llrintf`, `llrintl`, `llround`, `llroundf`, `llroundl`, `log`, `log10`, `log10f`, `log10l`, `log1p`, `log1pf`, `log1pl`, `log2`, `log2f`, `log2l`, `logb`, `logbf`, `logbl`, `logf`, `logl`, `lrint`, `lrintf`, `lrintl`, `lround`, `lroundf`, `lroundl`, `modf`, `modff`, `modfl`, `nan`, `nanf`, `nanl`, `nearbyint`, `nearbyintf`, `nearbyintl`, `nextafter`, `nextafterf`, `nextafterl`, `nexttoward`, `nexttowardf`, `nexttowardl`, `pow`, `powf`, `powl`, `remainder`, `remainderf`, `remainderl`, `remquo`, `remquof`, `remquol`, `rint`, `rintf`, `rintl`, `round`, `roundf`, `roundl`, `scalbln`, `scalblnf`, `scalblnl`, `scalbn`, `scalbnf`, `scalbnl`, `signbit`, `signgam`, `sin`, `sinf`, `sinh`, `sinhf`, `sinhl`, `sinl`, `sqrt`, `sqrtf`, `sqrtl`, `tan`, `tanf`, `tanh`, `tanhf`, `tanhl`, `tanl`, `tgamma`, `tgammaf`, `tgammal`, `trunc`, `truncf`, `truncl`, `y0`, `y1`, `yn`

**Memory for the program:** `aligned_alloc`, `calloc`, `free`, `malloc`, `posix_memalign`, `realloc`, `reallocarray`

**Numbers from text, sorting:** `a64l`, `abs`, `atof`, `atoi`, `atol`, `atoll`, `bsearch`, `div`, `imaxabs`, `imaxdiv`, `l64a`, `labs`, `ldiv`, `llabs`, `lldiv`, `qsort`, `qsort_r`, `strtod`, `strtof`, `strtoimax`, `strtol`, `strtold`, `strtoll`, `strtoul`, `strtoull`, `strtoumax`, `wcstod`, `wcstof`, `wcstoimax`, `wcstol`, `wcstold`, `wcstoll`, `wcstoul`, `wcstoull`, `wcstoumax`

**Numbers that only look random:** `drand48`, `erand48`, `initstate`, `jrand48`, `lcong48`, `lrand48`, `mrand48`, `nrand48`, `rand`, `random`, `seed48`, `setstate`, `srand`, `srand48`, `srandom`

**Old encryption:** `crypt`, `encrypt`

**Patterns:** `fnmatch`, `glob`, `regcomp`, `regerror`, `regexec`

**Reading and writing with `FILE`:** `asprintf`, `clearerr`, `dprintf`, `fclose`, `feof`, `ferror`, `fflush`, `fgetc`, `fgetpos`, `fgets`, `fgetwc`, `fgetws`, `fileno`, `flockfile`, `fmemopen`, `fopen`, `fprintf`, `fputc`, `fputs`, `fputwc`, `fputws`, `fread`, `freopen`, `fscanf`, `fseek`, `fsetpos`, `ftell`, `ftrylockfile`, `funlockfile`, `fwide`, `fwprintf`, `fwrite`, `fwscanf`, `getc`, `getc_unlocked`, `getchar`, `getchar_unlocked`, `getdelim`, `getline`, `getwc`, `getwchar`, `open_memstream`, `open_wmemstream`, `perror`, `printf`, `putc`, `putc_unlocked`, `putchar`, `putchar_unlocked`, `puts`, `putwc`, `putwchar`, `rewind`, `scanf`, `setbuf`, `setvbuf`, `snprintf`, `sprintf`, `sscanf`, `stderr`, `stdin`, `stdout`, `swprintf`, `swscanf`, `ungetc`, `ungetwc`, `vasprintf`, `vdprintf`, `vfprintf`, `vfscanf`, `vfwprintf`, `vfwscanf`, `vprintf`, `vscanf`, `vsnprintf`, `vsprintf`, `vsscanf`, `vswprintf`, `vswscanf`, `vwprintf`, `vwscanf`, `wprintf`, `wscanf`

**Rounding and exceptions of floating point:** `feclearexcept`, `fegetenv`, `fegetexceptflag`, `fegetround`, `feholdexcept`, `feraiseexcept`, `fesetenv`, `fesetexceptflag`, `fesetround`, `fetestexcept`, `feupdateenv`

**Tables and trees:** `hcreate`, `hdestroy`, `hsearch`, `insque`, `lfind`, `lsearch`, `remque`, `tdelete`, `tfind`, `tsearch`, `twalk`

**Text and memory:** `memccpy`, `memchr`, `memcmp`, `memcpy`, `memmem`, `memmove`, `memset`, `stpcpy`, `stpncpy`, `strcasecmp`, `strcasecmp_l`, `strcat`, `strchr`, `strcmp`, `strcoll_l`, `strcpy`, `strcspn`, `strdup`, `strerror_l`, `strerror_r`, `strfmon_l`, `strftime_l`, `strlcat`, `strlcpy`, `strlen`, `strncasecmp`, `strncasecmp_l`, `strncat`, `strncmp`, `strncpy`, `strndup`, `strnlen`, `strpbrk`, `strrchr`, `strsignal`, `strspn`, `strstr`, `strtok`, `strtok_r`, `strxfrm_l`, `swab`, `wcpcpy`, `wcpncpy`, `wcscasecmp`, `wcscasecmp_l`, `wcscat`, `wcschr`, `wcscmp`, `wcscoll_l`, `wcscpy`, `wcscspn`, `wcsdup`, `wcslcat`, `wcslcpy`, `wcslen`, `wcsncasecmp`, `wcsncasecmp_l`, `wcsncat`, `wcsncmp`, `wcsncpy`, `wcsnlen`, `wcspbrk`, `wcsrchr`, `wcsspn`, `wcsstr`, `wcstok`, `wcsxfrm_l`, `wmemchr`, `wmemcmp`, `wmemcpy`, `wmemmove`, `wmemset`

**The environment:** `getenv`, `putenv`, `secure_getenv`, `setenv`, `unsetenv`

**The order of bytes:** `be16toh`, `be32toh`, `be64toh`, `htobe16`, `htobe32`, `htobe64`, `htole16`, `htole32`, `htole64`, `le16toh`, `le32toh`, `le64toh`

**Other:** `basename`, `dirname`, `environ`, `errno`, `fdopen`, `ffs`, `ffsl`, `ffsll`, `fseeko`, `ftello`, `getopt`, `getsubopt`, `globfree`, `optarg`, `opterr`, `optind`, `optopt`, `regfree`, `setkey`, `va_arg`, `va_copy`, `va_end`, `va_start`

### Where `musl` is not as POSIX

| What | State |
|---|---|
| `getlocalename_l`, `wcslcat`, `wcslcpy`, and the functions with `gettext` that end in `_l` | Missing: they are not declared, so a program that uses them cannot be compiled |
| `pthread_cond_clockwait`, `pthread_mutex_clocklock`, `pthread_rwlock_clockrdlock`, `pthread_rwlock_clockwrlock`, `sem_clockwait` | The same |
| `O_CLOFORK`, `FD_CLOFORK`, `F_DUPFD_CLOFORK` | The same. They are new in POSIX 2024 |
| `getentropy` for more than 256 bytes | `EIO` instead of `EINVAL` |
| `sysconf`, `pathconf` and the constants in `unistd.h` and `limits.h` | Hyle changes them, so that what is missing here is −1, and [the limits](unix.md#limits) are right. These options are missing: advisory information, asynchronous I/O, barriers, IPv6, job control, message passing, processor time, raw sockets, read-write locks, realtime signals, semaphores, shared memory, spin locks, Threads and all about them, and timers |
| `setlocale` | Accepts every name, and always means `C.UTF-8`, apart from `C` and `POSIX` |
| `crypt`, `encrypt` and `setkey` | Work, but the methods are old. Do not use them for new passwords |

## Errors

What the servers answer becomes one of these numbers in `errno`. Where a function above names an error of its own, that one counts.

| [Error of a server](protocol.md#errors) | `errno` |
|---|---|
| `InvalidArgument` | `EINVAL`. For a path that is too long, `ENAMETOOLONG` |
| `NotFound` | `ENOENT` for a path, `EBADF` for a stream, `ESRCH` for a program |
| `NotAllowed` | `EACCES` for a path, `EBADF` for a stream that is not for reading or writing, `EPERM` for a program |
| `AlreadyExists` | `EEXIST` |
| `LimitReached` | `EMFILE` for streams, but `ENFILE` for a new pipe if the program itself has at most 62 streams at `pipes`, `EAGAIN` for programs, `ENOMEM` for memory. Otherwise `EAGAIN` |
| `OutOfMemory` | `ENOMEM` |
| `Gone`, `UnknownOperation`, and everything that the layer does not know | `EIO` |
| `NotYet` | `EAGAIN`, if the program does not want to wait |

| [Error of `files`](files.md#errors) or `pipes` | `errno` |
|---|---|
| `NotAFolder`, `IsAFolder`, `NotEmpty` | `ENOTDIR`, `EISDIR`, `ENOTEMPTY` |
| `Full` | `ENOSPC`. For pipes `ENFILE` |
| `TooFar` | `EFBIG` |
| `PathTooLong` | `ENAMETOOLONG` |
| `DiskFailed` | `EIO` |
| `OtherPlace` | `EXDEV` |
| `NoReader` | `EPIPE`, after the signal `SIGPIPE` |

**These come from the layer itself:**

| Case | `errno` |
|---|---|
| A file that is no program, for `exec` | `ENOEXEC` |
| Too many words, or too large an environment | `E2BIG` |
| `wait` without a child | `ECHILD` |
| A request for terminals at something else | `ENOTTY` |
| An empty path | `ENOENT` |
| More than 40 links on the way, or `O_NOFOLLOW` and a link | `ELOOP` |
| `readlink` for something that is no link | `EINVAL` |
| A change to a folder that must stay, such as `/home`, or to something open on a stick | `EBUSY` |
| A change in `/bin`, `/usr` or `/dev` | `EROFS` |

**The end of a server** shows as `EIO` for all descriptors that led to it, also if a new one runs. For `files`, a new `open` works again.
