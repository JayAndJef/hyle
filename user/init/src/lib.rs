//! What `init` and its helper share: the orders, a small protocol, and the heap.
//!
//! `init` is the first program that the root program starts. Here it is a test of the whole
//! system. It starts the program `helper` many times, and each time the argument says what
//! that one has to do. This library is the list of these orders.
#![no_std]

extern crate alloc;

pub mod post;

use alloc::vec::Vec;

use protocol::memory::{Access, MAX_PAGES};
use protocol::{Error, Failure, Name};
use runtime::heap::Heap;
use runtime::root::{Mapping, Root};

/// The memory for `Vec` in both programs.
#[global_allocator]
static HEAP: Heap = Heap::new();

/// What stands in the file of `helper`, and which code it returns for [`Order::ExitWithMark`].
/// `init` changes it in its own memory.
pub const MARK: u64 = u64::from_le_bytes(*b"markMARK");

/// What a helper returns for [`Order::ExitWithMark`] if `init` has changed its file.
pub const CHANGED_MARK: u64 = u64::from_le_bytes(*b"changed!");

/// The address at which a helper maps what `init` shares with it.
pub const SHARED_AT: u64 = 0x5000_0000;

/// The code with which a program ends whose capability a helper has borrowed.
pub const BORROWED_CODE: u64 = 33;

/// The code of a program that a helper has started, and that ends before the helper. The one
/// that ends after it returns the next higher code.
pub const CHILD_CODE: u64 = 77;

/// The limit of such a program, in Pages.
pub const CHILD_LIMIT: u64 = 500;

/// What a helper has to do. The argument of `begin` holds the number of the order in its
/// lowest 8 bits, and a parameter above them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Ends with this code at once.
    Exit(u64),
    /// Ends with the number that lies in its file.
    ExitWithMark,
    /// Checks what a program finds when it starts, and uses most of its stack.
    LookAround,
    /// Uses more and more memory up to this limit, which is its own.
    ReachLimit(u64),
    /// Maps all free RAM and uses every Page. Ends with their number.
    TakeAllRam,
    /// Reads a byte at this address.
    Read(u64),
    /// Writes a byte at this address.
    Write(u64),
    /// Jumps to this address.
    Jump(u64),
    /// Uses more stack than it has.
    OverflowStack,
    /// Executes an invalid instruction.
    Invalid,
    /// Is the server of the protocol [`post`].
    ServePost,
    /// Waits until the post brings something. Ends with the first number.
    Fetch,
    /// Exchanges the whole buffer with the example server several times. The parameter makes
    /// the contents differ.
    Exchange(u64),
    /// Tries what it may not do. The parameter is its own number.
    TryServices(u64),
    /// Asks about this program, with which it has nothing to do.
    AskAboutStranger(u64),
    /// Lends its capability for the root program to the post.
    Lend,
    /// Adds 1 to the first number in the memory that `init` shares with it.
    CountUp,
    /// Writes to the memory that `init` shares with it only for reading.
    WriteToReadOnly,
    /// Starts the file that `init` shares with it, with this priority. When it ends, it has
    /// one child that has ended, one that still runs, and one that has not begun. Its code is
    /// their three numbers, [joined](join).
    Leave(u64),
    /// Goes on after the example server has ended, and finds the next one.
    Survive,
    /// Reads from the buffer after the example server has ended.
    ReadAfterEnd,
    /// Asks the post for something, and gets `Gone` because the post ends.
    LosePost,
    /// Offers the post, but never receives anything.
    IgnorePost,
    /// Uses AVX-512, and ends with 0 if the registers hold what was put there.
    UseAvx512,
}

/// Where the parameter starts in the argument.
const PARAMETER: u32 = 8;

