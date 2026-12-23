//! The ways into the kernel and back to a program.
//!
//! `syscall`, faults and interrupts all save the registers in the same layout on
//! a kernel stack, and call [`crate::state::enter`] with a reference to them.

use core::arch::naked_asm;

use super::tables::{USER_CODE, USER_DATA};
use super::{cpu, stacks};
use crate::cell::KernelCell;

/// The registers of what ran before the kernel was entered. The order is that of
/// the `push` instructions below, from the last one to the first.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
#[expect(
    clippy::missing_docs_in_private_items,
    reason = "each is the register of that name"
)]
pub struct Registers {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    /// Why the kernel was entered: the number of a fault, or [`SYSCALL`].
    pub cause: u64,
    /// What the CPU says about a fault, or 0.
    pub error_code: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

/// The `cause` of a system call. Faults and interrupts have numbers below 256.
pub const SYSCALL: u64 = 256;

/// How many faults the CPU can report.
const FAULT_COUNT: usize = 32;

impl Registers {
    /// Returns the registers of a program before its first instruction.
    pub fn for_program(entry: u64, stack: u64, argument: u64) -> Self {
        Self {
            rip: entry,
            rsp: stack,
            rdi: argument,
            cs: u64::from(USER_CODE),
            ss: u64::from(USER_DATA),
            // Bit 1 is always set. Interrupts stay off until M3.
            rflags: 1 << 1,
            ..Self::default()
        }
    }

    /// Reports whether a program was running, and not the kernel.
    pub const fn is_program(&self) -> bool {
        self.cs & 3 == 3
    }
}

/// Holds a program's stack pointer for the few instructions of [`syscall`]
/// before the kernel has a stack.
static PROGRAM_STACK: KernelCell<u64> = KernelCell::new(0);

/// Saves the other registers, calls the kernel and returns to the program.
///
/// The stack pointer must be a multiple of 16 here once the registers are saved,
/// as Rust code expects. The CPU aligns it before it saves anything.
#[unsafe(naked)]
extern "C" fn save_and_enter() -> ! {
    naked_asm!(
        "push rax",
        "push rbx",
        "push rcx",
        "push rdx",
        "push rsi",
        "push rdi",
        "push rbp",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        // Clears the flags that a program could have set to confuse the kernel.
        // A fault clears only some of them by itself, and alignment check would
        // turn off SMAP.
        "push 2",
        "popfq",
        "xor ebp, ebp",
        "mov rdi, rsp",
        "call {enter}",
        "mov rdi, rsp",
        "jmp {resume}",
        enter = sym crate::state::enter,
        resume = sym resume,
    )
}

/// Continues a program with the given registers.
///
/// # Safety
/// The registers must be those of a program and not of the kernel, and the
/// current address space must be the program's.
#[unsafe(naked)]
pub unsafe extern "C" fn resume(registers: *const Registers) -> ! {
    naked_asm!(
        "mov rsp, rdi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rbp",
        "pop rdi",
        "pop rsi",
        "pop rdx",
        "pop rcx",
        "pop rbx",
        "pop rax",
        // The cause and the error code.
        "add rsp, 16",
        "iretq",
    )
}

/// Where `syscall` enters the kernel. The CPU has put the program's next address
/// into `rcx` and its flags into `r11`, and has not changed the stack.
#[unsafe(naked)]
extern "C" fn syscall() -> ! {
    naked_asm!(
        "mov [rip + {program_stack}], rsp",
        "lea rsp, [rip + {stack} + {top}]",
        // The same values that the CPU saves for a fault.
        "push {user_data}",
        "push qword ptr [rip + {program_stack}]",
        "push r11",
        "push {user_code}",
        "push rcx",
        "push 0",
        "push {cause}",
        "jmp {save}",
        program_stack = sym PROGRAM_STACK,
        stack = sym stacks::MAIN,
        top = const stacks::MAIN_TOP,
        user_data = const USER_DATA as i32,
        user_code = const USER_CODE as i32,
        cause = const SYSCALL as i32,
        save = sym save_and_enter,
    )
}

/// Where the CPU enters the kernel for a fault without an error code.
#[unsafe(naked)]
extern "C" fn fault<const VECTOR: i32>() -> ! {
    naked_asm!(
        "push 0",
        "push {vector}",
        "jmp {save}",
        vector = const VECTOR,
        save = sym save_and_enter,
    )
}

/// Where the CPU enters the kernel for a fault for which it saves an error code.
#[unsafe(naked)]
extern "C" fn fault_with_code<const VECTOR: i32>() -> ! {
    naked_asm!(
        "push {vector}",
        "jmp {save}",
        vector = const VECTOR,
        save = sym save_and_enter,
    )
}

/// Returns the address of [`syscall`].
pub fn syscall_address() -> u64 {
    syscall as *const () as u64
}

/// Returns the address of the handler for each fault.
pub fn fault_handlers() -> [u64; FAULT_COUNT] {
    /// Lists handlers by fault number. `code` marks those with an error code.
    macro_rules! handlers {
        ($($vector:literal $($code:ident)?),*) => {
            [$(handlers!(@ $vector $($code)?) as *const () as u64),*]
        };
        (@ $vector:literal code) => { fault_with_code::<$vector> };
        (@ $vector:literal) => { fault::<$vector> };
    }
    handlers![
        0, 1, 2, 3, 4, 5, 6, 7, 8 code, 9, 10 code, 11 code, 12 code, 13 code, 14 code, 15, 16,
        17 code, 18, 19, 20, 21 code, 22, 23, 24, 25, 26, 27, 28, 29 code, 30 code, 31
    ]
}

/// Describes a fault for a person.
pub fn describe(registers: &Registers) -> Fault {
    let name = match registers.cause {
        0 => "division by zero",
        1 => "debug exception",
        2 => "non-maskable interrupt",
        3 => "breakpoint",
        6 => "invalid instruction",
        7 => "use of floating point",
        8 => "double fault",
        12 => "stack fault",
        13 => "general protection fault",
        14 => "page fault",
        17 => "alignment fault",
        18 => "hardware error",
        _ => "fault",
    };
    Fault {
        name,
        number: registers.cause,
        address: (registers.cause == 14).then(cpu::fault_address),
        error_code: registers.error_code,
        instruction: registers.rip,
    }
}

/// What is known about a fault.
pub struct Fault {
    /// What happened.
    name: &'static str,
    /// The CPU's number for it.
    number: u64,
    /// For a page fault, the address that could not be used.
    address: Option<u64>,
    /// What the CPU added.
    error_code: u64,
    /// The address of the instruction.
    instruction: u64,
}

impl core::fmt::Display for Fault {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({})", self.name, self.number)?;
        if let Some(address) = self.address {
            write!(f, " at {address:#x}")?;
        }
        write!(
            f,
            ", instruction {:#x}, error code {:#x}",
            self.instruction, self.error_code
        )
    }
}
