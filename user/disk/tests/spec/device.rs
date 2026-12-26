//! A virtio disk on paper, written from the specification "Virtual I/O Device (VIRTIO) Version
//! 1.2". The numbers in brackets are its sections.
//!
//! It fails the test as soon as the driver does what a driver must not do. In turn, it can break
//! every rule for devices itself: see [`Fault`] and the public fields of [`Device`].

use std::cell::Cell;
use std::collections::VecDeque;

use protocol::pci::Width;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

use super::layout::Layout;

/// How many bytes a sector has, in which the device counts.
pub const SECTOR: usize = 512;
/// A time that never comes.
pub const NEVER: u64 = u64::MAX;

/// The disk is read-only.
pub const READ_ONLY: u64 = 1 << 5;
/// The disk has a cache that it stores only when told.
pub const FLUSH: u64 = 1 << 9;
/// A segment has a largest size.
pub const SIZE_MAX: u64 = 1 << 1;
/// A request has a largest number of segments.
pub const SEG_MAX: u64 = 1 << 2;
/// The rules since version 1 count.
pub const VERSION_1: u64 = 1 << 32;
/// Something translates the addresses of the device.
pub const TRANSLATED: u64 = 1 << 33;
/// Those that this disk on paper understands: the ones above, and three with advice about sizes.
const UNDERSTOOD: u64 =
    READ_ONLY | FLUSH | SIZE_MAX | SEG_MAX | VERSION_1 | TRANSLATED | 1 << 4 | 1 << 6 | 1 << 10;

// The bits of the status (2.1).
const NOTICED: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
const NEEDS_RESET: u8 = 64;
const FAILED: u8 = 128;

/// No interrupt for an event (4.1.5.1.2).
const NO_VECTOR: u16 = 0xffff;

/// What goes wrong with one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Nothing.
    None,
    /// The device takes so many nanoseconds, or [`NEVER`] answers.
    Takes(u64),
    /// It answers with this status after half of the work.
    Status(u8),
    /// It says twice that it has finished.
    Twice,
    /// It says so again after so many nanoseconds.
    Again(u64),
    /// It names another request.
    Number(u32),
    /// It says that it has written so many bytes more than in truth, or fewer.
    Length(i64),
    /// It fills only half of the buffer, says so in the length, and claims success.
    Half,
    /// It counts so many finished requests more, without saying which.
    Jump(u16),
    /// It finishes without an interrupt.
    Quiet,
    /// It says that it needs a reset, and finishes nothing.
    Breaks,
    /// It resets itself, and knows of no driver any more.
    Forgets,
    /// It is not there any more.
    Vanishes,
}

/// What the driver has asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Read,
    Write,
    Flush,
}

/// One piece of a request in RAM.
#[derive(Clone, Copy, Debug)]
struct Piece {
    /// Where it is.
    bytes: &'static [Cell<u8>],
    /// Whether the device writes it.
    is_for_writing: bool,
}

/// A request that the device works on.
#[derive(Debug)]
struct Flight {
    /// When it is finished.
    due: u64,
    /// The number of its first descriptor.
    head: u16,
    kind: Kind,
    /// The first sector.
    sector: usize,
    /// All bytes that the device reads, one after another.
    readable: Vec<&'static Cell<u8>>,
    /// All bytes that it writes.
    writable: Vec<&'static Cell<u8>>,
    /// What was in `readable` at the start. The driver must not change it.
    copy: Vec<u8>,
    fault: Fault,
}

/// The queue for requests.
#[derive(Clone, Copy, Debug)]
struct Queue {
    size: u16,
    vector: u16,
    is_on: bool,
    /// The table of descriptors, the ring of the driver, and that of the device.
    places: [u64; 3],
    /// How many requests the device has seen.
    seen: u16,
    /// How many it has finished.
    finished: u16,
}

/// What an access to a register leads to outside of the device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effect {
    /// The device sends this message: where it writes what.
    pub message: Option<(u64, u32)>,
}

