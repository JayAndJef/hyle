//! The state of the running kernel, and what happens when it is entered.
//!
//! `docs/design/threads.md` lists the steps of every entry.

use core::num::NonZeroU32;

use abi::number;
use kcore::addr::PhysAddr;
use kcore::calls;
use kcore::machine::PROGRAM_END;
use kcore::ops::{Budget, Core, Progress};

use crate::arch::x86_64::debug_exit::{self, exit};
use crate::arch::x86_64::entry::{FAULT_COUNT, Registers, SYSCALL, describe, fault_words};
use crate::arch::x86_64::serial::{Serial, report};
use crate::arch::x86_64::{apic, cpu};
use crate::boot::Booted;
use crate::cell::KernelCell;

/// How many steps a call takes before the kernel lets interrupts in. A step
/// clears at most 4 KiB, so this is at most 256 KiB.
const STEPS: NonZeroU32 = NonZeroU32::new(64).unwrap();

/// What the kernel keeps while programs run.
struct State {
    /// All kernel objects.
    core: Core,
    /// The top page table that the CPU uses.
    loaded: PhysAddr,
    /// A top page table without any program.
    kernel_table: PhysAddr,
    /// The length of a turn, in units of the timer.
    turn: u64,
    /// The time that programs have used since the last [`Core::sweep`].
    since_sweep: u64,
}

/// The state. Empty until the end of boot.
static STATE: KernelCell<Option<State>> = KernelCell::new(None);

/// Whether the kernel is already reporting a fault of its own.
static REPORTING: KernelCell<bool> = KernelCell::new(false);

/// Takes over from boot. Returns the registers of the first program, whose
/// address space is then loaded. Call this once.
pub fn start(booted: Booted) -> Registers {
    // SAFETY: no program runs yet, so `enter` holds no reference to it.
    let state = unsafe { &mut *STATE.get() };
    let state = state.insert(State {
        core: booted.core,
        // Loading the first address space again does no harm.
        loaded: booted.kernel_table,
        kernel_table: booted.kernel_table,
        turn: booted.turn,
        since_sweep: 0,
    });
    state.choose()
}

/// Handles a system call, a fault or an interrupt. The assembly code in `entry`
/// calls this with the registers it saved, and restores them afterwards.
pub extern "C" fn enter(registers: &mut Registers) {
    /// The faults that no program can cause: the non-maskable interrupt, the
    /// double fault and the hardware error.
    const NOBODYS: [u64; 3] = [2, 8, 18];

    let is_fault = registers.cause < FAULT_COUNT as u64;
    if is_fault && (!registers.is_program() || NOBODYS.contains(&registers.cause)) {
        stop_computer(registers);
    }
    if !registers.is_program() {
        // An interrupt, although they are off in the kernel.
        report!("ERROR interrupt {} in the kernel", registers.cause);
        exit(debug_exit::Outcome::Failure);
    }
    if cfg!(debug_assertions) && registers.cause == SYSCALL && debug_call(registers) {
        return;
    }
    // SAFETY: only entries from a program get here, and none can start before
    // this one ends. So this is the only reference.
    let state = unsafe { &mut *STATE.get() };
    let Some(state) = state else {
        report!("ERROR a program ran before the end of boot");
        exit(debug_exit::Outcome::Failure);
    };
    state
        .core
        .save_registers(&returnable(*registers).to_words());
    let used = apic::elapsed();
    // Before the cause is handled: a Thread that starts to wait is not the
    // current one any more, and would get its time for nothing.
    state.core.charge(used);
    state.handle(registers);
    state.sweep_sometimes(used);
    *registers = state.choose();
}

impl State {
    /// Does what a program or a device asked for by entering the kernel.
    fn handle(&mut self, registers: &Registers) {
        match registers.cause {
            SYSCALL => calls::handle(&mut self.core, &mut Budget::new(STEPS)),
            // The time that has passed is handled after every entry.
            apic::TIMER => apic::acknowledge(),
            // This one must not be acknowledged.
            apic::SPURIOUS => {}
            cause if cause < FAULT_COUNT as u64 => {
                let is_told = self.core.fault(fault_words(registers));
                if cfg!(debug_assertions) && !is_told {
                    report!("ERROR program stopped: {}", describe(registers));
                }
            }
            cause => {
                apic::acknowledge();
                if cfg!(debug_assertions) {
                    report!("locOS: unexpected interrupt {cause}");
                }
            }
        }
    }

