//! The program around [`init`]. It ends only if the root program refuses what `init` cannot do
//! without, which nobody but the root program can say then.
#![no_std]
#![no_main]

use abi::SlotName;
use archive::Archive;
use init::{Init, System};
use protocol::memory::{ARCHIVE_START, Limit, PROGRAM_PAGES};
use protocol::programs::{Priority, StartAddress};
use protocol::{Error, Failure};
use runtime::kernel;
use runtime::root::Root;
use runtime::slots::FreeSlots;

runtime::main!(main);

/// The code for an archive that is damaged.
const DAMAGED: u64 = 2;

/// The code for a request that the root program has refused.
const REFUSED: u64 = 1;

/// An address where no program has anything. One that begins there crashes at once.
const NOWHERE: u64 = 0x6000_0000;

/// The processor's counter, and the root program.
struct Computer {
    /// Starts programs.
    root: Root,
    /// How often the counter counts in a thousandth of a second.
    rate: u64,
}

impl System for Computer {
    fn milliseconds(&mut self) -> u64 {
        kernel::read_counter() / self.rate
    }

    /// Starts a program with a lower priority, and waits for its end. It has no file, because
    /// that would take most of the time, and crashes at its first instruction.
    fn settle(&mut self, priority: u64) {
        let limit = Limit::new(PROGRAM_PAGES);
        let priority = Priority::new(priority.saturating_sub(1));
        let start = StartAddress::new(NOWHERE);
        let (Some(limit), Some(priority), Some(start)) = (limit, priority, start) else {
            return;
        };
        // Without RAM for it, `init` goes on at once. A server that is not ready yet then counts
        // as one that has failed.
        let Ok(program) = self.root.create(limit, priority, false) else {
            return;
        };
        if self.root.begin(program, start, 0).is_err() {
            let _ = self.root.stop(program);
        }
        let _ = self.root.wait(program);
    }

    /// Does the same again and again. This does not depend on the clock server, which can be
    /// missing.
    fn pause(&mut self, milliseconds: u64, priority: u64) {
        let end = self.milliseconds().saturating_add(milliseconds);
        while self.milliseconds() < end {
            self.settle(priority);
        }
    }
}

/// Starts everything. `archive_size` is the size of the archive in bytes.
fn main(archive_size: u64) -> u64 {
    let Some(archive) = archive(archive_size) else {
        return DAMAGED;
    };
    let Err(_) = run(archive);
    REFUSED
}

/// Returns the archive, or `None` if it is damaged.
fn archive(size: u64) -> Option<Archive<'static>> {
    let start = usize::try_from(ARCHIVE_START).ok()?;
    let size = usize::try_from(size).ok()?;
    // SAFETY: the root program has put the archive there and says how large it is. It stays for
    // as long as this program runs, and nobody can write to it.
    let bytes = unsafe {
        core::slice::from_raw_parts(core::ptr::with_exposed_provenance::<u8>(start), size)
    };
    Archive::new(bytes).ok()
}

/// Starts all programs, and starts them again when they end.
fn run(archive: Archive<'static>) -> Result<core::convert::Infallible, Failure> {
    let root = Root::new();
    let mut slots = FreeSlots::new();
    let notification: SlotName = root.make_notification(&mut slots)?;
    let rate = (root.clock_rate()?.per_second / 1_000).max(1);
    let system = Computer { root, rate };
    let mut init = Init::new(root, notification, system, archive)?;
    loop {
        init.step();
        kernel::wait(notification).map_err(|_| Error::Gone)?;
    }
}
