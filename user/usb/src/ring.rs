//! The rings: rows of entries in RAM through which the driver and the controller talk (sections
//! 4.9 and 6.4 of xHCI 1.2).
//!
//! An entry (a "TRB") has 16 bytes. Its bit 0 in the last 4 bytes, the cycle bit, says whose it is,
//! and what that means changes with every round. So an old entry never looks like a new one.
//!
//! **The driver never has more than one job in a ring.** So a ring is never full, and each address
//! in an event has only one that it can be.

use crate::ram::{Frame, Ram, halves, long};

/// How many bytes an entry has.
const ENTRY: u16 = 16;
/// The bit that says whose an entry is.
const CYCLE: u32 = 1;
/// The last entry of a ring, which leads back to the first: type 6, with the bit that changes the
/// meaning of the cycle bit (section 6.4.4.1).
const LINK: u32 = 6 << 10 | 1 << 1;

/// The type of a command that does nothing (section 6.4.3.1).
const NOTHING: u32 = 23 << 10;

/// An entry. The cycle bit does not count.
pub(crate) type Entry = [u32; 4];

/// A ring that the driver writes and the controller reads.
#[derive(Debug)]
pub(crate) struct Ring {
    /// The Page where it is.
    frame: Frame,
    /// Where it starts there.
    start: u16,
    /// How many entries it has, without the one that leads back.
    size: u16,
    /// Where the next entry goes.
    next: u16,
    /// What the cycle bit is for a new entry.
    cycle: bool,
}

impl Ring {
    /// Makes one. It has `size` entries and one more.
    pub(crate) fn new(ram: &Ram, frame: Frame, start: u16, size: u16) -> Self {
        let mut ring = Self {
            frame,
            start,
            size,
            next: 0,
            cycle: true,
        };
        ring.begin_anew(ram);
        ring
    }

    /// Makes it empty, for a controller that knows nothing about it. It must begin with the cycle
    /// bit 1 for each new device (sections 4.3.3 and 6.2.3.1).
    pub(crate) fn begin_anew(&mut self, ram: &Ram) {
        self.next = 0;
        self.cycle = true;
        ram.clear(self.frame, self.start, usize::from(self.size) * 4);
        let first = ram.address(self.frame, self.start);
        ram.write_long(self.frame, self.place(self.size), first);
        ram.write(self.frame, self.place(self.size) + 12, LINK);
    }

    /// Returns where an entry is in its Page.
    const fn place(&self, number: u16) -> u16 {
        self.start + number * ENTRY
    }

    /// Returns where the controller must go on, with the cycle bit of that entry in bit 0. The
    /// controller wants it so for each kind of ring (sections 5.4.5, 6.2.3 and 6.4.3.9).
    pub(crate) fn position(&self, ram: &Ram) -> u64 {
        ram.address(self.frame, self.place(self.next)) | u64::from(self.cycle)
    }

    /// Returns where it starts, for the controller. That is a multiple of 64.
    pub(crate) fn address(&self, ram: &Ram) -> u64 {
        ram.address(self.frame, self.start)
    }

    /// Makes the last entry a command that does nothing. The ring stands still, so it belongs to
    /// the driver (section 4.6.1.1).
    pub(crate) fn cancel_last(&self, ram: &Ram) {
        let (number, cycle) = match self.next.checked_sub(1) {
            Some(number) => (number, self.cycle),
            None => (self.size - 1, !self.cycle),
        };
        let command = [0, 0, 0, NOTHING | u32::from(cycle)];
        ram.write_all(self.frame, self.place(number), &command);
        ram.keep_order();
    }

    /// Writes a job of 1 to 3 entries, and returns the address of each. The controller can begin
    /// with it only when all of them are there: it gets the first one last.
    pub(crate) fn push<const N: usize>(&mut self, ram: &Ram, entries: [Entry; N]) -> [u64; N] {
        let mut first = None;
        let addresses = entries.map(|[a, b, c, d]| {
            let place = self.place(self.next);
            let is_first = first.is_none();
            let control = d & !CYCLE | u32::from(self.cycle);
            ram.write_all(self.frame, place, &[a, b, c]);
            if is_first {
                first = Some((place, control));
            } else {
                ram.keep_order();
                ram.write(self.frame, place + 12, control);
            }
            self.advance(ram);
            ram.address(self.frame, place)
        });
        if let Some((place, control)) = first {
            ram.keep_order();
            ram.write(self.frame, place + 12, control);
            // Before the doorbell.
            ram.keep_order();
        }
        addresses
    }

    /// Goes to the next entry, over the one that leads back.
    fn advance(&mut self, ram: &Ram) {
        self.next += 1;
        if self.next < self.size {
            return;
        }
        ram.keep_order();
        let control = LINK | u32::from(self.cycle);
        ram.write(self.frame, self.place(self.size) + 12, control);
        self.next = 0;
        self.cycle = !self.cycle;
    }
}

/// An event from the controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Event {
    /// The first 8 bytes: mostly the address of the entry to which it belongs.
    pub(crate) pointer: u64,
    /// How it has ended (section 6.4.5).
    pub(crate) code: u8,
    /// The 24 bits below that: how many bytes are missing.
    pub(crate) left: u32,
    /// The last 4 bytes: the type, and the numbers of the device and of its endpoint.
    pub(crate) control: u32,
}

/// The ring that the controller writes and the driver reads.
#[derive(Debug)]
pub(crate) struct Events {
    /// The Page where it is. It fills all of it.
    frame: Frame,
    /// The next entry to read.
    next: u16,
    /// What the cycle bit of a new entry is.
    cycle: bool,
}

impl Events {
    /// How many entries it has.
    pub(crate) const SIZE: u16 = 256;

    /// Takes a Page that is full of zeros.
    pub(crate) const fn new(frame: Frame) -> Self {
        Self {
            frame,
            next: 0,
            cycle: true,
        }
    }

    /// Returns the address of the next entry.
    pub(crate) fn address(&self, ram: &Ram) -> u64 {
        ram.address(self.frame, self.next * ENTRY)
    }

    /// Reads the next event, if there is one.
    pub(crate) fn next(&mut self, ram: &Ram) -> Option<Event> {
        let place = self.next * ENTRY;
        let control = ram.read(self.frame, place + 12);
        if (control & CYCLE != 0) != self.cycle {
            return None;
        }
        // Whatever is read from here on is not older than the cycle bit.
        ram.keep_order();
        let low = ram.read(self.frame, place);
        let high = ram.read(self.frame, place + 4);
        let status = ram.read(self.frame, place + 8);
        self.next += 1;
        if self.next == Self::SIZE {
            self.next = 0;
            self.cycle = !self.cycle;
        }
        let [.., code] = status.to_le_bytes();
        Some(Event {
            pointer: long(low, high),
            code,
            left: status & 0xff_ffff,
            control,
        })
    }
}

/// Returns an entry with an address in its first 8 bytes.
pub(crate) const fn entry(address: u64, status: u32, control: u32) -> Entry {
    let [low, high] = halves(address);
    [low, high, status, control]
}
