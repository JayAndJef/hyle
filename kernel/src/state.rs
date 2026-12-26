//! The state of the running kernel, and what happens when it is entered.
//!
//! `docs/design/threads.md` lists the steps of every entry.

use core::num::NonZeroU32;

use abi::number;
use kcore::addr::PhysAddr;
use kcore::calls;
use kcore::device::{DeviceWork, Interrupt};
use kcore::machine::PROGRAM_END;
use kcore::ops::{Budget, Core, Progress};
use kcore::text::LastWords;

use crate::arch::x86_64::clock::KernelClock;
use crate::arch::x86_64::debug_exit::{self, exit};
use crate::arch::x86_64::entry::{FAULT_COUNT, Registers, SYSCALL, describe, fault_words};
use crate::arch::x86_64::io_apic::IoApics;
use crate::arch::x86_64::iommu::Iommus;
use crate::arch::x86_64::serial::Serial;
use crate::arch::x86_64::vectors::VectorRegisters;
use crate::arch::x86_64::{apic, cpu, halt, port, protection, stacks};
use crate::boot::Booted;
use crate::cell::KernelCell;
use crate::places::Place;
use crate::text::{self, report, stop};

/// How many steps a call takes before the kernel lets interrupts in. A step
/// clears at most 4 KiB, so this is at most 256 KiB.
const STEPS: NonZeroU32 = NonZeroU32::new(64).unwrap();

/// What the kernel keeps while programs run.
struct State {
    /// All kernel objects.
    core: Core,
    /// The Thread of the first program. If nobody handles its fault, the computer stops.
    first_thread: PhysAddr,
    /// The top page table that the CPU uses.
    loaded: PhysAddr,
    /// A top page table without any program.
    kernel_table: PhysAddr,
    /// The length of a turn, in ticks of the clock.
    turn: u64,
    /// The time, and the timer.
    clock: KernelClock,
    /// When [`State::sweep_sometimes`] last emptied something.
    swept: u64,
    /// The interrupt controllers for devices.
    io_apics: IoApics,
    /// The IOMMUs, if they limit what devices reach.
    iommus: Option<Iommus>,
    /// The registers for floating point and vectors.
    vectors: VectorRegisters,
}

/// The state. Empty until the end of boot.
static STATE: KernelCell<Option<State>> = KernelCell::new(None);

/// Takes over from boot, and writes the last line of the start. Returns the registers of the
/// first program, whose address space is then loaded. Call this once.
pub fn start(booted: Booted) -> Registers {
    // SAFETY: no program runs yet, so `enter` holds no reference to it.
    let state = unsafe { &mut *STATE.get() };
    let state = state.insert(State {
        core: booted.core,
        first_thread: booted.first_thread,
        // Loading the first address space again does no harm.
        loaded: booted.kernel_table,
        kernel_table: booted.kernel_table,
        turn: booted.turn,
        clock: booted.clock,
        swept: 0,
        io_apics: booted.io_apics,
        iommus: booted.iommus,
        vectors: booted.vectors,
    });
    Place::Fault.reached();
    if cfg!(debug_assertions) {
        let used = stacks::MAIN.most_used() / 1024;
        report!("hyle: boot has used {used} KiB of its stack");
    }
    report!("hyle: starting the first program");
    Place::Still.reached();
    Place::End.reached();
    booted.info.add_text();
    text::leave_screen();
    // Boot took a while. The first Thread does not pay for that.
    let now = state.clock.now();
    state.core.advance(now);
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
        stop!("ERROR kernel fault: {}", describe(registers));
    }
    if !registers.is_program() {
        if halt::note(registers) {
            return;
        }
        // An interrupt, although they are off in the kernel.
        stop!("ERROR interrupt {} in the kernel", registers.cause);
    }
    let is_testing = cfg!(feature = "testing");
    if is_testing && registers.cause == SYSCALL && debug_call(registers) {
        return;
    }
    // SAFETY: only entries from a program get here, and none can start before
    // this one ends. So this is the only reference.
    let state = unsafe { &mut *STATE.get() };
    let Some(state) = state else {
        stop!("ERROR a program ran before the end of boot");
    };
    let words = returnable(*registers).to_words(cpu::bases());
    state.core.save_registers(&words);
    let now = state.clock.now();
    // Before the cause is handled: a Thread that starts to wait is not the
    // current one any more, and would get its time for nothing.
    state.core.advance(now);
    state.handle(registers);
    state.sweep_sometimes(now);
    *registers = state.choose();
}