/// The disk.
#[derive(Debug)]
pub struct Device {
    pub layout: Layout,
    /// What the features are that it offers.
    pub offered: u64,
    /// How many sectors it has.
    pub capacity: u64,
    /// The largest segment, and the largest number of segments.
    pub limits: (u32, u32),
    /// The largest size of its queue. 0 if there is none.
    pub queue_max: u16,
    /// How many queues it says to have.
    pub queue_count: u16,
    /// Whether it refuses all features.
    pub refuses_features: bool,
    /// Whether it refuses to connect an interrupt.
    pub refuses_vector: bool,
    /// How long a reset takes.
    pub reset_time: u64,
    /// How long a request takes if nothing goes wrong.
    pub time: u64,
    /// How often the settings of the disk change while the driver reads them, and to which
    /// number of sectors the last time.
    pub changes: (u32, u64),
    /// What happens to the next requests.
    pub faults: VecDeque<Fault>,
    /// Whether `pci` has switched it on.
    pub is_on: bool,
    /// Whether it has vanished.
    pub is_gone: bool,

    /// What everybody reads from it.
    pub contents: Vec<u8>,
    /// What is there after a power cut.
    pub stored: Vec<u8>,
    /// Whether a reset empties the cache. No specification says that it does not.
    pub loses_cache: bool,
    /// Every request that has arrived: its kind, its first sector, and how many there are.
    pub requests: Vec<(Kind, usize, usize)>,
    /// How often the driver has touched any register.
    pub accesses: usize,
    /// How often it has written to one that is not the status.
    pub other_writes: usize,
    /// How often it has asked for a reset.
    pub resets: usize,
    /// The features that the driver has accepted.
    pub accepted: u64,
    /// Whether the driver has given up since the start.
    pub has_given_up: bool,

    status: u8,
    /// Whether the device has reset itself, and the driver has not reset it since.
    has_forgotten: bool,
    /// When the reset ends.
    reset_until: Option<u64>,
    /// Whether the driver has read 0 from the status since the last reset.
    has_seen_reset: bool,
    /// Whether it has read the status since it has set `FEATURES_OK`.
    has_checked: bool,
    /// Whether it has read back the number of the message for the queue.
    has_checked_vector: bool,
    selects: [u32; 2],
    queue_select: u16,
    generation: u8,
    config_vector: u16,
    queue: Queue,
    flights: Vec<Flight>,
    /// Whether it has ever said twice that a request is finished, or will do so.
    has_echoed: bool,
    /// When it says once more that a request is finished.
    echoes: Vec<(u64, u16)>,
    /// The table with the messages.
    table: Vec<[u32; 4]>,
}

const NEW_QUEUE: Queue = Queue {
    size: 0,
    vector: NO_VECTOR,
    is_on: false,
    places: [0; 3],
    seen: 0,
    finished: 0,
};

/// Finds RAM of the driver.
///
/// # Panics
/// If the device would touch memory that the driver has not got for it.
fn ram(root: &StandIn<RootStandIn>, address: u64, size: usize) -> &'static [Cell<u8>] {
    let bytes = root.server().device_pages(address);
    let bytes = bytes.and_then(|bytes| bytes.get(..size));
    bytes.unwrap_or_else(|| panic!("the device would touch {size} bytes at {address:#x}"))
}

/// Reads a number from RAM.
fn number(bytes: &[Cell<u8>]) -> u64 {
    let bytes = bytes.iter().rev();
    bytes.fold(0, |value, byte| value << 8 | u64::from(byte.get()))
}

/// Writes bytes to RAM.
fn put(bytes: &[Cell<u8>], new: &[u8]) {
    assert_eq!(bytes.len(), new.len());
    for (byte, new) in bytes.iter().zip(new) {
        byte.set(*new);
    }
}

impl Device {
    /// A disk with so many blocks of 4,096 bytes, each full of its own pattern.
    pub fn new(blocks: usize) -> Self {
        let contents: Vec<u8> = (0..blocks * 4_096)
            .map(|place| u8::try_from((place / 4_096 * 31 + place % 251) % 256).unwrap())
            .collect();
        Self {
            layout: Layout::default(),
            offered: VERSION_1 | FLUSH,
            capacity: u64::try_from(blocks * 8).unwrap(),
            limits: (0, 0),
            queue_max: 256,
            queue_count: 1,
            refuses_features: false,
            refuses_vector: false,
            reset_time: 0,
            time: 100_000,
            changes: (0, 0),
            faults: VecDeque::new(),
            is_on: false,
            is_gone: false,
            stored: contents.clone(),
            loses_cache: false,
            contents,
            requests: Vec::new(),
            accesses: 0,
            other_writes: 0,
            resets: 0,
            accepted: 0,
            has_given_up: false,
            status: 0,
            has_forgotten: false,
            reset_until: None,
            has_seen_reset: false,
            has_checked: false,
            has_checked_vector: false,
            selects: [0; 2],
            queue_select: 0,
            generation: 0,
            config_vector: NO_VECTOR,
            queue: NEW_QUEUE,
            flights: Vec::new(),
            has_echoed: false,
            echoes: Vec::new(),
            // It is full of nonsense at first, and all messages are held back.
            table: vec![[0xdead_0000, 0xdead, 0xdead, 1]; 0x800],
        }
    }

