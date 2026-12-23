//! The state of the running kernel, and what happens when it is entered.

use core::num::NonZeroU32;

use abi::number;
use kcore::calls::{self, Outcome};
use kcore::ops::{Budget, Core};

use crate::arch::x86_64::debug_exit::{self, exit};
use crate::arch::x86_64::entry::{Registers, SYSCALL, describe};
use crate::arch::x86_64::serial::{Serial, report};
use crate::cell::KernelCell;

/// How many steps a call takes before the kernel lets interrupts in. A step
/// clears at most 4 KiB, so this is at most 256 KiB.
const STEPS: NonZeroU32 = NonZeroU32::new(64).unwrap();

/// All kernel objects. Empty until boot has made the first ones.
static CORE: KernelCell<Option<Core>> = KernelCell::new(None);

/// Whether the kernel is already reporting a fault of its own.
static REPORTING: KernelCell<bool> = KernelCell::new(false);

/// Hands the finished core over to the running kernel. Call this once, at boot.
pub fn set_core(core: Core) {
    // SAFETY: no program runs yet, so `enter` holds no reference to it.
    unsafe { *CORE.get() = Some(core) };
}

/// Handles a system call, a fault or an interrupt. The assembly code in `entry`
/// calls this with the registers it saved, and restores them afterwards.
pub extern "C" fn enter(registers: &mut Registers) {
    if registers.cause == SYSCALL {
        call(registers);
    } else if registers.is_program() {
        // There is no other program to continue with yet.
        report!("ERROR program stopped: {}", describe(registers));
        exit(debug_exit::Outcome::Failure);
    } else {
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
}

/// Handles a system call.
fn call(registers: &mut Registers) {
    let arguments = [
        registers.rdi,
        registers.rsi,
        registers.rdx,
        registers.r10,
        registers.r8,
    ];
    let [first, ..] = arguments;
    if cfg!(debug_assertions) {
        match registers.rax {
            number::DEBUG_WRITE => {
                Serial::send(first.to_le_bytes()[0]);
                registers.rax = 0;
                return;
            }
            number::DEBUG_EXIT if first == 0 => exit(debug_exit::Outcome::Success),
            number::DEBUG_EXIT => exit(debug_exit::Outcome::Failure),
            _ => {}
        }
    }
    // SAFETY: only a system call uses `CORE`, and none can start before this one
    // ends. A fault can still enter the kernel, but its report leaves `CORE`
    // alone. So this is the only reference.
    let core = unsafe { &mut *CORE.get() };
    let Some(core) = core else {
        report!("ERROR system call before the end of boot");
        exit(debug_exit::Outcome::Failure);
    };
    loop {
        let mut budget = Budget::new(STEPS);
        match calls::call(core, registers.rax, arguments, &mut budget) {
            Outcome::Return(result) => {
                registers.rax = result;
                return;
            }
            // M3 lets waiting interrupts in here.
            Outcome::Again => {}
            Outcome::CallerDied => {
                report!("ERROR the last program ended itself");
                exit(debug_exit::Outcome::Failure);
            }
        }
    }
}
