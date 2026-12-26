//! The driver for a virtio disk, in the modern form of virtio (version 1).
//!
//! It gets the device ready as sections 3.1.1, 4.1.5.1 and 5.2.5 of the specification say, and
//! sends one request at a time.
//!
//! **After every doubt, there is a reset.** If the disk does not answer in time, stops, or answers
//! nonsense, it can still write into the memory of the queue. So the driver starts a reset at
//! once, and touches this memory only after the device has said that the reset is done. The client
//! does not wait for that: its request has failed already, and the next one waits.

use protocol::disk::{BLOCK_SIZE, MAX_BLOCKS};
use protocol::pci::Width;
use runtime::calls::SystemCalls;
use runtime::root::{Mapping, Root, RootCalls};

use crate::hardware::{Hardware, Signals};
use crate::layout::{COMMON_SIZE, Layout, MESSAGE_SIZE, Structure};
use crate::patience::{Patience, Until};
#[cfg(feature = "testing")]
use crate::queue::Mischief;
use crate::queue::{
    Kind, MOST_DESCRIPTORS, OTHER_DESCRIPTORS, Order, PIECE_SIZE, Pieces, Progress, Queue,
};
use crate::registers::Registers;
use crate::trouble::Trouble;

/// The common structure: which 32 bits of the features `OFFERED` shows.
const OFFERED_SELECT: u64 = 0;
/// Features that the device has.
const OFFERED: u64 = 4;
/// Which 32 bits of the features go into `ACCEPTED`.
const ACCEPTED_SELECT: u64 = 8;
/// Features that the driver uses.
const ACCEPTED: u64 = 12;
/// Which message reports that the settings of the disk have changed.
const CHANGE_MESSAGE: u64 = 16;
/// How far the driver is, with the bits below. Writing 0 resets the device.
const STATUS: u64 = 20;
/// A number that changes together with the settings of the disk.
const GENERATION: u64 = 21;
/// Which queue the registers from here on mean.
const QUEUE_SELECT: u64 = 22;
/// How many descriptors the queue has.
const QUEUE_SIZE: u64 = 24;
/// Which message reports that a request is finished.
const QUEUE_MESSAGE: u64 = 26;
/// Whether the device uses the queue.
const QUEUE_ENABLE: u64 = 28;
/// Which of the registers for notifying belongs to the queue.
const QUEUE_NOTIFY: u64 = 30;
/// The address of the descriptors.
const QUEUE_DESCRIPTORS: u64 = 32;
/// The address of the available ring.
const QUEUE_AVAILABLE: u64 = 40;
/// The address of the used ring.
const QUEUE_USED: u64 = 48;

/// Status: the driver has noticed the device.
const NOTICED: u32 = 1;
/// Status: the driver can use it.
const HAS_DRIVER: u32 = 2;
/// Status: everything is ready.
const READY: u32 = 4;
/// Status: both agree about the features.
const FEATURES_OK: u32 = 8;
/// Status, set by the device: it cannot go on.
const NEEDS_RESET: u32 = 64;
/// Status: the driver has given up.
const GIVEN_UP: u32 = 128;

/// The settings of the disk: how many sectors it has.
const CAPACITY: u64 = 0;
/// How many bytes a descriptor may name.
const SIZE_LIMIT: u64 = 8;
/// How many descriptors with blocks a request may have.
const COUNT_LIMIT: u64 = 12;

/// Feature: the device limits the size for a descriptor.
const HAS_SIZE_LIMIT: u64 = 1 << 1;
/// Feature: the device limits the number of descriptors with blocks.
const HAS_COUNT_LIMIT: u64 = 1 << 2;
/// Feature: the disk cannot be written.
const READ_ONLY: u64 = 1 << 5;
/// Feature: the disk has a cache, and can store what is in it.
const FLUSH: u64 = 1 << 9;
/// Feature: virtio of version 1 or later.
const VERSION_1: u64 = 1 << 32;
/// Feature: the addresses that the device uses are translated, or limited.
const ACCESS_PLATFORM: u64 = 1 << 33;