impl State {
    /// Does what a program or a device asked for by entering the kernel.
    fn handle(&mut self, registers: &Registers) {
        match registers.cause {
            SYSCALL => {
                if let Some(work) = calls::handle(&mut self.core, &mut Budget::new(STEPS)) {
                    self.work_on(work);
                }
            }
            cause if cause < FAULT_COUNT as u64 => {
                // Afterwards, no Thread is the current one.
                let is_first = self.core.current() == Some(self.first_thread);
                let is_told = self.core.fault(fault_words(registers));
                if !is_told && is_first {
                    stop_without_first(registers);
                }
                if !is_told {
                    report!("ERROR program stopped: {}", describe(registers));
                }
            }
            interrupt => self.handle_interrupt(interrupt),
        }
    }

    /// Handles an interrupt with this number for the CPU.
    fn handle_interrupt(&mut self, vector: u64) {
        match vector {
            // The time that has passed is handled at every entry.
            apic::TIMER => self.clock.fired(),
            // A false one must not be acknowledged.
            apic::SPURIOUS => return apic::acknowledge_if_real(),
            _ => {
                let number = vector.checked_sub(apic::FIRST_DEVICE);
                if let Some(interrupt) = number.and_then(|number| Interrupt::new(number).ok()) {
                    // The line must be off before the interrupt ends. Otherwise it
                    // comes again at once.
                    if self.core.interrupt(interrupt) {
                        self.io_apics.mask(interrupt);
                    }
                } else if cfg!(debug_assertions) {
                    report!("hyle: unexpected interrupt {vector}");
                }
            }
        }
        apic::acknowledge();
    }

    /// Does what only this crate can do for a call.
    fn work_on(&mut self, work: DeviceWork) {
        match work {
            DeviceWork::PortIn { port, size } => {
                // SAFETY: the program has a capability for this port. Whoever gave it
                // away answers for what the device does, as the specification says.
                let value = unsafe { port::read(port, size) };
                self.core.set_port_value(value);
            }
            DeviceWork::PortOut { port, size, value } => {
                // SAFETY: as above.
                unsafe { port::write(port, size, value) };
            }
            DeviceWork::Connect(interrupt) => self.io_apics.connect(interrupt),
            DeviceWork::Unmask(interrupt) => self.io_apics.unmask(interrupt),
            DeviceWork::Mask(interrupt) => self.io_apics.mask(interrupt),
        }
    }

    /// Empties some slots of dying containers, and looks for accesses of devices that were
    /// blocked, if a whole turn has passed since the last time.
    ///
    /// This must not wait for the end of a turn: there is none if every Thread gives up
    /// its turn early.
    fn sweep_sometimes(&mut self, now: u64) {
        if now - self.swept >= self.turn {
            self.swept = now;
            // What is left is emptied on later occasions.
            let (Progress::Done | Progress::Unfinished) = self.core.sweep(&mut Budget::new(STEPS));
            self.report_blocked();
        }
    }

    /// Writes a line about something that a device tried and may not do, if there is one.
    fn report_blocked(&mut self) {
        if let Some(iommus) = &mut self.iommus {
            iommus.report(self.clock.now());
        }
    }

    /// Tells the IOMMUs what has changed, and waits until no device uses anything old. Stops
    /// the computer if they do not answer, because a device could then reach RAM that is used
    /// for something else.
    fn tell_iommus(&mut self) {
        if let Some(iommus) = &mut self.iommus
            && let Some(work) = self.core.take_iommu_work()
            && let Err(reason) = iommus.tell(&work, &mut self.clock)
        {
            stop!("ERROR {reason}");
        }
    }

