//! What the test of the whole system and its helper share: the orders and a small protocol.
//!
//! The test takes the place of `init`, the first program that the root program starts. So its
//! comments call it `init`. It starts the program `helper` many times, and each time the argument says what
//! that one has to do. This library is the list of these orders.
#![no_std]

extern crate alloc;

pub mod post;

use alloc::vec::Vec;

use protocol::memory::{Access, MAX_PAGES};
use protocol::{Error, Failure, Name};
use runtime::root::{Mapping, Root};

/// What stands in the file of `helper`, and which code it returns for [`Order::ExitWithMark`].
/// `init` changes it in its own memory.
pub const MARK: u64 = u64::from_le_bytes(*b"markMARK");

/// What a helper returns for [`Order::ExitWithMark`] if `init` has changed its file.
pub const CHANGED_MARK: u64 = u64::from_le_bytes(*b"changed!");

/// The address at which a helper maps what `init` shares with it.
pub const SHARED_AT: u64 = 0x5000_0000;

/// The code with which a program ends whose capability a helper has borrowed.
pub const BORROWED_CODE: u64 = 33;

/// The limit of a helper that starts nobody else, in Pages.
pub const LIMIT: u64 = 500;

/// The service that the youngest program of a family offers.
pub const FAMILY: &str = "family";

/// A name that a helper may connect to, but that nobody offers. It once meant something to the
/// root program.
pub const PROGRAMS: &str = "programs";

/// Another such name, which a helper may offer.
pub const PRINT: &str = "print";

/// The interrupt of the old PC timer.
pub const TIMER: u64 = 0;

/// What the program of [`Order::HearTimer`] gets from `init`, in this order. The others are those
/// of the keyboard, the first serial port and the mouse. Nobody connects them.
pub const INTERRUPTS: [u64; 4] = [TIMER, 1, 4, 12];

/// The first port of the old PC timer.
pub const TIMER_PORT: u64 = 0x40;

/// How many ports it has.
pub const TIMER_PORTS: u64 = 4;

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
    /// Starts three programs from the file that `init` shares with it: one that has ended, one
    /// that runs and is told to [`Follow`](Self::Follow), and one that has not begun. Then it
    /// waits for the post, and ends. Its code is their three numbers, [joined](join). The
    /// parameter is its own priority.
    Lead(u64),
    /// Does the same, but the one that runs is told to [`OfferFamily`](Self::OfferFamily).
    /// It never ends by itself.
    Follow(u64),
    /// Offers [`FAMILY`], but never receives anything.
    OfferFamily,
    /// Asks whoever offers [`FAMILY`], and gets `Gone` because that one ends.
    LoseFamily,
    /// Gives a child all that it has left of its limit, and gets it back.
    GiveAway,
    /// Prints a line in two parts. Between them, it waits for the post.
    PrintInParts,
    /// Prints a whole line.
    PrintLine,
    /// Prints a line without its end.
    PrintUnfinished,
    /// Prints a line, waits for the post, tries to print while there is no log server, waits
    /// again, and prints another line.
    PrintAround,
    /// Uses the ports that `init` has given it.
    UsePorts,
    /// Lets the old PC timer run, and hears its interrupts. Then it ends, while the timer goes on.
    HearTimer,
    /// Has got no interrupt, and tries to connect one.
    BindNothing,
    /// Goes on after the example server has ended, and finds the next one.
    Survive,
    /// Reads from the buffer after the example server has ended.
    ReadAfterEnd,
    /// Asks the post for something, and gets `Gone` because the post ends.
    LosePost,
    /// Offers the post, but never receives anything.
    IgnorePost,
    /// Uses RAM for a device, which `init` has allowed. It ends without giving back all of it.
    UseDevicePages,
    /// Reads the settings of the first PCI device, which lie at this address.
    ReadPci(u64),
    /// Computes without end.
    Compute,
    /// Has a share of one thousandth and the lowest priority, and ends as soon as all others
    /// wait for something.
    Settle,
    /// Uses AVX-512, and ends with 0 if the registers hold what was put there.
    UseAvx512,
    /// Exchanges the buffer with the example server, creates a program that never begins, and
    /// waits for the post.
    HaveChild,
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
            Self::Lead(priority) => (19, priority),
            Self::Survive => (20, 0),
            Self::ReadAfterEnd => (21, 0),
            Self::UseAvx512 => (22, 0),
            Self::LosePost => (23, 0),
            Self::IgnorePost => (24, 0),
            Self::Follow(priority) => (25, priority),
            Self::OfferFamily => (26, 0),
            Self::LoseFamily => (27, 0),
            Self::GiveAway => (28, 0),
            Self::PrintInParts => (29, 0),
            Self::PrintLine => (30, 0),
            Self::PrintUnfinished => (31, 0),
            Self::PrintAround => (32, 0),
            Self::UsePorts => (33, 0),
            Self::HearTimer => (34, 0),
            Self::BindNothing => (35, 0),
            Self::UseDevicePages => (36, 0),
            Self::ReadPci(address) => (37, address),
            Self::Compute => (38, 0),
            Self::Settle => (39, 0),
            Self::HaveChild => (40, 0),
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
            19 => Self::Lead(parameter),
            20 => Self::Survive,
            21 => Self::ReadAfterEnd,
            22 => Self::UseAvx512,
            23 => Self::LosePost,
            24 => Self::IgnorePost,
            25 => Self::Follow(parameter),
            26 => Self::OfferFamily,
            27 => Self::LoseFamily,
            28 => Self::GiveAway,
            29 => Self::PrintInParts,
            30 => Self::PrintLine,
            31 => Self::PrintUnfinished,
            32 => Self::PrintAround,
            33 => Self::UsePorts,
            34 => Self::HearTimer,
            35 => Self::BindNothing,
            36 => Self::UseDevicePages,
            37 => Self::ReadPci(parameter),
            38 => Self::Compute,
            39 => Self::Settle,
            40 => Self::HaveChild,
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
