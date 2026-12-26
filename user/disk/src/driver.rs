//! The driver for a virtio disk, in the modern form of virtio (version 1).
//!
//! It gets the device ready with the crate [`virtio`], as section 5.2.5 of the specification says, and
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
use virtio::{ACCESS_PLATFORM, Device, Kind, Notify, VERSION_1};

use crate::hardware::Hardware;
use crate::queue::{self, MOST_DESCRIPTORS, OTHER_DESCRIPTORS, PIECE_SIZE, Queue, Request};
use crate::trouble::Trouble;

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

/// What this driver is for. The first 8 bytes of the settings are the size.
const KIND: Kind = Kind {
    models: [0x1042, 0x1001],
    smallest: 8,
};

/// How many bytes a sector has, whatever else the disk says.
const SECTOR_SIZE: u32 = 512;

/// How many sectors a block has.
const SECTORS: u64 = 8;

/// What the driver needs to know to send requests to a disk that is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Limits {
    /// How many bytes a descriptor may name, a power of 2.
    step: u32,
    /// The most blocks in one request to the device, 1 to 16.
    most: u64,
    /// Tells the device that there is a new request.
    notify: Notify,
}

/// A command of the server that has not ended.
#[derive(Clone, Copy, Debug)]
struct Command {
    /// What to do.
    kind: queue::Kind,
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
    device: Device<H>,
    /// Gives RAM for the device.
    root: Root<C>,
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
            device: Device::new(hardware, KIND),
            root,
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
            self.device.notify(limits.notify);
        }
        Ok(())
    }

    /// Gets a device ready that has finished its reset.
    fn set_up(&mut self) -> Result<Facts, Trouble> {
        // The part that the driver can use: the size, and the two limits.
        let (offered, own_size) = self.device.greet(COUNT_LIMIT + 4)?;
        let mut wanted = VERSION_1 | READ_ONLY | FLUSH | ACCESS_PLATFORM;
        // Without the register for it, a limit cannot be read.
        if own_size >= SIZE_LIMIT + 4 {
            wanted |= HAS_SIZE_LIMIT;
        }
        if own_size >= COUNT_LIMIT + 4 {
            wanted |= HAS_COUNT_LIMIT;
        }
        let features = offered & wanted;
        self.device.agree(features)?;
        self.device.switch_on()?;
        let (sectors, step, count) = self.read_limits(features)?;
        let (size, notify) = self.set_up_queue()?;

        let count = count.min(u32::from(size - OTHER_DESCRIPTORS));
        let most = u64::from(step) * u64::from(count) / BLOCK_SIZE;
        if most == 0 {
            return Err(Trouble::NoQueue);
        }
        self.device.begin()?;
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

    /// Sets up the first queue. Returns how many descriptors it has: a power of 2, and at least 4.
    fn set_up_queue(&mut self) -> Result<(u16, Notify), Trouble> {
        let size = MOST_DESCRIPTORS.min(self.device.queue_size(0)?);
        if size < 4 {
            return Err(Trouble::NoQueue);
        }
        if self.queue.is_none() {
            self.queue = Some(Queue::new(&self.root)?);
        }
        let queue = self.queue()?;
        queue.clear(size)?;
        let addresses = queue.addresses();
        Ok((size, self.device.add_queue(0, size, addresses)?))
    }

    /// Reads the settings of the disk: how many sectors it has, how many bytes a descriptor may
    /// name, and how many descriptors with blocks a request may have.
    fn read_limits(&self, features: u64) -> Result<(u64, u32, u32), Trouble> {
        let (sectors, size, count) = self.device.read_steady(|device| {
            let read = |place| device.read_own(place, Width::Four);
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
            (sectors, size, count)
        })?;
        if size < SECTOR_SIZE {
            return Err(Trouble::NoQueue);
        }
        // A power of 2, so that no descriptor reaches over the end of a piece of memory.
        let step = size.checked_ilog2().map_or(0, |bits| 1 << bits);
        let largest = u32::try_from(PIECE_SIZE).unwrap_or(SECTOR_SIZE);
        Ok((sectors, largest.min(step), count))
    }
}

impl<H: Hardware, C: RootCalls> Driver for Virtio<H, C> {
    type Trouble = Trouble;

    fn begin_reset(&mut self) -> Result<(), Trouble> {
        self.device.begin_reset()?;
        self.limits = None;
        self.commands = [None; TAGS];
        Ok(())
    }

    fn is_reset(&mut self) -> bool {
        self.device.is_reset()
    }

    fn get_ready(&mut self, _wait: &mut impl Wait) -> Result<Facts, NotReady<Trouble>> {
        let result = self.set_up().inspect_err(|_| self.device.give_up());
        Ok(result?)
    }

    fn begin(&mut self, tag: Tag, order: Order) -> Result<(), Trouble> {
        let (kind, first, count, memory) = match order {
            Order::Read {
                first,
                count,
                memory,
            } => (queue::Kind::Read, first, count, Some(memory)),
            Order::Write {
                first,
                count,
                memory,
            } => (queue::Kind::Write, first, count, Some(memory)),
            Order::Flush => (queue::Kind::Flush, 0, 0, None),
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
        let is_working = self.device.is_working();
        is_working.then_some(()).ok_or(Trouble::Stopped)
    }

    fn report(&mut self, trouble: Trouble) {
        self.device.hardware().report(trouble);
    }
}
