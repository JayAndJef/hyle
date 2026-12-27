//! Requests with the same answer for every program, and those about the whole system.

use protocol::memory::PAGE_SIZE;
use runtime::root::RootCalls;

use crate::caller::Caller;
use crate::errno::{About, Answer, Errno};
use crate::files::{USER, is_user};
use crate::layer::{Layer, Machine, Progress, Step};
use crate::numbers::request;
use crate::table::MAX_DESCRIPTORS;
use crate::time::Timespec;

/// How many programs `RLIMIT_NPROC` names: those of a pot but one.
const PROGRAMS: u64 = 63;

/// No limit, as `RLIM_INFINITY`.
const NO_LIMIT: u64 = u64::MAX;

/// How often in a second the time of `times` goes on.
const TICKS: u64 = 100;

/// The size of each text of `uname`.
const TEXT: usize = 65;

/// What `sysinfo` writes, without the empty rest.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct SystemInfo {
    /// How many seconds the computer has been running.
    seconds: u64,
    /// How much there was to do, which Hyle does not count.
    loads: [u64; 3],
    /// The memory of the pot in bytes.
    memory: u64,
    /// How much of it is free.
    free: u64,
    /// Shared memory, buffers, and memory on a disk.
    others: [u64; 4],
    /// How many programs there are.
    programs: u16,
    /// More memory, which only other processors have.
    high: [u64; 2],
    /// How many bytes one unit of memory has.
    unit: u32,
}

/// Returns success if all numbers are those of the user, or leave it as it is.
fn keep_user(numbers: &[u64]) -> Answer {
    let is_same = numbers.iter().all(|number| is_user(*number));
    is_same.then_some(0).ok_or(Errno::EPERM)
}

impl<C: RootCalls, M: Machine> Layer<C, M> {
    /// Returns the limit of the pot and what is used of it, in bytes.
    fn memory(&self) -> Result<(u64, u64), Errno> {
        let usage = self.root.usage();
        let usage = usage.map_err(|failure| About::Other.errno(failure))?;
        let bytes = |pages: u64| pages.saturating_mul(PAGE_SIZE);
        Ok((bytes(usage.limit.get()), bytes(usage.used)))
    }

    /// Returns the limit for one thing.
    fn limit(&self, thing: u64) -> Result<u64, Errno> {
        /// `RLIMIT_STACK`, `RLIMIT_NPROC`, `RLIMIT_NOFILE` and `RLIMIT_AS`.
        const STACK: u64 = 3;
        const COUNT: u64 = 6;
        const DESCRIPTORS: u64 = 7;
        const MEMORY: u64 = 9;
        match thing & 0xffff_ffff {
            STACK => Ok(self.stack_size),
            COUNT => Ok(PROGRAMS),
            DESCRIPTORS => Ok(u64::try_from(MAX_DESCRIPTORS).unwrap_or(NO_LIMIT)),
            MEMORY => self.memory().map(|(limit, _)| limit),
            0..16 => Ok(NO_LIMIT),
            _ => Err(Errno::EINVAL),
        }
    }

    /// `getrlimit` and `setrlimit`.
    fn limits(&self, caller: Caller, [program, thing, new, old]: [u64; 4]) -> Answer {
        if program & 0xffff_ffff != 0 && program & 0xffff_ffff != self.program.get() {
            return Err(Errno::ESRCH);
        }
        let limit = self.limit(thing)?;
        if let Some([soft, hard]) = caller.read_some::<[u64; 2]>(new) {
            if soft > hard {
                return Err(Errno::EINVAL);
            }
            if [soft, hard] != [limit; 2] {
                return Err(Errno::EPERM);
            }
        }
        caller.write_some(old, [limit; 2]);
        Ok(0)
    }

    /// `uname`.
    fn names(caller: Caller, to: u64) -> Answer {
        let names = [
            "Hyle",
            "hyle",
            env!("CARGO_PKG_VERSION"),
            "Hyle",
            "x86_64",
            "",
        ];
        let mut all = [[0_u8; TEXT]; 6];
        for (place, name) in all.iter_mut().zip(names) {
            for (byte, letter) in place.iter_mut().zip(name.bytes().take(TEXT - 1)) {
                *byte = letter;
            }
        }
        caller.write(to, all);
        Ok(0)
    }

    /// `sysinfo`.
    fn info_of_system(&mut self, caller: Caller, to: u64) -> Answer {
        let (memory, used) = self.memory()?;
        let info = SystemInfo {
            seconds: self.now()? / crate::time::BILLION,
            memory,
            free: memory.saturating_sub(used),
            programs: 1,
            unit: 1,
            ..SystemInfo::default()
        };
        caller.write(to, info);
        Ok(0)
    }