/// How many bytes a sector has, whatever else the disk says.
const SECTOR_SIZE: u32 = 512;

/// How many sectors a block has.
const SECTORS: u64 = 8;

/// How often the driver reads the settings of the disk, until they stay the same meanwhile.
const TRIES: u32 = 8;

/// What the driver knows about a disk that is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// How many blocks it has.
    pub blocks: u64,
    /// Whether it can be written.
    pub is_writable: bool,
    /// Whether it has a cache that must be flushed.
    has_cache: bool,
    /// How many bytes a descriptor may name, a power of 2.
    step: u32,
    /// The most blocks in one request to the device, 1 to 16.
    most: u64,
    /// The register for notifying the device.
    notify: u64,
}

/// How far the device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Nobody knows what it does. It needs a reset.
    Unknown,
    /// The reset has begun.
    Resetting,
    /// It works.
    Ready(Facts),
    /// It has not finished a reset. Its memory can never be used again.
    Lost,
}

/// A virtio disk.
#[derive(Debug)]
pub struct Disk<H: Hardware, C = SystemCalls> {
    /// The device.
    hardware: H,
    /// Gives RAM for the device.
    root: Root<C>,
    /// Where the registers are, once the driver has found them.
    layout: Option<Layout>,
    /// Those that are mapped.
    registers: Registers<H::Page>,
    /// The memory for the queue, as long as it is not complete.
    pieces: Pieces,
    /// The memory for the queue.
    queue: Option<Queue>,
    /// How far the device is.
    state: State,
    /// Whether something was written since the last `flush`, and can still be in the cache.
    has_unstored: bool,
    /// Whether a reset has come after that. The cache can be empty since then.
    has_lost_cache: bool,
    /// What the log has got last, unless a request has succeeded since then.
    reported: Option<Trouble>,
}

impl<H: Hardware, C: RootCalls> Disk<H, C> {
    /// Does nothing with the device yet.
    pub fn new(root: Root<C>, hardware: H) -> Self {
        Self {
            hardware,
            root,
            layout: None,
            registers: Registers::new(),
            pieces: Pieces::default(),
            queue: None,
            state: State::Unknown,
            has_unstored: false,
            has_lost_cache: false,
            reported: None,
        }
    }

    /// Resets the device, so that it writes to no RAM any more, and does nothing else. It needs
    /// neither RAM for the device nor the permission to switch it on.
    ///
    /// # Errors
    /// Any [`Trouble`] that keeps the driver from it. After [`Trouble::NoReset`], the device can
    /// still write.
    pub fn reset(&mut self, patience: &mut Patience<impl Signals, C>) -> Result<(), Trouble> {
        let result = self.finish_reset(patience).map(drop);
        patience.end();
        self.note(result)
    }

    /// Gets the disk ready if it is not, and returns what it is like.
    ///
    /// # Errors
    /// Any [`Trouble`] that keeps the driver from it.
    pub fn ready(&mut self, patience: &mut Patience<impl Signals, C>) -> Result<Facts, Trouble> {
        let result = self.get_ready(patience);
        self.note(result)
    }

    /// Reads `count` blocks from `first` on into the buffer of a client. They exist, and there
    /// are at most 16.
    ///
    /// # Errors
    /// Any [`Trouble`]. The buffer can hold anything then.
    pub fn read(
        &mut self,
        patience: &mut Patience<impl Signals, C>,
        first: u64,
        count: u64,
        buffer: &Mapping,
    ) -> Result<(), Trouble> {
        let result = self.move_blocks(patience, Kind::Read, first, count, buffer);
        self.note(result)
    }

