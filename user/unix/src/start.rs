//! The start of a C program, and everything that needs assembly code.
//!
//! `cargo xtask unix` makes one object file of this crate, which takes the place of `crt1.o` in
//! other systems. Only `_start` and `__hyle_syscall` can be seen from outside.
//!
//! # `fork`
//! The copy of a program begins with the same memory, but with other registers. So
//! [`Machine::fork`] stores those that every function must keep, before the memory is copied. The
//! copy begins at `begin_copy`, loads them, and returns from the same call as the original.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::x86_64::__cpuid_count;
use core::arch::{asm, naked_asm};
use core::cell::{OnceCell, RefCell};
use core::ffi::{c_char, c_int, c_void};
use core::{ptr, slice};

use abi::SlotName;
use protocol::ProgramNumber;
use protocol::memory::PAGE_SIZE;
use protocol::programs::StartAddress;
use protocol::start_page::{self, HEADER_SIZE, StartPage, UnixPage, Use};
use runtime::calls::SystemCalls;
use runtime::kernel;
use runtime::root::Root;
use runtime::stack::with_stack;

use crate::caller::Caller;
use crate::files::USER;
use crate::layer::{HandlerCall, Layer, Machine, call};
use crate::programs::Forked;
use crate::table::{Description, Folder, Object, Open};

/// The code with which a program ends that cannot start. It is above 255, so no `exit` looks like
/// it.
const NO_START: u64 = 256 + 102;

/// The size of the stack, if the program does not ask for a larger one.
const STACK: u64 = 1024 * 1024;

/// The bit that a program sets itself, to look without waiting.
const MARK: u64 = 2;

/// The layer of this program.
type Own = RefCell<Layer<SystemCalls, Computer>>;

/// A value that only one Thread uses.
struct OneThread<T>(T);

// SAFETY: a Unix program has one Thread.
unsafe impl<T> Sync for OneThread<T> {}

/// Everything that the layer knows.
static LAYER: OneThread<OnceCell<Own>> = OneThread(OnceCell::new());

unsafe extern "C" {
    /// The start of the C library.
    fn __libc_start_main(
        main: unsafe extern "C" fn(c_int, *mut *mut c_char, *mut *mut c_char) -> c_int,
        count: c_int,
        words: *mut *mut c_char,
        begin: Option<extern "C" fn()>,
        finish: Option<extern "C" fn()>,
        linker: Option<extern "C" fn()>,
    ) -> c_int;

    /// The program.
    fn main(count: c_int, words: *mut *mut c_char, environment: *mut *mut c_char) -> c_int;

    /// The header of its file, which the linker script puts at the start of the memory.
    static __ehdr_start: [u8; 64];
}

/// The first instruction. The root program leaves the stack pointer at a multiple of 16, as
/// `call` expects, and `rdi` with the address of the start page.
#[unsafe(no_mangle)]
#[unsafe(naked)]
extern "C" fn _start() -> ! {
    naked_asm!("call {start}", "ud2", start = sym start)
}

/// Rust's finished libraries name this function and the next one for the case that a panic goes
/// through them. Here a panic ends the program at once, so nobody calls them.
#[unsafe(no_mangle)]
#[unsafe(naked)]
extern "C" fn _Unwind_Resume() -> ! {
    naked_asm!("ud2")
}

/// See above.
#[unsafe(no_mangle)]
#[unsafe(naked)]
extern "C" fn rust_eh_personality() -> ! {
    naked_asm!("ud2")
}

/// Answers a request of the library.
///
/// # Safety
/// The words must be what the library passes for a request of Linux with this number.
#[unsafe(no_mangle)]
unsafe extern "C" fn __hyle_syscall(
    number: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    f: u64,
) -> i64 {
    let Some(layer) = LAYER.0.get() else {
        Root::new().exit(NO_START);
    };
    // SAFETY: as the caller promises. The value is gone when this returns.
    let caller = unsafe { Caller::new() };
    // The library passes numbers of 32 bits, whose upper half can be anything.
    call(layer, caller, number & 0xffff_ffff, [a, b, c, d, e, f])
}

/// The registers that a function keeps, for the copy of a program.
#[repr(C)]
struct Registers {
    /// `rbx`, `rbp`, `r12`, `r13`, `r14`, `r15`, `rsp` and the base of `fs`.
    words: [u64; 8],
    /// The settings for numbers with a decimal point: `mxcsr`, and the control word of the x87.
    floats: [u32; 2],
}