    /// `futex`, with which the library waits for a lock. The only Thread of a program can wait for
    /// nothing but a handler that opens it, or the end of its time.
    fn lock(
        &mut self,
        caller: Caller,
        [place, what, value, pause]: [u64; 4],
        progress: &mut Progress,
    ) -> Result<Step, Errno> {
        /// `FUTEX_WAIT`, `FUTEX_WAKE`, `FUTEX_REQUEUE`, `FUTEX_CMP_REQUEUE`, `FUTEX_WAIT_BITSET`
        /// and `FUTEX_WAKE_BITSET`.
        const WAIT: u64 = 0;
        const WAKE: u64 = 1;
        const MOVE: u64 = 3;
        const COMPARE_AND_MOVE: u64 = 4;
        const WAIT_UNTIL: u64 = 9;
        const WAKE_SOME: u64 = 10;
        /// `FUTEX_CLOCK_REALTIME`.
        const REAL: u64 = 0x100;
        match what & 0x7f {
            WAKE | MOVE | COMPARE_AND_MOVE | WAKE_SOME => return Ok(Step::Done(Ok(0))),
            WAIT | WAIT_UNTIL => {}
            _ => return Err(Errno::ENOSYS),
        }
        if u64::from(caller.read::<u32>(place)) != value & 0xffff_ffff {
            return Err(Errno::EAGAIN);
        }
        if !progress.has_begun {
            if let Some(pause) = caller.read_some::<Timespec>(pause) {
                let pause = pause.whole()?;
                progress.deadline = Some(if what & 0x7f == WAIT {
                    self.now()?.saturating_add(pause)
                } else if what & REAL != 0 {
                    pause.saturating_sub(self.offset()?)
                } else {
                    pause
                });
            }
            progress.has_begun = true;
        }
        match progress.deadline {
            Some(deadline) if self.now()? >= deadline => Err(Errno::ETIMEDOUT),
            deadline => Ok(Step::Wait(deadline)),
        }
    }

    /// `getrandom`.
    fn random(&self, caller: Caller, to: u64, size: u64) -> Answer {
        self.fill_random(caller.bytes(to, size))
            .map_err(|_| Errno::ENOSYS)?;
        Ok(size)
    }

    /// `getresuid` and `getresgid`.
    fn users(caller: Caller, places: [u64; 3]) -> Answer {
        for place in places {
            caller.write_some(place, USER);
        }
        Ok(0)
    }

    /// Carries out the requests of this part. `None` if the number belongs to another one.
    pub(crate) fn attempt_system(
        &mut self,
        caller: Caller,
        number: u64,
        [a, b, c, d, ..]: [u64; 6],
        progress: &mut Progress,
    ) -> Option<Step> {
        /// `getpriority` answers 20 minus the number, so that it is never below 0.
        const PRIORITY: u64 = 20;
        Some(Step::Done(match number {
            request::EXIT | request::EXIT_GROUP => self.machine.exit(a & 0xff),
            request::GETUID | request::GETEUID | request::GETGID | request::GETEGID => {
                Ok(u64::from(USER))
            }
            request::GETRESUID | request::GETRESGID => Self::users(caller, [a, b, c]),
            // −1 does not mean "as it is" here.
            request::SETUID | request::SETGID if a & 0xffff_ffff == 0xffff_ffff => {
                Err(Errno::EPERM)
            }
            request::SETUID | request::SETGID => keep_user(&[a]),
            request::SETREUID | request::SETREGID => keep_user(&[a, b]),
            request::SETRESUID | request::SETRESGID => keep_user(&[a, b, c]),
            request::GETGROUPS => Ok(0),
            request::GETPRIORITY | request::SETPRIORITY if a & 0xffff_ffff > 2 => {
                Err(Errno::EINVAL)
            }
            request::GETPRIORITY => Ok(PRIORITY),
            request::SETPRIORITY if c & 0xffff_ffff == 0 => Ok(0),
            request::SETPRIORITY => Err(Errno::EPERM),
            request::PRLIMIT64 => self.limits(caller, [a, b, c, d]),
            request::GETRLIMIT => self.limits(caller, [0, a, 0, b]),
            request::SETRLIMIT => self.limits(caller, [0, a, b, 0]),
            // The program itself, all that it has waited for, or its Thread.
            request::GETRUSAGE if !matches!(a & 0xffff_ffff, 0 | 1 | 0xffff_ffff) => {
                Err(Errno::EINVAL)
            }
            request::GETRUSAGE => {
                caller.write(b, [0_u64; 18]);
                Ok(0)
            }
            request::TIMES => {
                caller.write_some(a, [0_u64; 4]);
                self.now().map(|now| now / (crate::time::BILLION / TICKS))
            }
            request::UNAME => Self::names(caller, a),
            request::SYSINFO => self.info_of_system(caller, a),
            request::UMASK => {
                let new = u32::try_from(a & 0o777).unwrap_or(0);
                Ok(core::mem::replace(&mut self.umask, new).into())
            }
            request::SCHED_YIELD => {
                self.machine.pass_time();
                Ok(0)
            }
            request::GETRANDOM => self.random(caller, a, b),
            request::FUTEX => {
                let step = self.lock(caller, [a, b, c, d], progress);
                return Some(step.unwrap_or_else(|errno| Step::Done(Err(errno))));
            }
            // The library uses `mmap` then.
            request::BRK => Err(Errno::ENOMEM),
            request::SOCKET | request::SOCKETPAIR => Err(Errno::EAFNOSUPPORT),
            _ => return None,
        }))
    }
}