    /// Writes `count` blocks from `first` on, out of the buffer of a client. They exist, and
    /// there are at most 16.
    ///
    /// # Errors
    /// Any [`Trouble`]. Each block can be old, new or a mixture then.
    pub fn write(
        &mut self,
        patience: &mut Patience<impl Signals, C>,
        first: u64,
        count: u64,
        buffer: &Mapping,
    ) -> Result<(), Trouble> {
        let result = self.move_blocks(patience, Kind::Write, first, count, buffer);
        // The client does not rely on blocks for which it gets an error.
        self.has_unstored |= result.is_ok();
        self.note(result)
    }

    /// Waits until everything is stored that has been written.
    ///
    /// # Errors
    /// Any [`Trouble`]. Nobody knows then what is stored. [`Trouble::CacheLost`] comes once if
    /// there was a reset after the last [`write`](Self::write).
    pub fn flush(&mut self, patience: &mut Patience<impl Signals, C>) -> Result<(), Trouble> {
        let result = self.get_ready(patience).and_then(|facts| {
            if !facts.has_cache {
                return Ok(());
            }
            if self.has_lost_cache {
                return Err(Trouble::CacheLost);
            }
            let order = Order {
                kind: Kind::Flush,
                sector: 0,
                size: 0,
                step: facts.step,
            };
            self.carry_out(patience, facts, order)
        });
        // Also after an error, because the client knows of it now.
        self.has_unstored = false;
        self.has_lost_cache = false;
        self.note(result)
    }

    /// Does something wrong.
    #[cfg(feature = "testing")]
    pub fn misbehave(&mut self, patience: &mut Patience<impl Signals, C>, mischief: Mischief) {
        let Ok(facts) = self.get_ready(patience) else {
            return;
        };
        if let Ok(queue) = self.queue() {
            queue.mischief = Some(mischief);
        }
        // Nobody hears of this request, and it changes nothing on the disk.
        let order = Order {
            kind: Kind::Read,
            sector: 0,
            size: 4_096,
            step: facts.step,
        };
        let _ = self.carry_out(patience, facts, order);
    }

    /// Passes a new trouble on to the log.
    fn note<T>(&mut self, result: Result<T, Trouble>) -> Result<T, Trouble> {
        let trouble = result.as_ref().err().copied();
        if let Some(trouble) = trouble
            && self.reported != Some(trouble)
        {
            self.hardware.report(trouble);
        }
        self.reported = trouble;
        result
    }

    /// Reads or writes blocks, in as many requests as the device needs.
    fn move_blocks(
        &mut self,
        patience: &mut Patience<impl Signals, C>,
        kind: Kind,
        first: u64,
        count: u64,
        buffer: &Mapping,
    ) -> Result<(), Trouble> {
        let facts = self.get_ready(patience)?;
        let mut done = 0;
        while done < count {
            let blocks = facts.most.min(count - done);
            let order = Order {
                kind,
                // The disk has a block with this number, and so 8 times as many sectors.
                sector: (first + done) * SECTORS,
                size: u32::try_from(blocks * BLOCK_SIZE).map_err(|_| Trouble::Nonsense)?,
                step: facts.step,
            };
            if kind == Kind::Write {
                for block in 0..blocks {
                    self.queue()?.take_in(buffer, done + block, block)?;
                }
            }
            self.carry_out(patience, facts, order)?;
            if kind == Kind::Read {
                for block in 0..blocks {
                    self.queue()?.hand_out(buffer, block, done + block)?;
                }
            }
            done += blocks;
        }
        Ok(())
    }

    /// Returns the queue, which exists once the disk has been ready.
    fn queue(&mut self) -> Result<&mut Queue, Trouble> {
        self.queue.as_mut().ok_or(Trouble::NoQueue)
    }