    /// Forgets all that takes much memory, at the end of a test.
    pub fn give_memory_back(&mut self) {
        self.contents = Vec::new();
        self.stored = Vec::new();
        self.requests = Vec::new();
        self.flights = Vec::new();
        self.table = Vec::new();
    }

    /// Leaves the disk in use, as a driver that has crashed does.
    pub fn leave_in_use(&mut self) {
        self.status = NOTICED | DRIVER | FEATURES_OK | DRIVER_OK;
    }

    /// Returns whether the driver has got it ready.
    pub const fn is_ready(&self) -> bool {
        self.status == NOTICED | DRIVER | FEATURES_OK | DRIVER_OK
    }

    /// Returns when it does something by itself.
    pub fn next(&self) -> Option<u64> {
        let flights = self.flights.iter().map(|flight| flight.due);
        let echoes = self.echoes.iter().map(|echo| echo.0);
        let all = flights.chain(echoes).chain(self.reset_until);
        all.filter(|due| *due != NEVER).min()
    }

    /// Forgets everything about the driver.
    fn forget(&mut self) {
        if self.loses_cache {
            self.contents.clone_from(&self.stored);
        }
        self.status = 0;
        self.reset_until = None;
        self.selects = [0; 2];
        self.queue_select = 0;
        self.accepted = 0;
        self.config_vector = NO_VECTOR;
        self.queue = NEW_QUEUE;
        self.queue.size = self.queue_max;
        self.flights.clear();
        self.echoes.clear();
    }

    /// Does what is due at this time.
    pub fn pass(&mut self, now: u64, root: &StandIn<RootStandIn>) -> Effect {
        let mut effect = Effect::default();
        if self.is_gone {
            self.forget();
            return effect;
        }
        // What has begun before a reset is over can still write to RAM.
        while let Some(index) = self.flights.iter().position(|flight| flight.due <= now) {
            let flight = self.flights.remove(index);
            effect.message = self.finish(flight, now, root).message.or(effect.message);
            if self.is_gone {
                return effect;
            }
        }
        while let Some(index) = self.echoes.iter().position(|echo| echo.0 <= now) {
            let (_, head) = self.echoes.remove(index);
            self.say_finished(head.into(), 1, root);
            effect.message = self.message(self.queue.vector).or(effect.message);
        }
        if self.reset_until.is_some_and(|end| end <= now) {
            self.forget();
        }
        effect
    }

    /// Lets the disk break, forget everything or vanish while it has nothing to do. The driver
    /// hears nothing of it.
    pub fn go_wrong(&mut self, fault: Fault) {
        match fault {
            Fault::Breaks => self.status |= NEEDS_RESET,
            Fault::Forgets => {
                self.forget();
                self.has_forgotten = true;
            }
            Fault::Vanishes => self.is_gone = true,
            other => panic!("{other:?} needs a request"),
        }
    }

    /// Returns the message for an event, if there is one.
    fn message(&self, vector: u16) -> Option<(u64, u32)> {
        if vector == NO_VECTOR {
            return None;
        }
        assert!(self.is_on, "a message from a device that is off");
        let [low, high, value, control] = self.table[usize::from(vector)];
        (control & 1 == 0).then_some((u64::from(high) << 32 | u64::from(low), value))
    }