    /// Empties some slots of dying containers, once for each turn's worth of time
    /// that programs have used.
    ///
    /// This must not wait for the timer: it never fires if every Thread gives up
    /// its turn early.
    fn sweep_sometimes(&mut self, used: u64) {
        self.since_sweep += used;
        if self.since_sweep >= self.turn {
            self.since_sweep = 0;
            // What is left is emptied on later occasions.
            let (Progress::Done | Progress::Unfinished) = self.core.sweep(&mut Budget::new(STEPS));
        }
    }

    /// Chooses which Thread runs now, and prepares the CPU for it. Returns its
    /// registers.
    fn choose(&mut self) -> Registers {
        let words = loop {
            // `registers` finds the Thread that `schedule` has chosen.
            if self.core.schedule().is_some()
                && let Some(words) = self.core.registers()
            {
                break words;
            }
            self.wake_somebody();
        };
        self.load_address_space();
        self.set_timer();
        cpu::clear_segments();
        Registers::from_words(&words)
    }

    /// Makes the timer fire at the end of the current Thread's turn.
    fn set_timer(&self) {
        // The timer goes on by itself if the same Thread continues. Setting it
        // again each time would lose a part of a unit.
        if let Some(time) = self.core.time_left()
            && time != apic::last_shown()
        {
            apic::set_timer_again(time);
        }
    }

    /// Empties dying objects while no Thread can run, because that can wake one.
    /// Stops the computer if there is nothing left to empty.
    fn wake_somebody(&mut self) {
        let progress = self.core.sweep(&mut Budget::new(STEPS));
        if progress == Progress::Done && self.core.schedule().is_none() {
            report!("ERROR no Thread is left to run");
            exit(debug_exit::Outcome::Failure);
        }
    }

    /// Makes the CPU use the page tables of the current Thread, and forget old
    /// translations if there are any.
    fn load_address_space(&mut self) {
        let table = self.core.top_table().unwrap_or(self.kernel_table);
        // This must be asked even if another table is loaded anyway. After it,
        // nothing may use the core before the CPU has forgotten.
        let is_stale = self.core.take_flush();
        if is_stale || table != self.loaded {
            // SAFETY: every address space has the same kernel half as the one
            // that is loaded.
            unsafe { cpu::set_top_table(table.raw()) };
            self.loaded = table;
        }
    }
}

/// Replaces the address of the next instruction if no program can have it.
///
/// A jump to such an address is a fault, and some CPUs then save it. If the Thread
/// went on, `iretq` would fault in the kernel. The replacement is an address that is
/// never mapped, so the Thread causes a fault of its own instead.
const fn returnable(mut registers: Registers) -> Registers {
    if registers.rip > PROGRAM_END {
        registers.rip = PROGRAM_END;
    }
    registers
}

/// Reports a fault that is not a program's, and stops the computer.
fn stop_computer(registers: &Registers) -> ! {
    // SAFETY: one thing runs in the kernel at a time, and `replace` keeps no
    // reference.
    let is_second = unsafe { REPORTING.get().replace(true) };
    if is_second {
        // The report itself caused a fault, so another one would never end.
        // This sends bytes without the formatting code that may be broken.
        for byte in *b"\nERROR fault while reporting a fault\n" {
            Serial::send(byte);
        }
        exit(debug_exit::Outcome::Failure);
    }
    report!("ERROR kernel fault: {}", describe(registers));
    exit(debug_exit::Outcome::Failure);
}

/// Handles the calls that exist only in debug builds. Returns `false` if this is
/// another one.
fn debug_call(registers: &mut Registers) -> bool {
    let argument = registers.rdi;
    match registers.rax {
        number::DEBUG_WRITE => {
            Serial::send(argument.to_le_bytes()[0]);
            registers.rax = 0;
            // As for every other call, so that tests find what is specified.
            cpu::clear_segments();
            true
        }
        number::DEBUG_EXIT if argument == 0 => exit(debug_exit::Outcome::Success),
        number::DEBUG_EXIT => exit(debug_exit::Outcome::Failure),
        _ => false,
    }
}