    /// Sends a request to the device, and waits until it is finished. Starts a reset if that does
    /// not happen, or not as it should.
    fn carry_out(
        &mut self,
        patience: &mut Patience<impl Signals, C>,
        facts: Facts,
        order: Order,
    ) -> Result<(), Trouble> {
        self.queue()?.send(order)?;
        // The number of the queue.
        self.registers.write(facts.notify, Width::Two, 0);
        #[cfg(feature = "testing")]
        {
            let mischief = self.queue()?.mischief.take();
            assert!(
                mischief != Some(Mischief::Crash),
                "somebody has asked for it"
            );
        }
        let result = self.wait_for_result(patience);
        // After an error of a request, the device goes on.
        if !matches!(result, Ok(()) | Err(Trouble::Error)) {
            self.begin_reset();
        }
        result
    }

    /// Waits until the request is finished.
    fn wait_for_result(&mut self, patience: &mut Patience<impl Signals, C>) -> Result<(), Trouble> {
        let mut has_time = true;
        loop {
            match self.queue()?.look()? {
                Progress::Done => return Ok(()),
                Progress::Failed => return Err(Trouble::Error),
                Progress::Nonsense => return Err(Trouble::Nonsense),
                Progress::Working => {}
            }
            let status = self.status();
            if status & NEEDS_RESET != 0 || status & READY == 0 {
                return Err(Trouble::Stopped);
            }
            if !has_time {
                return Err(Trouble::TimeOut);
            }
            has_time = patience.wait(Until::Interrupt);
        }
    }

    /// Gets the disk ready if it is not.
    fn get_ready(&mut self, patience: &mut Patience<impl Signals, C>) -> Result<Facts, Trouble> {
        if let State::Ready(facts) = self.state {
            return Ok(facts);
        }
        let (layout, common) = self.finish_reset(patience)?;
        match self.set_up(&layout, common) {
            Ok(facts) => {
                self.state = State::Ready(facts);
                Ok(facts)
            }
            Err(trouble) => {
                // A driver may set bits, but clear none.
                self.set_status(common, self.status() | GIVEN_UP);
                self.state = State::Unknown;
                Err(trouble)
            }
        }
    }

    /// Finds the registers, begins a reset unless one is running, and waits until it is done.
    /// Returns where the registers are, and those of the common structure.
    fn finish_reset(
        &mut self,
        patience: &mut Patience<impl Signals, C>,
    ) -> Result<(Layout, u64), Trouble> {
        if self.state == State::Lost {
            return Err(Trouble::NoReset);
        }
        let layout = match self.layout {
            Some(layout) => layout,
            None => Layout::find(&mut self.hardware)?,
        };
        let common = layout.common.ok_or(Trouble::NoRegisters)?.address;
        self.registers
            .open(&mut self.hardware, common, COMMON_SIZE)?;
        self.layout = Some(layout);

        if self.state != State::Resetting {
            self.begin_reset();
        }
        let mut has_time = true;
        while self.status() != 0 {
            if !has_time {
                self.state = State::Lost;
                return Err(Trouble::NoReset);
            }
            // The device does not signal the end of a reset.
            has_time = patience.wait(Until::Change);
        }
        Ok((layout, common))
    }

    /// Tells the device to forget everything.
    fn begin_reset(&mut self) {
        if let Some(common) = self.layout.and_then(|layout| layout.common) {
            self.set_status(common.address, 0);
            self.state = State::Resetting;
            self.has_lost_cache |= self.has_unstored;
        }
    }

    /// Reads the status. If no device answers, all bits are ones.
    fn status(&self) -> u32 {
        let common = self.layout.and_then(|layout| layout.common);
        common.map_or(u8::MAX.into(), |common| {
            self.registers.read(common.address + STATUS, Width::One)
        })
    }

    /// Writes the status.
    fn set_status(&self, common: u64, status: u32) {
        self.registers.write(common + STATUS, Width::One, status);
    }