    /// Chooses which Thread runs now, and prepares the CPU for it. Returns its
    /// registers.
    ///
    /// Only this decides what the assembly code does for an untrusted program at the next
    /// return, and at the next entry. A call that is answered without it, such as a debug
    /// call, returns to the same Thread, so everything stays as it is.
    fn choose(&mut self) -> Registers {
        // The kernel may sleep now.
        protection::leave_program();
        let words = loop {
            // `registers` finds the Thread that `schedule` has chosen.
            if self.core.schedule().is_some()
                && let Some(words) = self.core.registers()
            {
                break words;
            }
            self.wake_somebody();
        };
        self.vectors.exchange(&mut self.core);
        self.load_address_space();
        // This comes for every Thread that is about to run, because the turn of this one
        // can end earlier than that of the last one. And a call can have asked for a
        // signal of the timer.
        self.clock.arm(self.core.deadline());
        let (registers, bases) = Registers::from_words(&words);
        cpu::clear_segments();
        cpu::set_bases(bases);
        // The processor forgets its guesses only in `resume`. Code of the compiler comes
        // before that, and its returns and jumps would fill them again.
        protection::set_next(self.core.protect_next());
        registers
    }

    /// Does something that can wake a Thread, while none can run: empties dying
    /// objects, or waits for an interrupt. Stops the computer if neither can help.
    fn wake_somebody(&mut self) {
        let is_clean = self.core.sweep(&mut Budget::new(STEPS)) == Progress::Done;
        // Otherwise a device could use what is gone for as long as the CPU sleeps.
        self.tell_iommus();
        if is_clean && self.core.schedule().is_some() {
            return;
        }
        self.report_blocked();
        if is_clean && !self.core.has_connection() {
            stop!("ERROR no Thread is left to run");
        }
        // No turn can end now, but a program may wait for the timer, or a line about a
        // device may have to wait. And if the timer is the clock, it must always run.
        let line = self.iommus.as_ref().and_then(Iommus::next_line_at);
        let deadline = [self.core.deadline(), line].into_iter().flatten().min();
        self.clock.arm(deadline);
        // A device must not have to wait until everything is empty.
        let interrupt = if is_clean {
            Some(halt::until_interrupt())
        } else {
            halt::waiting_interrupt()
        };
        if let Some(vector) = interrupt {
            self.handle_interrupt(vector);
        }
        // No Thread is current, so nobody pays for this time.
        let now = self.clock.now();
        self.core.advance(now);
    }

    /// Makes the CPU use the page tables of the current Thread, and forget old
    /// translations if there are any.
    fn load_address_space(&mut self) {
        // Before anything else, because a device could still use what the call has ended.
        self.tell_iommus();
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

/// Stops the computer because nobody handles a fault of the first program. No other can go on
/// for long without it. It can have left a reason in its registers.
fn stop_without_first(registers: &Registers) -> ! {
    let fault = describe(registers);
    let texts = [
        registers.rdi,
        registers.rsi,
        registers.rdx,
        registers.r8,
        registers.r9,
        registers.r10,
        registers.r12,
        registers.r13,
        registers.r14,
        registers.r15,
    ];
    let stopped = "the first program has stopped";
    match LastWords::new(registers.cause, registers.rax, &texts) {
        Some(words) => stop!("ERROR program stopped: {fault}\nERROR {stopped}: {words}"),
        None => stop!("ERROR program stopped: {fault}\nERROR {stopped}"),
    }
}

/// Handles the debug calls, which exist only with the feature `testing`. Returns `false` if
/// this is another call.
fn debug_call(registers: &mut Registers) -> bool {
    let argument = registers.rdi;
    match registers.rax {
        number::DEBUG_WRITE => {
            Serial::send(argument.to_le_bytes()[0]);
            answer_debug_call(registers);
            true
        }
        #[cfg(feature = "testing")]
        number::DEBUG_FORGOTTEN => {
            [registers.rdi, registers.rsi] = protection::counts();
            answer_debug_call(registers);
            true
        }
        number::DEBUG_EXIT if argument == 0 => exit(debug_exit::Outcome::Success),
        number::DEBUG_EXIT => exit(debug_exit::Outcome::Failure),
        _ => false,
    }
}

/// Says that a debug call has succeeded, and changes what every other call changes too, so that
/// tests find what is specified.
fn answer_debug_call(registers: &mut Registers) {
    registers.rax = 0;
    let bases = cpu::bases();
    cpu::clear_segments();
    cpu::set_bases(bases);
}