    /// Puts an entry into the ring of the device.
    fn say_finished(&mut self, head: u32, length: u32, root: &StandIn<RootStandIn>) {
        let queue = &mut self.queue;
        let size = usize::from(queue.size);
        let ring = ram(root, queue.places[2], 6 + 8 * size);
        let place = 4 + 8 * usize::from(queue.finished % queue.size);
        put(&ring[place..place + 4], &head.to_le_bytes());
        put(&ring[place + 4..place + 8], &length.to_le_bytes());
        queue.finished = queue.finished.wrapping_add(1);
        put(&ring[2..4], &queue.finished.to_le_bytes());
    }

    /// Finishes a request, in the right or in a wrong way.
    fn finish(&mut self, flight: Flight, now: u64, root: &StandIn<RootStandIn>) -> Effect {
        let Flight {
            head,
            kind,
            sector,
            readable,
            writable,
            copy,
            fault,
            ..
        } = flight;
        let unchanged = readable
            .iter()
            .zip(&copy)
            .all(|(byte, old)| byte.get() == *old);
        assert!(
            unchanged,
            "the driver has changed what the device still reads"
        );
        match fault {
            Fault::Breaks => {
                self.status |= NEEDS_RESET;
                let message = self.message(self.config_vector);
                return Effect { message };
            }
            Fault::Forgets => {
                self.forget();
                self.has_forgotten = true;
                return Effect::default();
            }
            Fault::Vanishes => {
                self.is_gone = true;
                self.forget();
                return Effect::default();
            }
            _ => {}
        }
        // The last byte is for the status.
        let (last, data) = writable.split_last().unwrap();
        let status = match fault {
            Fault::Status(status) => status,
            _ => 0,
        };
        let is_partial = matches!(fault, Fault::Status(_) | Fault::Half);
        let start = sector * SECTOR;
        match kind {
            Kind::Read => {
                let count = if is_partial {
                    data.len() / 2
                } else {
                    data.len()
                };
                for (byte, new) in data[..count].iter().zip(&self.contents[start..]) {
                    byte.set(*new);
                }
            }
            Kind::Write => {
                let bytes = &copy[16..];
                let count = if status != 0 {
                    bytes.len() / 2
                } else {
                    bytes.len()
                };
                self.contents[start..start + count].copy_from_slice(&bytes[..count]);
                if self.accepted & FLUSH == 0 {
                    self.stored[start..start + count].copy_from_slice(&bytes[..count]);
                }
            }
            Kind::Flush if status == 0 => self.stored.clone_from(&self.contents),
            Kind::Flush => {}
        }
        last.set(status);
        let length = i64::try_from(writable.len()).unwrap();
        let length = match fault {
            Fault::Length(more) => length + more,
            Fault::Half => length / 2,
            _ => length,
        };
        let length = u32::try_from(length.max(0)).unwrap();
        let named = match fault {
            // Whichever number the driver has chosen, this is another one.
            Fault::Number(other) if other == u32::from(head) => other + 1,
            Fault::Number(other) => other,
            _ => head.into(),
        };
        self.say_finished(named, length, root);
        match fault {
            Fault::Twice => self.say_finished(named, length, root),
            Fault::Again(later) => {
                self.has_echoed = true;
                self.echoes.push((now + later, head));
            }
            Fault::Jump(count) => {
                self.queue.finished = self.queue.finished.wrapping_add(count);
                let size = usize::from(self.queue.size);
                let ring = ram(root, self.queue.places[2], 6 + 8 * size);
                put(&ring[2..4], &self.queue.finished.to_le_bytes());
            }
            _ => {}
        }
        let ring = ram(root, self.queue.places[1], 4);
        let wants_no_message = number(&ring[..2]) == 1;
        let message = if wants_no_message || fault == Fault::Quiet {
            None
        } else {
            self.message(self.queue.vector)
        };
        Effect { message }
    }

    /// Looks for new requests, after the driver has told it to.
    fn look(&mut self, now: u64, root: &StandIn<RootStandIn>) {
        let size = usize::from(self.queue.size);
        let ring = ram(root, self.queue.places[1], 6 + 2 * size);
        let flags = number(&ring[..2]);
        assert!(flags <= 1, "the flags of the ring are {flags} (2.7.7.1)");
        let count = u16::try_from(number(&ring[2..4])).unwrap();
        assert!(
            count.wrapping_sub(self.queue.seen) <= self.queue.size,
            "more requests than the queue has places"
        );
        while self.queue.seen != count {
            let place = 4 + 2 * usize::from(self.queue.seen % self.queue.size);
            let head = u16::try_from(number(&ring[place..place + 2])).unwrap();
            self.queue.seen = self.queue.seen.wrapping_add(1);
            self.take(head, now, root);
        }
    }