/// The registers of this program when it was last copied.
static mut REGISTERS: Registers = Registers {
    words: [0; 8],
    floats: [0; 2],
};

/// What [`store_and_call`] returns, in `rax` and `rdx`.
#[repr(C)]
struct Returned {
    /// In the original, what the function has returned.
    answer: i64,
    /// In the copy, its number. In the original, 0.
    copy: u64,
}

/// Stores the registers and calls a function. Returns once in the original, and once in the copy
/// that this function makes.
#[unsafe(naked)]
unsafe extern "C" fn store_and_call(
    function: unsafe extern "C" fn(*mut c_void) -> i64,
    data: *mut c_void,
) -> Returned {
    naked_asm!(
        "lea r10, [rip + {registers}]",
        "mov [r10], rbx",
        "mov [r10 + 8], rbp",
        "mov [r10 + 16], r12",
        "mov [r10 + 24], r13",
        "mov [r10 + 32], r14",
        "mov [r10 + 40], r15",
        "mov [r10 + 48], rsp",
        "rdfsbase rax",
        "mov [r10 + 56], rax",
        "stmxcsr [r10 + 64]",
        "fnstcw [r10 + 68]",
        "mov rax, rdi",
        "mov rdi, rsi",
        "sub rsp, 8",
        "call rax",
        "add rsp, 8",
        "xor edx, edx",
        "ret",
        registers = sym REGISTERS,
    )
}

/// The first instruction of a copy. `rdi` holds its number.
#[unsafe(naked)]
extern "C" fn begin_copy() -> ! {
    naked_asm!(
        "lea r10, [rip + {registers}]",
        "mov rax, [r10 + 56]",
        "wrfsbase rax",
        "ldmxcsr [r10 + 64]",
        "fldcw [r10 + 68]",
        "mov rbx, [r10]",
        "mov rbp, [r10 + 8]",
        "mov r12, [r10 + 16]",
        "mov r13, [r10 + 24]",
        "mov r14, [r10 + 32]",
        "mov r15, [r10 + 40]",
        "mov rsp, [r10 + 48]",
        "xor eax, eax",
        "mov rdx, rdi",
        "ret",
        registers = sym REGISTERS,
    )
}

/// Calls the closure behind `data`.
///
/// # Safety
/// `data` must point to such a closure, which nobody else uses.
unsafe extern "C" fn carry_out(data: *mut c_void) -> i64 {
    // SAFETY: as the caller promises.
    let work = unsafe { &mut *data.cast::<&mut dyn FnMut() -> i64>() };
    work()
}

/// The computer on which the program runs.
#[derive(Clone, Copy, Debug)]
pub struct Computer;

impl Machine for Computer {
    fn make_mark(&self, notification: SlotName, mark: SlotName) {
        // The slot is free, so this cannot fail.
        let copied = kernel::copy(notification, mark, abi::rights::WRITE, MARK);
        debug_assert_eq!(copied, Ok(()));
    }

    fn wait(&self, notification: SlotName) {
        // It can only fail if somebody cancels the wait, and then everything is looked at again.
        let _ = kernel::wait(notification);
    }

    fn has_signal(&self, notification: SlotName, mark: SlotName) -> bool {
        // Now there is a signal for sure, so `wait` returns at once.
        if kernel::signal(mark).is_err() {
            return true;
        }
        kernel::wait(notification) != Ok(MARK)
    }

    fn counter(&self) -> u64 {
        kernel::read_counter()
    }

    fn run_handler(&self, call: &HandlerCall) {
        /// The size of `ucontext_t` in words, and where the blocked signals are in it.
        const CONTEXT: usize = 128;
        const BLOCKED: usize = 37;
        let mut context = [0_u64; CONTEXT];
        if let Some(place) = context.get_mut(BLOCKED) {
            *place = call.blocked.0;
        }
        let mut info = call.info;
        // SAFETY: the program has set this address as its handler, so it is a function of C with
        // up to three arguments. It returns with the stack as it was, or never. If it leaves with
        // `longjmp`, nothing here must be given back. The program has promised that nobody else
        // uses the other stack, whose end is a multiple of 16. Without one, the stack in use is
        // aligned here.
        unsafe {
            asm!(
                "mov r12, rsp",
                "test rcx, rcx",
                "cmovnz rsp, rcx",
                "and rsp, -16",
                "call rax",
                "mov rsp, r12",
                in("rax") call.handler,
                in("rcx") call.stack.unwrap_or(0),
                in("rdi") call.signal.get(),
                in("rsi") &raw mut info,
                in("rdx") &raw mut context,
                out("r12") _,
                clobber_abi("C"),
            );
        }
    }

