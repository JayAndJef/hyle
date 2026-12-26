//! The driver for a virtio disk, in the modern form of virtio (version 1).
//!
//! It gets the device ready as sections 3.1.1, 4.1.5.1 and 5.2.5 of the specification say, and
//! keeps as many requests in its queue as the server has begun.
//!
//! **One command of the server can need several requests,** because a device can limit how many
//! blocks one has. They run one after another. And a small queue can be full. So the driver keeps
//! what it cannot send yet, and sends it as soon as others have finished, the oldest first.

use block_server::{Driver, Ended, Facts, Memory, NotReady, Order, TAGS, Tag, Wait};
use protocol::disk::{BLOCK_SIZE, MAX_BLOCKS};
use protocol::pci::Width;
use runtime::calls::SystemCalls;
use runtime::root::{Root, RootCalls};

use crate::hardware::Hardware;
use crate::layout::{COMMON_SIZE, Layout, MESSAGE_SIZE, Structure};
use crate::queue::{Kind, MOST_DESCRIPTORS, OTHER_DESCRIPTORS, PIECE_SIZE, Queue, Request};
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

/// What the driver needs to know to send requests to a disk that is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Limits {
    /// How many bytes a descriptor may name, a power of 2.
    step: u32,
    /// The most blocks in one request to the device, 1 to 16.
    most: u64,
    /// The register for notifying the device.
    notify: u64,
}

/// A command of the server that has not ended.
#[derive(Clone, Copy, Debug)]
struct Command {
    /// What to do.
    kind: Kind,
    /// The first block.
    first: u64,
    /// How many blocks there are. 0 for a flush.
    count: u64,
    /// The RAM for them. `None` for a flush.
    memory: Option<Memory>,
    /// How many of them are done.
    done: u64,
    /// How many are in the request on which the device works. `None` if there is none now.
    sent: Option<u64>,
    /// Tells which command is older. It would take centuries to reach the highest number.
    age: u64,
}

/// A virtio disk.
#[derive(Debug)]
pub struct Virtio<H: Hardware, C = SystemCalls> {
    /// The device.
    hardware: H,
    /// Gives RAM for the device.
    root: Root<C>,
    /// Where the registers are, once the driver has found them.
    layout: Option<Layout>,
    /// Those that are mapped.
    registers: Registers<H::Page>,
    /// The queue. It exists once the driver has got the RAM for it.
    queue: Option<Queue>,
    /// What the disk allows, if it is ready.
    limits: Option<Limits>,
    /// The commands of the server, by their tags.
    commands: [Option<Command>; TAGS],
    /// How many commands there have been.
    count: u64,
}

impl<H: Hardware, C: RootCalls> Virtio<H, C> {
    /// Does nothing with the device yet.
    pub fn new(root: Root<C>, hardware: H) -> Self {
        Self {
            hardware,
            root,
            layout: None,
            registers: Registers::new(),
            queue: None,
            limits: None,
            commands: [None; TAGS],
            count: 0,
        }
    }

    /// Returns the queue, which exists once the disk has been ready.
    fn queue(&mut self) -> Result<&mut Queue, Trouble> {
        self.queue.as_mut().ok_or(Trouble::NoQueue)
    }

    /// Sends what the queue has room for, the oldest first. If one does not fit, all younger ones
    /// wait too. Otherwise small requests could keep a large one back for ever.
    fn send(&mut self) -> Result<(), Trouble> {
        let limits = self.limits.ok_or(Trouble::NoQueue)?;
        let mut has_sent = false;
        loop {
            let commands = self.commands.iter_mut().enumerate();
            let waiting = commands.filter_map(|(tag, command)| {
                let command = command.as_mut()?;
                command.sent.is_none().then_some((tag, command))
            });
            let Some((tag, command)) = waiting.min_by_key(|(_, command)| command.age) else {
                break;
            };
            let blocks = limits.most.min(command.count - command.done);
            let request = Request {
                kind: command.kind,
                // The disk has a block with this number, and so 8 times as many sectors.
                sector: (command.first + command.done) * SECTORS,
                memory: command
                    .memory
                    .map(|memory| (memory, command.done * BLOCK_SIZE)),
                size: u32::try_from(blocks * BLOCK_SIZE).map_err(|_| Trouble::Nonsense)?,
                step: limits.step,
            };
            let queue = self.queue.as_mut().ok_or(Trouble::NoQueue)?;
            if !queue.send(tag, request)? {
                break;
            }
            command.sent = Some(blocks);
            has_sent = true;
        }
        if has_sent {
            // The number of the queue.
            self.registers.write(limits.notify, Width::Two, 0);
        }
        Ok(())
    }