    /// Gets a device ready that has finished its reset.
    ///
    /// `pci` switches it on only here. So nothing that an older driver has started can use RAM
    /// again.
    fn set_up(&mut self, layout: &Layout, common: u64) -> Result<Facts, Trouble> {
        let notify = layout.notify.ok_or(Trouble::NoRegisters)?;
        let disk = layout.disk.ok_or(Trouble::NoRegisters)?;
        let message = layout.message.ok_or(Trouble::NoInterrupt)?;
        // The part that the driver can use: the size, and the two limits.
        let used = disk.size.min(COUNT_LIMIT + 4);
        self.registers
            .open(&mut self.hardware, disk.address, used)?;
        self.registers
            .open(&mut self.hardware, message, MESSAGE_SIZE)?;

        self.set_status(common, NOTICED);
        self.set_status(common, NOTICED | HAS_DRIVER);
        let features = self.agree(common, disk)?;
        self.set_message(message);
        self.hardware.switch_on().map_err(Trouble::NotSwitchedOn)?;
        self.take_message(common + CHANGE_MESSAGE)?;
        let (sectors, step, count) = self.read_limits(common, disk, features)?;
        let size = self.set_up_queue(common)?;
        let notify = self.find_notify(common, notify, layout.multiplier)?;

        let count = count.min(u32::from(size - OTHER_DESCRIPTORS));
        let most = u64::from(step) * u64::from(count) / BLOCK_SIZE;
        if most == 0 {
            return Err(Trouble::NoQueue);
        }
        self.set_status(common, NOTICED | HAS_DRIVER | FEATURES_OK | READY);
        Ok(Facts {
            blocks: sectors / SECTORS,
            is_writable: features & READ_ONLY == 0,
            has_cache: features & FLUSH != 0,
            step,
            most: most.min(MAX_BLOCKS),
            notify,
        })
    }

    /// Agrees with the device about the features. Returns those in use.
    fn agree(&self, common: u64, disk: Structure) -> Result<u64, Trouble> {
        let mut offered = 0;
        for (half, shift) in [(0, 0), (1, 32)] {
            self.registers
                .write(common + OFFERED_SELECT, Width::Four, half);
            let bits = self.registers.read(common + OFFERED, Width::Four);
            offered |= u64::from(bits) << shift;
        }
        if offered & VERSION_1 == 0 {
            return Err(Trouble::TooOld);
        }
        // Section 6 of virtio 1.2: without this feature, the device uses physical addresses.
        if self.hardware.is_limited() && offered & ACCESS_PLATFORM == 0 {
            return Err(Trouble::GoesAround);
        }
        let mut wanted = VERSION_1 | READ_ONLY | FLUSH | ACCESS_PLATFORM;
        // Without the register for it, a limit cannot be read.
        if disk.size >= SIZE_LIMIT + 4 {
            wanted |= HAS_SIZE_LIMIT;
        }
        if disk.size >= COUNT_LIMIT + 4 {
            wanted |= HAS_COUNT_LIMIT;
        }
        let accepted = offered & wanted;
        let [a, b, c, d, e, f, g, h] = accepted.to_le_bytes();
        let halves = [[a, b, c, d], [e, f, g, h]].map(u32::from_le_bytes);
        for (number, half) in (0..).zip(halves) {
            self.registers
                .write(common + ACCEPTED_SELECT, Width::Four, number);
            self.registers.write(common + ACCEPTED, Width::Four, half);
        }
        self.set_status(common, NOTICED | HAS_DRIVER | FEATURES_OK);
        if self.status() & FEATURES_OK != 0 {
            Ok(accepted)
        } else {
            Err(Trouble::Refused)
        }
    }

    /// Writes the first entry of the table for messages.
    fn set_message(&mut self, entry: u64) {
        let (address, value) = self.hardware.message();
        // The last register holds the message back while the others change.
        self.registers.write(entry + 12, Width::Four, 1);
        self.registers.write_long(entry, address);
        self.registers.write(entry + 8, Width::Four, value);
        self.registers.write(entry + 12, Width::Four, 0);
    }

