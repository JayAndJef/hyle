//! The numbers of the requests of `musl`, and of what goes with them.
//!
//! `musl` was written for Linux, so these are Linux's numbers for this processor, as its own files
//! have them. They mean something only between the library and the layer.

/// Makes constants with a short text.
macro_rules! constants {
    ($($name:ident = $number:expr;)*) => {
        $(
            #[doc = concat!("`", stringify!($name), "`")]
            pub const $name: u64 = $number;
        )*
    };
}

/// Requests.
pub mod request {
    constants! {
        READ = 0; WRITE = 1; OPEN = 2; CLOSE = 3; STAT = 4; FSTAT = 5; LSTAT = 6; POLL = 7;
        LSEEK = 8; MMAP = 9; MPROTECT = 10; MUNMAP = 11; BRK = 12; RT_SIGACTION = 13;
        RT_SIGPROCMASK = 14; IOCTL = 16; PREAD64 = 17; PWRITE64 = 18; READV = 19; WRITEV = 20;
        ACCESS = 21; PIPE = 22; SELECT = 23; SCHED_YIELD = 24; MREMAP = 25; MSYNC = 26;
        MADVISE = 28; DUP = 32; DUP2 = 33; PAUSE = 34; NANOSLEEP = 35; GETITIMER = 36;
        SETITIMER = 38; GETPID = 39; SOCKET = 41; SOCKETPAIR = 53; FORK = 57; EXECVE = 59;
        EXIT = 60; WAIT4 = 61; KILL = 62; UNAME = 63; FCNTL = 72; FLOCK = 73; FSYNC = 74;
        FDATASYNC = 75; TRUNCATE = 76; FTRUNCATE = 77; GETCWD = 79; CHDIR = 80; FCHDIR = 81;
        RENAME = 82; MKDIR = 83; RMDIR = 84; CREAT = 85; LINK = 86; UNLINK = 87; SYMLINK = 88;
        READLINK = 89; CHMOD = 90; FCHMOD = 91; CHOWN = 92; FCHOWN = 93; LCHOWN = 94; UMASK = 95;
        GETTIMEOFDAY = 96; GETRLIMIT = 97; GETRUSAGE = 98; SYSINFO = 99; TIMES = 100; GETUID = 102;
        SYSLOG = 103; GETGID = 104; SETUID = 105; SETGID = 106; GETEUID = 107; GETEGID = 108;
        SETPGID = 109; GETPPID = 110; SETSID = 112; SETREUID = 113; SETREGID = 114;
        GETGROUPS = 115; SETRESUID = 117; GETRESUID = 118; SETRESGID = 119; GETRESGID = 120;
        GETPGID = 121; GETSID = 124; RT_SIGPENDING = 127; RT_SIGTIMEDWAIT = 128;
        RT_SIGSUSPEND = 130; SIGALTSTACK = 131; UTIME = 132; MKNOD = 133; STATFS = 137;
        FSTATFS = 138; GETPRIORITY = 140; SETPRIORITY = 141; MLOCK = 149; MUNLOCK = 150;
        MLOCKALL = 151; MUNLOCKALL = 152; SETRLIMIT = 160; SYNC = 162; SETTIMEOFDAY = 164;
        GETTID = 186; TKILL = 200; FUTEX = 202; SCHED_GETAFFINITY = 204; GETDENTS64 = 217;
        SET_TID_ADDRESS = 218; FADVISE64 = 221; CLOCK_SETTIME = 227; CLOCK_GETTIME = 228;
        CLOCK_GETRES = 229; CLOCK_NANOSLEEP = 230; EXIT_GROUP = 231; UTIMES = 235; WAITID = 247;
        OPENAT = 257; MKDIRAT = 258; MKNODAT = 259; FCHOWNAT = 260; FUTIMESAT = 261;
        NEWFSTATAT = 262; UNLINKAT = 263; RENAMEAT = 264; LINKAT = 265; SYMLINKAT = 266;
        READLINKAT = 267; FCHMODAT = 268; FACCESSAT = 269; PSELECT6 = 270; PPOLL = 271;
        SET_ROBUST_LIST = 273; UTIMENSAT = 280; FALLOCATE = 285; DUP3 = 292; PIPE2 = 293;
        PREADV = 295; PWRITEV = 296; PRLIMIT64 = 302; SYNCFS = 306; RENAMEAT2 = 316;
        PREADV2 = 327; PWRITEV2 = 328;
        GETRANDOM = 318; EXECVEAT = 322; MLOCK2 = 325; FACCESSAT2 = 439; FCHMODAT2 = 452;
        // Only Hyle has these.
        HYLE_SPAWN = 0x4800_0001; HYLE_ZONE = 0x4800_0002; HYLE_LOOK = 0x4800_0003;
    }
}