    /// Follows the descriptors of a request (2.7.5).
    fn pieces(&self, head: u16, root: &StandIn<RootStandIn>) -> Vec<Piece> {
        let size = usize::from(self.queue.size);
        let table = ram(root, self.queue.places[0], 16 * size);
        let mut pieces: Vec<Piece> = Vec::new();
        let mut next = usize::from(head);
        loop {
            assert!(next < size, "descriptor {next} does not exist");
            assert!(pieces.len() < size, "the list of descriptors is too long");
            let entry = &table[16 * next..16 * next + 16];
            let length = usize::try_from(number(&entry[8..12])).unwrap();
            assert!(length > 0, "an empty piece");
            let flags = number(&entry[12..14]);
            assert_eq!(flags & !3, 0, "flags that nobody has agreed on");
            let is_for_writing = flags & 2 != 0;
            let was_for_writing = pieces.last().is_some_and(|piece| piece.is_for_writing);
            assert!(
                is_for_writing || !was_for_writing,
                "a piece to read behind one to write (2.7.4.2)"
            );
            if self.accepted & SIZE_MAX != 0 {
                let most = usize::try_from(self.limits.0).unwrap();
                assert!(length <= most, "a piece of {length} bytes");
            }
            let bytes = ram(root, number(&entry[..8]), length);
            pieces.push(Piece {
                bytes,
                is_for_writing,
            });
            if flags & 1 == 0 {
                return pieces;
            }
            next = usize::try_from(number(&entry[14..16])).unwrap();
        }
    }

