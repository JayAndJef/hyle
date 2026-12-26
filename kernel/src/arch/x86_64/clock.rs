//! The kernel's clock, and the timer that brings the processor back into the kernel.
//!
//! [`kcore::clock`] does the arithmetic, and says why no timer is missed. This module
//! reads the clock and sets the timer.

use kcore::clock::{Clock, Patience};
use kcore::machine::Machine;

use super::apic;
use super::cpu::{self, Speeds};

/// The time since boot, and when the timer fires.
pub struct KernelClock {
    /// The time, and the moment for which the timer is set.
    clock: Clock,
    /// How to read the clock: with `rdtsc` if this is true, and otherwise from the timer.
    is_steady: bool,
    /// How often the clock ticks in one second.
    ticks_per_second: u64,
    /// How often the CPU's counter counted in one second, when boot measured it.
    counts_per_second: u64,
}

impl KernelClock {
    /// Starts the clock at 0. If the CPU promises a steady counter, that is the clock.
    /// Reading it needs no trip to the host in a virtual machine. Otherwise the timer is
    /// the clock. [`apic::start`] must have found the speeds, and have left the timer off.
    ///
    /// # Errors
    /// If one of the speeds is impossible.
    pub fn start(speeds: Speeds, is_steady: bool) -> Result<Self, &'static str> {
        let Speeds { timer, counter } = speeds;
        if !Machine::is_speed_possible(counter) {
            return Err("the CPU's counter has an impossible speed");
        }
        if !Machine::is_speed_possible(timer) {
            return Err("the timer has an impossible speed");
        }
        let (clock, ticks_per_second) = if is_steady {
            let clock = Clock::with_counter(counter, timer, cpu::read_counter());
            (clock, counter)
        } else {
            (Clock::with_timer(timer), timer)
        };
        Ok(Self {
            clock,
            is_steady,
            ticks_per_second,
            counts_per_second: counter,
        })
    }

    /// Returns how often the clock ticks in one second.
    pub const fn ticks_per_second(&self) -> u64 {
        self.ticks_per_second
    }

    /// Returns the ticks since boot. If the timer is the clock, this accesses it.
    pub fn now(&mut self) -> u64 {
        let shown = if self.is_steady {
            cpu::read_counter()
        } else {
            apic::timer()
        };
        self.clock.read(shown)
    }

    /// Starts to wait for something other than an interrupt.
    pub fn patience(&mut self) -> Patience {
        Patience::new(
            (self.now(), self.ticks_per_second),
            (cpu::read_counter(), self.counts_per_second),
        )
    }

    /// Reports whether a wait has lasted long enough.
    pub fn is_over(&mut self, patience: &mut Patience) -> bool {
        patience.is_over(self.now(), cpu::read_counter())
    }

    /// Makes sure that the timer fires at `deadline` at the latest. Call this whenever a
    /// program is about to run or the CPU is about to sleep. Mostly the timer is set early
    /// enough already, and then this does not access it.
    pub fn arm(&mut self, deadline: Option<u64>) {
        if self.clock.is_set_for(deadline) {
            return;
        }
        // The kernel has worked for a while since it last looked. If the timer is the
        // clock, setting it would lose that time, and otherwise it would fire too late.
        self.now();
        let count = self.clock.set(deadline);
        apic::set_timer(count);
    }

    /// Records that the timer's interrupt has arrived.
    pub const fn fired(&mut self) {
        self.clock.fired();
    }
}