    /// Finds the registers, and maps the common structure. Returns its address.
    fn find_registers(&mut self) -> Result<(Layout, u64), Trouble> {
        let layout = match self.layout {
            Some(layout) => layout,
            None => Layout::find(&mut self.hardware)?,
        };
        let common = layout.common.ok_or(Trouble::NoRegisters)?.address;
        self.registers
            .open(&mut self.hardware, common, COMMON_SIZE)?;
        self.layout = Some(layout);
        Ok((layout, common))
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
        self.limits = Some(Limits {
            step,
            most: most.min(MAX_BLOCKS),
            notify,
        });
        Ok(Facts {
            blocks: sectors / SECTORS,
            is_writable: features & READ_ONLY == 0,
            has_cache: features & FLUSH != 0,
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
            self.queue = Some(Queue::new(&self.root)?);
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

impl<H: Hardware, C: RootCalls> Driver for Virtio<H, C> {
    type Trouble = Trouble;

    fn begin_reset(&mut self) -> Result<(), Trouble> {
        let (_, common) = self.find_registers()?;
        self.set_status(common, 0);
        self.limits = None;
        self.commands = [None; TAGS];
        Ok(())
    }

    fn is_reset(&mut self) -> bool {
        self.status() == 0
    }

    fn get_ready(&mut self, _wait: &mut impl Wait) -> Result<Facts, NotReady<Trouble>> {
        let (layout, common) = self.find_registers()?;
        let result = self.set_up(&layout, common).inspect_err(|_| {
            // A driver may set bits, but clear none.
            self.set_status(common, self.status() | GIVEN_UP);
        });
        Ok(result?)
    }

    fn begin(&mut self, tag: Tag, order: Order) -> Result<(), Trouble> {
        let (kind, first, count, memory) = match order {
            Order::Read {
                first,
                count,
                memory,
            } => (Kind::Read, first, count, Some(memory)),
            Order::Write {
                first,
                count,
                memory,
            } => (Kind::Write, first, count, Some(memory)),
            Order::Flush => (Kind::Flush, 0, 0, None),
        };
        self.count += 1;
        let command = self.commands.get_mut(tag).ok_or(Trouble::Nonsense)?;
        *command = Some(Command {
            kind,
            first,
            count,
            memory,
            done: 0,
            sent: None,
            age: self.count,
        });
        self.send()
    }

    fn next_ended(&mut self) -> Result<Option<Ended<Trouble>>, Trouble> {
        while let Some((tag, has_worked)) = self.queue()?.next_finished()? {
            let place = self.commands.get_mut(tag).ok_or(Trouble::Nonsense)?;
            let command = place.as_mut().ok_or(Trouble::Nonsense)?;
            command.done += command.sent.take().ok_or(Trouble::Nonsense)?;
            let has_ended = !has_worked || command.done == command.count;
            if has_ended {
                *place = None;
            }
            // There is room for others now, or for the rest of this one.
            self.send()?;
            if has_ended {
                let result = has_worked.then_some(()).ok_or(Trouble::Error);
                return Ok(Some((tag, result)));
            }
        }
        Ok(None)
    }

    fn check(&mut self) -> Result<(), Trouble> {
        let status = self.status();
        if status & NEEDS_RESET != 0 || status & READY == 0 {
            Err(Trouble::Stopped)
        } else {
            Ok(())
        }
    }

    fn report(&mut self, trouble: Trouble) {
        self.hardware.report(trouble);
    }
}
