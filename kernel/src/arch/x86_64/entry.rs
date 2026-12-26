//! The ways into the kernel and back to a program.
//!
//! `syscall`, faults and interrupts all save the registers in the same layout on
//! a kernel stack, and call [`crate::state::enter`] with a reference to them.

use core::arch::naked_asm;

use kcore::machine::{REGISTERS, RegisterFormat};

use super::tables::{USER_CODE, USER_DATA};
use super::{cpu, protection, stacks};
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

/// The number of the fault for an address that cannot be used in this way.
const PAGE_FAULT: u64 = 14;

/// How many faults the CPU can report.
pub const FAULT_COUNT: usize = 32;

/// How many words [`Registers`] has.
const WORDS: usize = size_of::<Registers>() / 8;

/// The positions of the bases of `fs` and `gs` among the words of a Thread. No `push`
/// can save them, so they are not in [`Registers`].
const BASES: core::ops::Range<usize> = WORDS..WORDS + 2;

const _: () = assert!(BASES.end == REGISTERS);

/// Returns the position of a register among the words of a Thread.
macro_rules! position {
    ($register:ident) => {
        core::mem::offset_of!(Registers, $register) / 8
    };
}

/// What `kcore` must know about the registers. The words of a Thread are those of
/// [`Registers`], in the same order, and then the [`BASES`].
pub fn register_format() -> RegisterFormat {
    let mut initial = [0; REGISTERS];
    initial[position!(cs)] = u64::from(USER_CODE);
    initial[position!(ss)] = u64::from(USER_DATA);
    // Interrupts are on. Bit 1 is always set.
    initial[position!(rflags)] = 1 << 9 | 1 << 1;
    RegisterFormat {
        initial,
        instruction: position!(rip),
        stack: position!(rsp),
        number: position!(rax),
        arguments: [
            position!(rdi),
            position!(rsi),
            position!(rdx),
            position!(r10),
            position!(r8),
        ],
        // The instruction `syscall` is `0f 05`.
        call_length: 2,
        badge: position!(rdi),
        label: position!(rsi),
        words: [position!(rdx), position!(r10), position!(r8), position!(r9)],
        capability: position!(r12),
        target: position!(r13),
        reply: position!(r14),
        arrived: position!(r15),
    }
}

impl Registers {
    /// Returns the registers as a Thread stores them, together with the bases of `fs`
    /// and `gs`.
    pub fn to_words(self, bases: [u64; 2]) -> [u64; REGISTERS] {
        let mut words = [0; REGISTERS];
        // SAFETY: `Registers` consists of `WORDS` numbers of 64 bits and nothing
        // else, so it can be read as an array.
        let own = unsafe { core::mem::transmute::<Self, [u64; WORDS]>(self) };
        words[..WORDS].copy_from_slice(&own);
        words[BASES].copy_from_slice(&bases);
        words
    }

    /// Undoes [`Registers::to_words`].
    pub fn from_words(words: &[u64; REGISTERS]) -> (Self, [u64; 2]) {
        let mut own = [0; WORDS];
        own.copy_from_slice(&words[..WORDS]);
        // SAFETY: as in `to_words`, and every number is valid for every field.
        let registers = unsafe { core::mem::transmute::<[u64; WORDS], Self>(own) };
        let mut bases = [0; 2];
        bases.copy_from_slice(&words[BASES]);
        (registers, bases)
    }

    /// Reports whether a program was running, and not the kernel.
    pub const fn is_program(&self) -> bool {
        self.cs & 3 == 3
    }
}

/// Holds a program's stack pointer for the few instructions of [`syscall`]
/// before the kernel has a stack.
static PROGRAM_STACK: KernelCell<u64> = KernelCell::new(0);

/// The instructions that let the processor forget its guesses, as text for `naked_asm`. They
/// change `rax`, `rcx`, `rdx` and the flags, and write below the stack pointer.
///
/// The first write is to MSR 49H (IBPB). On some processors, the targets of returns stay. Then
/// 32 calls replace them: each goes past an `int3`, because a call to the next instruction does
/// not count. The code that uses this puts `lfence` after it.
macro_rules! forget {
    () => {
        concat!(
            "mov ecx, 0x49\n",
            "mov eax, 1\n",
            "xor edx, edx\n",
            "wrmsr\n",
            count!("forgotten"),
            "cmp byte ptr [rip + {needs_calls}], 0\n",
            "je 5f\n",
            ".rept 32\n",
            "call 4f\n",
            "int3\n",
            "4:\n",
            ".endr\n",
            "add rsp, 32 * 8\n",
            "5:\n",
        )
    };
}

/// The instruction that counts something for `debug_forgotten`. It exists only in kernels for
/// tests.
#[cfg(feature = "testing")]
macro_rules! count {
    ($count:literal) => {
        concat!("inc qword ptr [rip + {", $count, "}]\n")
    };
}

/// As above, but there is nothing to count.
#[cfg(not(feature = "testing"))]
macro_rules! count {
    ($count:literal) => {
        ""
    };
}