/// `open` and `fcntl`.
pub mod file {
    constants! {
        WRITE_ONLY = 1; READ_WRITE = 2; ACCESS = 3; CREATE = 0o100; EXCLUSIVE = 0o200;
        TRUNCATE = 0o1000; APPEND = 0o2000; NEVER_WAIT = 0o4000; FOLDER = 0o200_000;
        NO_LINK = 0o400_000; CLOSE_AT_EXEC = 0o2_000_000; PATH = 0o10_000_000;
        LARGE = 0o100_000;
        AT_FOLDER = 0xffff_ffff_ffff_ff9c; AT_NO_LINK = 0x100; AT_REMOVE_FOLDER = 0x200;
        AT_FOLLOW = 0x400; AT_EMPTY = 0x1000; AT_NO_MOUNT = 0x800; AT_REAL_USER = 0x200;
        F_DUPFD = 0; F_GETFD = 1; F_SETFD = 2; F_GETFL = 3; F_SETFL = 4; F_GETLK = 5;
        F_SETLK = 6; F_SETLKW = 7; F_SETOWN = 8; F_GETOWN = 9; F_SETOWN_EX = 15;
        F_GETOWN_EX = 16; F_DUPFD_CLOEXEC = 1030;
        // For `pwritev2`: at this place, also if the file was opened with `APPEND`.
        NO_APPEND = 0x20;
        KIND = 0o170_000; IS_FILE = 0o100_000; IS_FOLDER = 0o040_000; IS_LINK = 0o120_000;
        IS_PIPE = 0o010_000; IS_DEVICE = 0o020_000;
        TIME_NOW = 0x3fff_ffff; TIME_OMIT = 0x3fff_fffe;
    }
}

/// `poll`.
pub mod event {
    constants! {
        IN = 1; PRIORITY = 2; OUT = 4; ERROR = 8; GONE = 16; INVALID = 32;
        IN_NORMAL = 0x40; OUT_NORMAL = 0x100;
    }
}

/// `mmap`.
pub mod memory {
    constants! {
        READ = 1; WRITE = 2; EXECUTE = 4;
        SHARED = 1; PRIVATE = 2; KIND = 15; FIXED = 0x10; ANONYMOUS = 0x20;
        FIXED_NO_REPLACE = 0x10_0000;
        DONT_NEED = 4; MAY_MOVE = 1; REMAP_FIXED = 2;
    }
}

/// `ioctl`.
pub mod device {
    constants! {
        TCGETS = 0x5401; TCSETS = 0x5402; TCSETSW = 0x5403; TCSETSF = 0x5404; TCSBRK = 0x5409;
        TCXONC = 0x540a; TCFLSH = 0x540b; TIOCGPGRP = 0x540f; TIOCSPGRP = 0x5410;
        TIOCGWINSZ = 0x5413; TIOCSWINSZ = 0x5414; FIONREAD = 0x541b; FIONBIO = 0x5421;
        TIOCGSID = 0x5429; FIONCLEX = 0x5450; FIOCLEX = 0x5451;
    }
}