    /// Lets the device use the first message of the table for an event.
    fn take_message(&self, register: u64) -> Result<(), Trouble> {
        self.registers.write(register, Width::Two, 0);
        // If it cannot, the device says 0xffff.
        if self.registers.read_short(register) == 0 {
            Ok(())
        } else {
            Err(Trouble::NoInterrupt)
        }
    }

    /// Sets up the first queue. Returns how many descriptors it has: a power of 2, and at least 4.
    fn set_up_queue(&mut self, common: u64) -> Result<u16, Trouble> {
        self.registers.write(common + QUEUE_SELECT, Width::Two, 0);
        let most = self.registers.read_short(common + QUEUE_SIZE);
        // The largest power of 2 that is not above it.
        let size = most.checked_ilog2().map_or(0, |bits| 1 << bits);
        let size = MOST_DESCRIPTORS.min(size);
        if size < 4 {
            return Err(Trouble::NoQueue);
        }
        if self.queue.is_none() {
            self.queue = Some(self.pieces.complete(&self.root)?);
        }
        let queue = self.queue()?;
        queue.clear(size)?;
        let addresses = queue.addresses();

        self.registers
            .write(common + QUEUE_SIZE, Width::Two, size.into());
        self.take_message(common + QUEUE_MESSAGE)?;
        self.registers
            .write_long(common + QUEUE_DESCRIPTORS, addresses.descriptors);
        self.registers
            .write_long(common + QUEUE_AVAILABLE, addresses.available);
        self.registers
            .write_long(common + QUEUE_USED, addresses.used);
        self.registers.write(common + QUEUE_ENABLE, Width::Two, 1);
        Ok(size)
    }

    /// Finds the register for notifying the device about the first queue, and maps it.
    fn find_notify(
        &mut self,
        common: u64,
        notify: Structure,
        multiplier: u32,
    ) -> Result<u64, Trouble> {
        let number = self.registers.read_short(common + QUEUE_NOTIFY);
        // Neither overflows: the factors have 16 and 32 bits.
        let place = u64::from(number) * u64::from(multiplier);
        if place + 2 > notify.size {
            return Err(Trouble::NoRegisters);
        }
        let address = notify.address.checked_add(place);
        let address = address.filter(|address| address.is_multiple_of(2));
        let address = address.ok_or(Trouble::NoRegisters)?;
        self.registers.open(&mut self.hardware, address, 2)?;
        Ok(address)
    }

    /// Reads the settings of the disk: how many sectors it has, how many bytes a descriptor may
    /// name, and how many descriptors with blocks a request may have.
    fn read_limits(
        &self,
        common: u64,
        disk: Structure,
        features: u64,
    ) -> Result<(u64, u32, u32), Trouble> {
        let read = |place| self.registers.read(disk.address + place, Width::Four);
        let generation = || self.registers.read(common + GENERATION, Width::One);
        for _ in 0..TRIES {
            let before = generation();
            let sectors = u64::from(read(CAPACITY)) | u64::from(read(CAPACITY + 4)) << 32;
            let size = if features & HAS_SIZE_LIMIT == 0 {
                u32::MAX
            } else {
                read(SIZE_LIMIT)
            };
            // A device that does not say it may only take one. One is also the least that makes
            // sense.
            let count = if features & HAS_COUNT_LIMIT == 0 {
                1
            } else {
                read(COUNT_LIMIT).max(1)
            };
            if generation() != before {
                continue;
            }
            if size < SECTOR_SIZE {
                return Err(Trouble::NoQueue);
            }
            // A power of 2, so that no descriptor reaches over the end of a piece of memory.
            let step = size.checked_ilog2().map_or(0, |bits| 1 << bits);
            let largest = u32::try_from(PIECE_SIZE).unwrap_or(SECTOR_SIZE);
            return Ok((sectors, largest.min(step), count));
        }
        Err(Trouble::Restless)
    }
}