impl Order {
    /// Returns the argument for the helper.
    #[must_use]
    pub const fn encode(self) -> u64 {
        let (number, parameter) = match self {
            Self::Exit(code) => (1, code),
            Self::ExitWithMark => (2, 0),
            Self::LookAround => (3, 0),
            Self::ReachLimit(limit) => (4, limit),
            Self::TakeAllRam => (5, 0),
            Self::Read(address) => (6, address),
            Self::Write(address) => (7, address),
            Self::Jump(address) => (8, address),
            Self::OverflowStack => (9, 0),
            Self::Invalid => (10, 0),
            Self::ServePost => (11, 0),
            Self::Fetch => (12, 0),
            Self::Exchange(number) => (13, number),
            Self::TryServices(own) => (14, own),
            Self::AskAboutStranger(program) => (15, program),
            Self::Lend => (16, 0),
            Self::CountUp => (17, 0),
            Self::WriteToReadOnly => (18, 0),
            Self::Leave(priority) => (19, priority),
            Self::Survive => (20, 0),
            Self::ReadAfterEnd => (21, 0),
            Self::UseAvx512 => (22, 0),
            Self::LosePost => (23, 0),
            Self::IgnorePost => (24, 0),
        };
        number | (parameter << PARAMETER)
    }

    /// Undoes [`Order::encode`]. Returns `None` if there is no such order.
    #[must_use]
    pub const fn decode(argument: u64) -> Option<Self> {
        let parameter = argument >> PARAMETER;
        Some(match argument & 0xff {
            1 => Self::Exit(parameter),
            2 => Self::ExitWithMark,
            3 => Self::LookAround,
            4 => Self::ReachLimit(parameter),
            5 => Self::TakeAllRam,
            6 => Self::Read(parameter),
            7 => Self::Write(parameter),
            8 => Self::Jump(parameter),
            9 => Self::OverflowStack,
            10 => Self::Invalid,
            11 => Self::ServePost,
            12 => Self::Fetch,
            13 => Self::Exchange(parameter),
            14 => Self::TryServices(parameter),
            15 => Self::AskAboutStranger(parameter),
            16 => Self::Lend,
            17 => Self::CountUp,
            18 => Self::WriteToReadOnly,
            19 => Self::Leave(parameter),
            20 => Self::Survive,
            21 => Self::ReadAfterEnd,
            22 => Self::UseAvx512,
            23 => Self::LosePost,
            24 => Self::IgnorePost,
            _ => return None,
        })
    }
}

/// How many bits each number has in [`join`].
const JOINED: u32 = 20;

/// Puts three small numbers into one.
///
/// # Panics
/// If one of them has more than 20 bits.
#[must_use]
pub fn join(numbers: [u64; 3]) -> u64 {
    assert!(numbers.iter().all(|number| number >> JOINED == 0));
    let [first, second, third] = numbers;
    first | second << JOINED | third << (2 * JOINED)
}

/// Undoes [`join`].
#[must_use]
pub const fn split(joined: u64) -> [u64; 3] {
    let mask = (1 << JOINED) - 1;
    [
        joined & mask,
        joined >> JOINED & mask,
        joined >> (2 * JOINED) & mask,
    ]
}

/// Makes a name.
///
/// # Panics
/// If the text cannot be one.
#[must_use]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
pub fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

/// Returns the failure for an error of the server.
#[must_use]
pub const fn failure(error: Error) -> Failure {
    Failure::Error(error)
}

/// The most ranges that [`take_all_ram`] can note: 4 GiB, and some smaller ones.
const RANGES: usize = 4096 + 16;

/// Maps memory until none is left, in smaller and smaller ranges, and returns all of it.
///
/// The first call makes the heap larger, for the list. All later calls find room there.
///
/// # Panics
/// If the reason for the end is anything but missing RAM.
#[must_use]
pub fn take_all_ram(root: &Root) -> Vec<Mapping> {
    let mut all = Vec::with_capacity(RANGES);
    let mut pages = MAX_PAGES;
    while pages > 0 {
        match root.map(pages, Access::ReadWrite) {
            Ok(mapping) => all.push(mapping),
            Err(reason) => {
                assert_eq!(reason, failure(Error::OutOfMemory));
                pages /= 2;
            }
        }
        assert!(all.len() < RANGES, "this test is made for less RAM");
    }
    all
}

/// Returns how many Pages these ranges have together.
#[must_use]
pub fn count_pages(ranges: &[Mapping]) -> u64 {
    ranges.iter().map(Mapping::pages).sum()
}
