//! How a program starts.

use core::cell::OnceCell;
use core::ptr;
use core::slice;

use protocol::start_page::{HEADER_SIZE, Nowhere, StartPage, Streams, Words};

use crate::command::Command;
use crate::root::Root;

/// The code with which a program ends that has panicked. Its lowest 8 bits are 101, which Rust
/// uses on other systems. With the bit above them, no `exit` in a shell looks like a panic.
pub const PANICKED: u64 = 256 + 101;

/// The code with which a program ends whose start page is wrong. It is above 255 for the same
/// reason as that of a panic.
pub const WRONG_PAGE: u64 = 256 + 102;

/// A value that only one Thread uses.
struct OneThread<T>(T);

// SAFETY: a program for Hyle has one Thread. On another system, nobody calls `begin`, which
// alone changes `COMMAND`, so all Threads of a test only see that it is empty.
unsafe impl<T> Sync for OneThread<T> {}

/// What this program has got from its creator.
static COMMAND: OneThread<OnceCell<Command>> = OneThread(OnceCell::new());

/// Returns what [`begin`] has found. `None` if this program was not made with
/// [`command!`](crate::command!).
pub(crate) fn command() -> Option<&'static Command> {
    COMMAND.0.get()
}

/// Reads the start page, for [`command!`](crate::command!). Ends the program with the code
/// [`WRONG_PAGE`] if there is something wrong with it.
///
/// # Safety
/// `argument` must be what the creator of this program has passed to `begin`: 0, or the
/// address of its start page. Only the first and only Thread may call it.
#[must_use]
pub unsafe fn begin(argument: usize) -> (&'static Command, Words<'static>) {
    // SAFETY: as the caller promises.
    let page = (argument != 0).then(|| unsafe { read(argument) });
    let (streams, nowhere, words) = match page {
        None => (Streams::default(), Nowhere::default(), Words::default()),
        Some(Some(page)) => (page.streams(), page.nowhere(), page.words()),
        Some(None) => Root::new().exit(WRONG_PAGE),
    };
    let new = || Command::new(Root::new(), streams).with_nowhere(nowhere);
    let command = COMMAND.0.get_or_init(new);
    (command, words)
}

/// Reads the page at this address. Returns `None` if there is something wrong with it.
///
/// # Safety
/// The creator of this program must have put a page there. If it has not, the program
/// crashes, which harms nobody else.
unsafe fn read(address: usize) -> Option<StartPage<'static>> {
    let start = ptr::with_exposed_provenance::<u8>(address);
    // SAFETY: the page has at least one Page of memory, which nobody can write to and which
    // stays for as long as the program runs.
    let header = unsafe { &*start.cast::<[u8; HEADER_SIZE]>() };
    let size = StartPage::used_size(header)?;
    // SAFETY: the page says that it has so many bytes, and its creator has made it.
    StartPage::read(unsafe { slice::from_raw_parts(start, size) })
}

/// Makes `$main` the start of the first program, the one that the kernel starts. It gets the
/// boot information and must not return.
///
/// All other programs use [`main!`](crate::main). They start with another number in `rdi`,
/// which would be taken for the address of the boot information.
#[macro_export]
macro_rules! program {
    ($main:path) => {
        /// The first instruction. The kernel leaves the stack pointer at a
        /// multiple of 16, as `call` expects, and `rdi` with the address of the
        /// boot information, where `$main` expects its argument.
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        extern "C" fn _start() -> ! {
            extern "C" fn start(info: &'static abi::BootInfo) -> ! {
                $main(info)
            }
            core::arch::naked_asm!("call {start}", "ud2", start = sym start)
        }
    };
}

/// Makes `$main` the start of a program that gets words and streams in a
/// [start page](protocol::start_page). It gets a `&'static` [`Command`] and the
/// [`Words`], and returns the code with which the program ends. 0 means success.
///
/// # Examples
/// A whole program, with the features `program` and `panic-handler` of this crate:
/// ```ignore
/// #![no_std]
/// #![no_main]
///
/// use protocol::start_page::Words;
/// use runtime::command::Command;
///
/// runtime::command!(main);
///
/// fn main(_command: &'static Command, words: Words<'static>) -> u64 {
///     for word in words.skip(1) {
///         runtime::println!("{word}");
///     }
///     0
/// }
/// ```
#[macro_export]
macro_rules! command {
    ($main:path) => {
        $crate::main!(start_command);

        /// Reads the start page and calls `$main`.
        fn start_command(argument: u64) -> u64 {
            let address = usize::try_from(argument).unwrap_or(0);
            // SAFETY: this is the argument of `begin`, and nothing has run before in this program.
            let (command, words) = unsafe { $crate::start::begin(address) };
            $main(command, words)
        }
    };
}

/// Makes `$main` the start of a program that the root program starts. It gets the argument
/// that its creator has passed to `begin`, and returns the code with which the program ends.
/// 0 means success.
///
/// # Examples
/// A whole program, with the features `program` and `panic-handler` of this crate:
/// ```ignore
/// #![no_std]
/// #![no_main]
///
/// runtime::main!(main);
///
/// fn main(argument: u64) -> u64 {
///     runtime::println!("Hello from a program with the argument {argument}");
///     0
/// }
/// ```
#[macro_export]
macro_rules! main {
    ($main:path) => {
        /// The first instruction. The root program leaves the stack pointer at a
        /// multiple of 16, as `call` expects, and `rdi` with the argument, where
        /// `$main` expects it.
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        extern "C" fn _start() -> ! {
            extern "C" fn start(argument: u64) -> ! {
                let code: u64 = $main(argument);
                $crate::root::Root::new().exit(code)
            }
            core::arch::naked_asm!("call {start}", "ud2", start = sym start)
        }
    };
}