    /// Takes a request (5.2.6).
    fn take(&mut self, head: u16, now: u64, root: &StandIn<RootStandIn>) {
        let pieces = self.pieces(head, root);
        let all = |is_for_writing| -> Vec<&'static Cell<u8>> {
            let pieces = pieces.iter();
            let pieces = pieces.filter(|piece| piece.is_for_writing == is_for_writing);
            pieces.flat_map(|piece| piece.bytes).collect()
        };
        let (readable, writable) = (all(false), all(true));
        let copy: Vec<u8> = readable.iter().map(|byte| byte.get()).collect();
        assert!(copy.len() >= 16, "a request without its first 16 bytes");
        assert!(!writable.is_empty(), "there is no place for the status");
        let word = |place: usize| u32::from_le_bytes(copy[place..place + 4].try_into().unwrap());
        let sector = u64::from_le_bytes(copy[8..16].try_into().unwrap());
        let (kind, size) = match word(0) {
            0 => {
                assert_eq!(copy.len(), 16, "a read with bytes to write");
                (Kind::Read, writable.len() - 1)
            }
            1 => {
                assert_eq!(writable.len(), 1, "a write with bytes to read");
                assert_eq!(self.offered & READ_ONLY, 0, "the disk is read-only");
                (Kind::Write, copy.len() - 16)
            }
            4 => {
                assert_ne!(self.accepted & FLUSH, 0, "nobody has agreed on this");
                assert_eq!((sector, copy.len(), writable.len()), (0, 16, 1));
                (Kind::Flush, 0)
            }
            other => panic!("request {other} is not needed here"),
        };
        assert!(size.is_multiple_of(SECTOR), "{size} bytes (5.2.6.1)");
        assert_eq!(size == 0, kind == Kind::Flush);
        let count = size / SECTOR;
        // The rest behind the last whole block is not used.
        let end = sector.checked_add(u64::try_from(count).unwrap());
        let is_there = end.is_some_and(|end| end <= self.capacity / 8 * 8);
        assert!(is_there, "sectors {sector} and {count} more do not exist");
        if self.accepted & SEG_MAX != 0 {
            let most = usize::try_from(self.limits.1).unwrap();
            assert!(pieces.len() <= most + 2, "{} pieces", pieces.len());
        }
        let sector = usize::try_from(sector).unwrap();
        self.requests.push((kind, sector, count));
        // It may write there from now on, in any order. So the status says nothing yet. Together
        // with a second message about an older request, that would look like a true answer, and
        // no driver could tell. So the disk does not do both at once.
        if let Some((status, data)) = writable.split_last() {
            data.iter().for_each(|byte| byte.set(0xee));
            if !self.has_echoed {
                status.set(0);
            }
        }
        let fault = self.faults.pop_front().unwrap_or(Fault::None);
        let due = match fault {
            Fault::Takes(NEVER) => NEVER,
            Fault::Takes(time) => now + time,
            _ => now + self.time,
        };
        self.flights.push(Flight {
            due,
            head,
            kind,
            sector,
            readable,
            writable,
            copy,
            fault,
        });
    }

    /// Finds the structure that a register belongs to: its kind, and the place there.
    fn find(&self, address: u64) -> Option<(char, u32)> {
        let layout = &self.layout;
        let table = (
            layout.table.0,
            layout.table.1,
            16 * u32::from(layout.messages),
        );
        let parts = [
            ('c', layout.common),
            ('n', layout.notify),
            ('r', layout.reason),
            ('o', layout.own),
            ('t', table),
        ];
        parts.into_iter().find_map(|(kind, (bar, start, length))| {
            let start = layout.address(bar, start)?;
            let place = u32::try_from(address.checked_sub(start)?).ok()?;
            (place < length).then_some((kind, place))
        })
    }

    /// Reads a register.
    pub fn read(&mut self, address: u64, width: Width) -> u32 {
        self.accesses += 1;
        if self.is_gone {
            return u32::MAX >> (32 - 8 * u32::from(width.bytes()));
        }
        let found = self.find(address);
        let Some((kind, place)) = found else {
            panic!("no structure has a register at {address:#x}");
        };
        match kind {
            'c' => self.read_common(place, width),
            'o' => self.read_own(place, width),
            't' => {
                assert_eq!(width, Width::Four);
                let place = usize::try_from(place).unwrap();
                self.table[place / 16][place % 16 / 4]
            }
            'r' => 0,
            _ => panic!("nobody reads here"),
        }
    }

    /// Reads one of the common registers, with exactly its width (4.1.3.1).
    fn read_common(&mut self, place: u32, width: Width) -> u32 {
        let is_first = self.queue_select == 0;
        let queue = self.queue;
        let half = |number: u16| u32::from(number);
        match (place, width.bytes()) {
            (0, 4) => self.selects[0],
            (4, 4) => match self.selects[0] {
                0 => u32::try_from(self.offered & 0xffff_ffff).unwrap(),
                1 => u32::try_from(self.offered >> 32).unwrap(),
                _ => 0,
            },
            (8, 4) => self.selects[1],
            (12, 4) => match self.selects[1] {
                0 => u32::try_from(self.accepted & 0xffff_ffff).unwrap(),
                1 => u32::try_from(self.accepted >> 32).unwrap(),
                _ => 0,
            },
            (16, 2) => half(self.config_vector),
            (18, 2) => half(self.queue_count),
            (20, 1) => {
                self.has_checked |= self.status & FEATURES_OK != 0;
                self.has_seen_reset |= self.status == 0;
                self.status.into()
            }
            (21, 1) => self.generation.into(),
            (22, 2) => half(self.queue_select),
            (24, 2) => half(if is_first { queue.size } else { 0 }),
            (26, 2) => {
                self.has_checked_vector = true;
                half(queue.vector)
            }
            (28, 2) => half(u16::from(queue.is_on)),
            (30, 2) => half(self.layout.notify_off),
            (32..56, 4) => {
                let address = queue.places[usize::try_from((place - 32) / 8).unwrap()];
                let shift = if place % 8 == 4 { 32 } else { 0 };
                u32::try_from(address >> shift & 0xffff_ffff).unwrap()
            }
            other => panic!("{other:?} is no common register and its width"),
        }
    }

    /// Reads a register of the disk (5.2.4).
    fn read_own(&mut self, place: u32, width: Width) -> u32 {
        assert_ne!(self.status & DRIVER, 0, "too early (3.1.1)");
        let needs = |feature: u64| {
            assert_ne!(self.offered & feature, 0, "{place} does not exist (2.5.1)");
        };
        let value = match (place, width.bytes()) {
            (0, 4) => u32::try_from(self.capacity & 0xffff_ffff).unwrap(),
            (4, 4) => u32::try_from(self.capacity >> 32).unwrap(),
            (8, 4) => {
                needs(SIZE_MAX);
                self.limits.0
            }
            (12, 4) => {
                needs(SEG_MAX);
                self.limits.1
            }
            other => panic!("nobody needs {other:?} of the disk"),
        };
        // Everything can change between two reads.
        if self.changes.0 > 0 {
            self.changes.0 -= 1;
            self.capacity = self.changes.1;
            self.generation = self.generation.wrapping_add(1);
        }
        value
    }

    /// Writes a register. Returns the message that this leads to.
    pub fn write(
        &mut self,
        address: u64,
        width: Width,
        value: u32,
        now: u64,
        root: &StandIn<RootStandIn>,
    ) {
        self.accesses += 1;
        if self.is_gone {
            return;
        }
        let Some((kind, place)) = self.find(address) else {
            panic!("no structure has a register at {address:#x}");
        };
        if (kind, place) == ('c', 20) {
            assert_eq!(width, Width::One);
            self.set_status(u8::try_from(value).unwrap(), now);
            return;
        }
        self.other_writes += 1;
        assert_eq!(self.reset_until, None, "the reset is not finished yet");
        match kind {
            'c' => self.write_common(place, width, value, root),
            'n' => {
                // All that is behind a queue lies at its place (4.1.4.4).
                let expected = u32::from(self.layout.notify_off) * self.layout.multiplier;
                assert_eq!((place, width, value), (expected, Width::Two, 0));
                if self.has_forgotten {
                    // The driver cannot know that yet, and nobody listens.
                    return;
                }
                assert_ne!(self.status & DRIVER_OK, 0, "too early (3.1.1)");
                assert_eq!(self.status & FAILED, 0, "the driver has given up");
                assert!(self.is_on, "the device cannot use RAM yet");
                if self.status & NEEDS_RESET == 0 {
                    self.look(now, root);
                }
            }
            't' => {
                assert_eq!(width, Width::Four);
                let place = usize::try_from(place).unwrap();
                self.table[place / 16][place % 16 / 4] = value;
            }
            _ => panic!("nobody writes here"),
        }
    }

    /// Writes the status (2.1 and 3.1.1).
    fn set_status(&mut self, new: u8, now: u64) {
        if new == 0 {
            self.resets += 1;
            self.has_forgotten = false;
            self.has_seen_reset = false;
            self.has_checked = false;
            self.has_checked_vector = false;
            if self.reset_until.is_none() {
                let end = now.saturating_add(self.reset_time);
                self.reset_until = Some(end);
                // Whoever reads 0 may believe that the reset is over, so it must be.
                if self.reset_time == 0 || self.status == 0 {
                    self.forget();
                }
            }
            return;
        }
        assert_eq!(self.reset_until, None, "the reset is not finished yet");
        let own = self.status & !NEEDS_RESET;
        // "The driver MUST NOT clear a device status bit" (2.1.1), also when it gives up.
        assert_eq!(new & own, own, "the driver takes bits of the status back");
        if new & FAILED != 0 {
            self.has_given_up = true;
            self.status |= FAILED;
            return;
        }
        assert_eq!(own & FAILED, 0, "after giving up, only a reset helps");
        let added = new & !self.status;
        match added {
            0 => {}
            NOTICED => {
                assert!(self.has_seen_reset, "no reset, or not waited for its end");
                assert_eq!(own, 0);
                self.status |= NOTICED;
            }
            DRIVER => {
                assert_eq!(own, NOTICED);
                self.status |= DRIVER;
            }
            FEATURES_OK => {
                assert_eq!(own, NOTICED | DRIVER);
                assert_eq!(self.accepted & !self.offered, 0, "not offered");
                assert_eq!(self.accepted & !UNDERSTOOD, 0, "not on this paper");
                let is_enough = self.accepted & VERSION_1 != 0
                    // A driver should accept this one (6.1), and a strict disk insists on it.
                    && (self.offered & !self.accepted) & TRANSLATED == 0
                    && !self.refuses_features;
                if is_enough {
                    self.status |= FEATURES_OK;
                }
            }
            DRIVER_OK => {
                assert_eq!(own, NOTICED | DRIVER | FEATURES_OK);
                assert!(self.has_checked, "the driver has not read `FEATURES_OK`");
                assert!(self.queue.is_on, "there is no queue yet");
                let has_vector = self.queue.vector != NO_VECTOR;
                assert!(!has_vector || self.has_checked_vector, "(4.1.5.1.2.2)");
                self.status |= DRIVER_OK;
            }
            _ => panic!(
                "the status goes from {:#x} to {new:#x} in one step",
                self.status
            ),
        }
    }

    /// Writes one of the other common registers.
    fn write_common(&mut self, place: u32, width: Width, value: u32, root: &StandIn<RootStandIn>) {
        let negotiates = self.status == NOTICED | DRIVER;
        let prepares = self.status == NOTICED | DRIVER | FEATURES_OK;
        let half = || u16::try_from(value).unwrap();
        match (place, width.bytes()) {
            (0, 4) => self.selects[0] = value,
            (8, 4) => self.selects[1] = value,
            (12, 4) => {
                assert!(negotiates, "features at the wrong time (3.1.1)");
                match self.selects[1] {
                    0 => self.accepted = self.accepted >> 32 << 32 | u64::from(value),
                    1 => {
                        self.accepted = self.accepted & 0xffff_ffff | u64::from(value) << 32;
                    }
                    _ => assert_eq!(value, 0),
                }
            }
            (16, 2) => {
                self.config_vector = self.vector(half());
            }
            (22, 2) => self.queue_select = half(),
            (24..56, _) => {
                assert!(prepares, "a queue at the wrong time (3.1.1)");
                assert_eq!(self.queue_select, 0, "a disk needs one queue");
                assert!(!self.queue.is_on, "the queue is in use already");
                self.write_queue(place, width, value, root);
            }
            other => panic!("nobody writes {other:?}"),
        }
    }

    /// Checks the number of a message, and returns what the register shows then.
    fn vector(&self, wanted: u16) -> u16 {
        assert!(self.is_on, "messages are not switched on yet (4.1.5.1.2)");
        let is_there = wanted == NO_VECTOR || wanted < self.layout.messages;
        assert!(is_there, "message {wanted} does not exist (4.1.5.1.2.2)");
        if self.refuses_vector {
            NO_VECTOR
        } else {
            wanted
        }
    }

    /// Writes a register of the queue.
    fn write_queue(&mut self, place: u32, width: Width, value: u32, root: &StandIn<RootStandIn>) {
        match (place, width.bytes()) {
            (24, 2) => {
                let size = u16::try_from(value).unwrap();
                assert!(size.is_power_of_two(), "{size} (4.1.4.3.2)");
                assert!(size <= self.queue_max, "a queue can only get smaller");
                self.queue.size = size;
            }
            (26, 2) => {
                self.queue.vector = self.vector(u16::try_from(value).unwrap());
                self.has_checked_vector = false;
            }
            (28, 2) => {
                assert_eq!(value, 1, "(4.1.4.3.2)");
                assert_ne!(self.queue.size, 0, "there is no such queue");
                self.check_rings(root);
                self.queue.is_on = true;
            }
            (32..56, 4) => {
                let address = &mut self.queue.places[usize::try_from((place - 32) / 8).unwrap()];
                *address = if place % 8 == 4 {
                    *address & 0xffff_ffff | u64::from(value) << 32
                } else {
                    *address >> 32 << 32 | u64::from(value)
                };
            }
            other => panic!("nobody writes {other:?}"),
        }
    }

    /// Checks the memory of the queue: where it lies, and that it is empty (2.7).
    fn check_rings(&self, root: &StandIn<RootStandIn>) {
        let size = usize::from(self.queue.size);
        let sizes = [16 * size, 6 + 2 * size, 6 + 8 * size];
        let mut ranges = Vec::new();
        for ((address, size), align) in self.queue.places.into_iter().zip(sizes).zip([16, 2, 4]) {
            assert!(address.is_multiple_of(align), "{address:#x} (2.7.1)");
            let bytes = ram(root, address, size);
            ranges.push((address, address + u64::try_from(size).unwrap()));
            if align != 16 {
                // The device begins to count at 0, so the driver must do so too.
                assert_eq!(number(&bytes[2..4]), 0, "an old number in a ring");
            }
        }
        ranges.sort_unstable();
        let is_apart = ranges.windows(2).all(|two| two[0].1 <= two[1].0);
        assert!(is_apart, "the parts of the queue overlap");
    }
}