    fn pass_time(&self) {
        kernel::yield_now();
    }

    fn stack_pointer(&self) -> u64 {
        let here = 0_u8;
        address(&raw const here)
    }

    fn exit(&self, code: u64) -> ! {
        Root::new().exit(code)
    }

    fn fork(&self, work: &mut dyn FnMut() -> i64) -> Forked {
        let mut work = work;
        let data = (&raw mut work).cast::<c_void>();
        // SAFETY: `data` leads to the closure, and only `carry_out` uses it. In the copy, this
        // returns too: with the registers from before, and with a copy of the stack, where
        // everything above this call is as it was, because the original waits in it. Only the
        // answer in the registers is used afterwards.
        let returned = unsafe { store_and_call(carry_out, data) };
        match ProgramNumber::new(returned.copy) {
            Some(program) => Forked::Copy(program),
            None => Forked::Original(returned.answer),
        }
    }

    fn start_of_copies(&self) -> Option<StartAddress> {
        StartAddress::new(address(begin_copy as *const u8))
    }
}

/// Returns the address of something as a number.
fn address<T>(place: *const T) -> u64 {
    u64::try_from(place.expose_provenance()).unwrap_or(0)
}

/// Ends the program, with a line in the log if that works.
fn refuse(why: &str) -> ! {
    runtime::eprintln!("ERROR program {why}");
    Root::new().exit(NO_START)
}

/// Reads the start page.
///
/// # Safety
/// `argument` must be the address of a page that the creator of this program has put there.
unsafe fn read_page(argument: u64) -> Option<UnixPage<'static>> {
    let start = usize::try_from(argument).ok().filter(|start| *start != 0)?;
    let start = ptr::with_exposed_provenance::<u8>(start);
    // SAFETY: the page has at least one Page of memory, which nobody can write to and which stays
    // for as long as the program runs.
    let header = unsafe { &*start.cast::<[u8; HEADER_SIZE]>() };
    let size = StartPage::used_size(header)?;
    // SAFETY: the page says that it has so many bytes, and its creator has made it.
    UnixPage::read(unsafe { slice::from_raw_parts(start, size) })
}

/// Starts the program.
extern "C" fn start(argument: u64) -> ! {
    // SAFETY: this is the argument of `begin`.
    let Some(page) = (unsafe { read_page(argument) }) else {
        refuse("needs a start page for Unix programs");
    };
    // Bit 0 of `ebx`: whether a program can set the base of `fs`, which C needs for `errno`.
    if __cpuid_count(7, 0).ebx & 1 == 0 {
        refuse("needs the instruction wrfsbase, which this processor does not have");
    }
    let start = page.start();
    let Ok(mut layer) = Layer::new(Root::new(), Computer, &start) else {
        refuse("cannot start, because the root program refuses something");
    };
    open_all(&mut layer, &page);
    let header = Header::of_program();
    layer.stack_size = header.stack.max(STACK).next_multiple_of(PAGE_SIZE);
    let pages = layer.stack_size / PAGE_SIZE;
    let (count, words) = prepare(&layer, &page, &header);
    if LAYER.0.set(RefCell::new(layer)).is_err() {
        refuse("has started twice");
    }
    let run = || {
        // SAFETY: `words` leads to what the library expects, and it is the first and only call.
        unsafe { __libc_start_main(main, count, words, None, None, None) }
    };
    let _ = with_stack(Root::new(), pages, run);
    // The library ends the program itself.
    refuse("has too little memory for its stack")
}

/// Fills the table with what the creator of the program has opened for it.
fn open_all(layer: &mut Layer<SystemCalls, Computer>, page: &UnixPage<'_>) {
    for one in page.descriptors() {
        let number = usize::from(one.number);
        if one.same_as != one.number {
            // The page has been checked, so the other one is there already.
            let _ = layer.table.duplicate(one.same_as.into(), number, false);
            continue;
        }
        let object = match one.object {
            start_page::Object::Stream(stream) => Object::Stream(Open {
                service: stream.service,
                number: stream.number.get(),
            }),
            start_page::Object::Folder(path) => Object::Folder(Folder {
                path: alloc::string::String::from_utf8_lossy(path).into_owned(),
                ..Folder::default()
            }),
            start_page::Object::Null => Object::Null,
            start_page::Object::Zero => Object::Zero,
            start_page::Object::Random => Object::Random,
        };
        let mut usage = one.usage;
        if let Object::Stream(open) = object
            && layer.terminal == Some(open.service)
        {
            usage = usage.with(Use::READ).with(Use::WRITE);
        }
        layer
            .table
            .open_at(number, Description { object, usage }, false);
    }
}