/// Saves the other registers, calls the kernel and returns to the program.
///
/// If a marked Thread was running, the processor forgets its guesses here: before the first
/// `call` and `ret`, and before the first jump to an address from a register or from RAM.
///
/// The processor can also guess wrongly whether a jump over the forgetting is taken, and then
/// work ahead with the guesses that it should have forgotten. So `lfence` stands where both
/// ways meet: nothing after it starts before the jump is decided. That is why programs
/// without a mark come past it too.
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
        // No number from the program stays in a register, where a wrong guess in the
        // kernel could use it.
        "xor eax, eax",
        "xor ebx, ebx",
        "xor ecx, ecx",
        "xor edx, edx",
        "xor esi, esi",
        "xor edi, edi",
        "xor ebp, ebp",
        "xor r8d, r8d",
        "xor r9d, r9d",
        "xor r10d, r10d",
        "xor r11d, r11d",
        "xor r12d, r12d",
        "xor r13d, r13d",
        "xor r14d, r14d",
        "xor r15d, r15d",
        "cmp byte ptr [rip + {is_marked}], 0",
        "je 2f",
        forget!(),
        "2:",
        "lfence",
        "mov rdi, rsp",
        "call {enter}",
        "mov rdi, rsp",
        "jmp {resume}",
        "int3",
        is_marked = sym protection::IS_MARKED,
        needs_calls = sym protection::NEEDS_CALLS,
        #[cfg(feature = "testing")]
        forgotten = sym protection::FORGOTTEN,
        enter = sym crate::state::enter,
        resume = sym resume,
    )
}

/// Continues a program with the given registers. After an interrupt that came while the kernel
/// slept, continues the kernel.
///
/// If the Thread is marked and another one has run, the processor first forgets its guesses.
/// No `call`, `ret` or other such jump comes after that. If a wrong guess skips it, nothing is
/// lost: `iretq` waits until every jump before it is decided.
///
/// `verw` clears the buffers for a marked Thread, if this processor needs that. It is the last
/// instruction before `iretq`, because everything that the kernel reads or writes can fill
/// them again. All registers have the program's values by then. So the test before it uses
/// none, and `iretq` loads the flags that it changes.
///
/// # Safety
/// The registers must be those of a program, and the current address space the program's.
/// Or they are those of the kernel as an interrupt has found them while it slept.
#[unsafe(naked)]
pub unsafe extern "C" fn resume(registers: *const Registers) -> ! {
    naked_asm!(
        "mov rsp, rdi",
        "cmp byte ptr [rip + {forgets}], 0",
        "je 2f",
        "mov byte ptr [rip + {forgets}], 0",
        forget!(),
        "lfence",
        "2:",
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
        "cmp byte ptr [rip + {clears}], 0",
        "je 3f",
        count!("cleared"),
        "verw word ptr [rip + {selector}]",
        "3:",
        "iretq",
        // The processor must not guess that anything follows.
        "int3",
        forgets = sym protection::FORGETS,
        clears = sym protection::CLEARS,
        needs_calls = sym protection::NEEDS_CALLS,
        selector = sym protection::SELECTOR,
        #[cfg(feature = "testing")]
        forgotten = sym protection::FORGOTTEN,
        #[cfg(feature = "testing")]
        cleared = sym protection::CLEARED,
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
        "int3",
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
        "int3",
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
        "int3",
        vector = const VECTOR,
        save = sym save_and_enter,
    )
}

/// The bytes from one handler in [`interrupts`] to the next.
const HANDLER_SIZE: usize = 16;

/// Where the CPU enters the kernel for interrupts: one short handler for each
/// number from 32 to 255, each [`HANDLER_SIZE`] bytes long.
#[unsafe(naked)]
extern "C" fn interrupts() -> ! {
    naked_asm!(
        ".set number, {first}",
        ".rept 256 - {first}",
        ".balign {size}, 0xcc",
        "push 0",
        // `push` with the number. Written as bytes, because the assembler would
        // take the name for an address in memory.
        ".byte 0x68",
        ".long number",
        "jmp {save}",
        // `.balign` puts more of them up to the next handler.
        "int3",
        ".set number, number + 1",
        ".endr",
        first = const FAULT_COUNT,
        size = const HANDLER_SIZE,
        save = sym save_and_enter,
    )
}

/// Returns the address of the handler for interrupt `vector`, from 32 to 255.
///
/// # Panics
/// If the compiler did not place the handlers at a multiple of their size.
pub fn interrupt_handler(vector: usize) -> u64 {
    let first = interrupts as *const () as usize;
    assert!(
        first.is_multiple_of(HANDLER_SIZE),
        "the interrupt handlers are not where they should be"
    );
    (first + (vector - FAULT_COUNT) * HANDLER_SIZE) as u64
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

/// Returns the four words of the message about a fault, as the specification of
/// messages lists them.
pub fn fault_words(registers: &Registers) -> [u64; 4] {
    let address = if registers.cause == PAGE_FAULT {
        cpu::fault_address()
    } else {
        0
    };
    [
        registers.cause,
        address,
        registers.error_code,
        registers.rip,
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
        8 => "double fault",
        12 => "stack fault",
        13 => "general protection fault",
        14 => "page fault",
        16 => "x87 floating-point fault",
        17 => "alignment fault",
        18 => "hardware error",
        19 => "SSE floating-point fault",
        _ => "fault",
    };
    Fault {
        name,
        number: registers.cause,
        address: (registers.cause == PAGE_FAULT).then(cpu::fault_address),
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