/// What the header of the program's own file says.
struct Header {
    /// Where the table of its segments is.
    table: u64,
    /// The size of one entry.
    size: u64,
    /// How many there are.
    count: u64,
    /// How large its stack is to be.
    stack: u64,
}

impl Header {
    /// Reads it from the memory of the program.
    fn of_program() -> Self {
        /// Where the numbers are in the header and in an entry, as the format ELF says.
        const TABLE_AT: usize = 32;
        const SIZE_AT: usize = 54;
        const COUNT_AT: usize = 56;
        const MEMORY_AT: usize = 40;
        const ENTRY: usize = 56;
        /// `PT_GNU_STACK`.
        const STACK_ENTRY: u32 = 0x6474_e551;
        // SAFETY: the linker script puts the header there.
        let header = unsafe { &__ehdr_start };
        let half = |place: usize| {
            let bytes = header.get(place..).and_then(|rest| rest.first_chunk());
            u16::from_le_bytes(*bytes.unwrap_or(&[0; 2]))
        };
        let table = header.get(TABLE_AT..).and_then(|rest| rest.first_chunk());
        let table = u64::from_le_bytes(*table.unwrap_or(&[0; 8]));
        let table = address(header.as_ptr()).saturating_add(table);
        let count = half(COUNT_AT);
        let mut stack = 0;
        if usize::from(half(SIZE_AT)) == ENTRY {
            let start = usize::try_from(table).unwrap_or(0);
            let start = ptr::with_exposed_provenance::<[u8; ENTRY]>(start);
            // SAFETY: the table lies directly behind the header, in the same segment.
            let entries = unsafe { slice::from_raw_parts(start, count.into()) };
            let mut entries = entries.iter();
            let entry = entries.find(|entry| entry.starts_with(&STACK_ENTRY.to_le_bytes()));
            let size = entry.and_then(|entry| entry.get(MEMORY_AT..)?.first_chunk());
            stack = u64::from_le_bytes(*size.unwrap_or(&[0; 8]));
        }
        Self {
            table,
            size: half(SIZE_AT).into(),
            count: count.into(),
            stack,
        }
    }
}

/// Copies a text, with the byte 0 at its end. It stays for as long as the program runs.
fn keep_text(text: &[u8]) -> u64 {
    let mut copy = Vec::with_capacity(text.len().saturating_add(1));
    copy.extend_from_slice(text);
    copy.push(0);
    address(Box::leak(copy.into_boxed_slice()).as_ptr())
}

/// Makes the list that Linux puts on the stack: how many words there are, the words, the
/// environment, and some numbers for the library. Returns the number of words, and where they are.
fn prepare(
    layer: &Layer<SystemCalls, Computer>,
    page: &UnixPage<'_>,
    header: &Header,
) -> (c_int, *mut *mut c_char) {
    /// `AT_PHDR`, `AT_PHENT`, `AT_PHNUM`, `AT_PAGESZ`, `AT_UID`, `AT_EUID`, `AT_GID`, `AT_EGID`,
    /// `AT_SECURE` and `AT_RANDOM`.
    const NUMBERS: [u64; 10] = [3, 4, 5, 6, 11, 12, 13, 14, 23, 25];
    let mut random = [0; 16];
    if layer.fill_random(&mut random).is_err() {
        // Without a good source, somebody could guess these. `unix.md` says so.
        let [low, high] = [kernel::read_counter(), layer.program.get()];
        let number = u128::from(high) << 64 | u128::from(low);
        random = number
            .wrapping_mul(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835)
            .to_le_bytes();
    }
    let random = address(Box::leak(Box::new(random)).as_ptr());
    let user = u64::from(USER);
    let values = [
        header.table,
        header.size,
        header.count,
        PAGE_SIZE,
        user,
        user,
        user,
        user,
        0,
        random,
    ];
    let mut list: Vec<u64> = page.words().map(keep_text).collect();
    let count = c_int::try_from(list.len()).unwrap_or(0);
    list.push(0);
    list.extend(page.environment().map(keep_text));
    list.push(0);
    list.extend(NUMBERS.into_iter().zip(values).flat_map(<[u64; 2]>::from));
    list.extend([0, 0]);
    let list = Box::leak(list.into_boxed_slice());
    (count, list.as_mut_ptr().cast())
}
