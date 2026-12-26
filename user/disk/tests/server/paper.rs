//! A virtio disk on paper, which can also lie. It checks everything that a driver must do.

use std::cell::Cell;
use std::collections::{BTreeSet, VecDeque};

use protocol::pci::Width;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// Features of the disk.
pub const SIZE_LIMIT: u64 = 1 << 1;
pub const COUNT_LIMIT: u64 = 1 << 2;
pub const READ_ONLY: u64 = 1 << 5;
pub const FLUSH: u64 = 1 << 9;
pub const VERSION_1: u64 = 1 << 32;
pub const ACCESS_PLATFORM: u64 = 1 << 33;
/// Features that the driver does not know, or must not use here.
pub const OTHERS: u64 = 1 << 6 | 1 << 11 | 1 << 28 | 1 << 29 | 1 << 34 | 1 << 40;

/// Bits of the status.
const HAS_DRIVER: u8 = 1 | 2;
const READY: u8 = 4;
const FEATURES_OK: u8 = 8;
const NEEDS_RESET: u8 = 64;
const GIVEN_UP: u8 = 128;

/// The message that the driver must put into the table.
pub const MESSAGE: (u64, u32) = (0xfee0_1000, 0xb1);

/// The areas with registers, and where the structures lie in them.
pub const TABLE: u64 = 0xfebd_1000;
pub const AREA: u64 = 0x8_c000_0000;
const COMMON: u64 = AREA;
const CONFIG: u64 = AREA + 0x2000;
const NOTIFY: u64 = AREA + 0x3000;

/// What the disk does with a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// It carries it out, and needs this many microseconds.
    Work(u64),
    /// It does, but does not interrupt.
    Silent,
    /// It does nothing, and reports this result.
    Result(u8),
    /// It carries it out, and says that it has written so many bytes.
    Written(u32),
    /// It carries it out, and adds this to the number of finished requests.
    Index(u16),
    /// It carries it out, and adds this to the number of its first descriptor.
    First(u32),
    /// It never finishes.
    Never,
    /// It never finishes, and interrupts all the time.
    Noise,
    /// It carries out half of it, and says that it needs a reset.
    Stop,
    /// It forgets everything, as after a reset.
    Forget,
    /// It disappears.
    Vanish,
}

/// A request that is running.
struct Running {
    kind: u32,
    /// The first byte on the disk.
    start: usize,
    /// The pieces of RAM for the blocks.
    pieces: Vec<(u64, u32)>,
    /// Where the result goes.
    result: u64,
    act: Act,
    /// When something happens.
    due: u64,
    /// What the RAM of a write holds. It must not change before the end.
    bytes: Vec<u8>,
    /// Its first descriptor.
    head: u32,
    /// All RAM that belongs to it.
    ranges: Vec<(u64, u32)>,
}

pub struct PaperDisk {
    root: &'static StandIn<RootStandIn>,
    /// The settings, as `pci` shows them.
    pub settings: Vec<u8>,
    pub features: u64,
    /// Whether it refuses all features.
    pub refuses: bool,
    pub blocks: Vec<u8>,
    /// How many sectors it says it has, if that is not the size of `blocks`.
    pub sectors: Option<u64>,
    pub size_limit: u32,
    pub count_limit: u32,
    pub queue_size: u16,
    /// The number of the register for notifying, and the distance between two.
    notify: (u16, u32),
    /// Whether it refuses its messages.
    pub refuses_messages: bool,
    /// Whether the settings of the disk change whenever somebody reads them.
    pub is_restless: bool,
    /// How long a reset takes.
    pub reset_takes: u64,
    /// What it does with the next requests. After that, it works.
    pub acts: VecDeque<Act>,
    /// The requests that it has got: kind, sector, bytes, pieces.
    pub seen: Vec<(u32, u64, u32, usize)>,
    /// How many resets have begun.
    pub resets: u32,
    /// Whether it may use RAM.
    pub is_on: bool,
    pub is_gone: bool,
    /// Whether it has forgotten everything by itself, so that the driver cannot know it.
    has_forgotten: bool,

    /// The registers.
    generation: u8,
    status: u8,
    selects: [u32; 2],
    accepted: u64,
    messages: [u16; 2],
    used_size: u16,
    addresses: [u64; 3],
    is_enabled: bool,
    table: [u32; 4],
    /// How many requests it has seen since the last reset, and how many it has finished.
    count: u16,
    finished: u16,
    running: Vec<Running>,
    /// The most requests that were running at once.
    pub most_running: usize,
    /// The addresses that an IOMMU has blocked. Without one, this would be the RAM of others.
    pub blocked: Vec<u64>,
    /// The Pages of RAM that it has ever used.
    known: BTreeSet<u64>,
    /// When the reset ends, and what the RAM must still hold then.
    reset: Option<(u64, Vec<u8>)>,
}

/// Splits 64 bits, the lower half first.
fn halves(value: u64) -> [u32; 2] {
    [0, 32].map(|shift| u32::try_from(value >> shift & 0xffff_ffff).unwrap())
}

impl PaperDisk {
    pub fn new(root: &'static StandIn<RootStandIn>, blocks: usize) -> Self {
        Self {
            root,
            settings: settings(),
            features: VERSION_1 | FLUSH | SIZE_LIMIT | COUNT_LIMIT | OTHERS,
            refuses: false,
            blocks: (0..blocks * 4_096).map(|i| (i / 512 % 251) as u8).collect(),
            sectors: None,
            size_limit: 1 << 20,
            count_limit: 126,
            queue_size: 256,
            notify: (0, 4),
            refuses_messages: false,
            is_restless: false,
            reset_takes: 0,
            acts: VecDeque::new(),
            seen: Vec::new(),
            resets: 0,
            is_on: false,
            is_gone: false,
            has_forgotten: false,
            generation: 0,
            // The firmware has used it.
            status: 0xf,
            selects: [0; 2],
            accepted: 0,
            messages: [0xffff; 2],
            used_size: 0,
            addresses: [0; 3],
            is_enabled: false,
            table: [0, 0, 0, 1],
            count: 0,
            finished: 0,
            running: Vec::new(),
            most_running: 0,
            blocked: Vec::new(),
            known: BTreeSet::new(),
            reset: None,
        }
    }

    /// Sets the number of the register for notifying, and the distance between two.
    pub fn set_notify(&mut self, number: u16, distance: u32) {
        self.notify = (number, distance);
        self.settings[0x94..0x98].copy_from_slice(&distance.to_le_bytes());
    }

    /// Whether this Page belongs to it.
    pub fn has(page: u64) -> bool {
        page == TABLE || (AREA..AREA + 0x4000).contains(&page)
    }

    /// When something happens next.
    pub fn due(&self) -> Option<u64> {
        let running = self.running.iter().map(|running| running.due);
        running
            .chain(self.reset.as_ref().map(|(due, _)| *due))
            .min()
    }

    /// How many writes are running.
    pub fn count_writes(&self) -> usize {
        let running = self.running.iter();
        running.filter(|running| running.kind == 1).count()
    }

    /// Lets happen what is due. Returns whether it interrupts.
    pub fn run(&mut self, now: u64) -> bool {
        let mut interrupts = false;
        // The one that is due first, also if it has begun later.
        while let Some(next) = (0..self.running.len())
            .filter(|index| self.running[*index].due <= now)
            .min_by_key(|index| self.running[*index].due)
        {
            interrupts |= self.finish(next, now);
        }
        if self.reset.as_ref().is_some_and(|(due, _)| *due <= now) {
            let (_, before) = self.reset.take().unwrap();
            assert!(
                before == self.ram(),
                "the driver has used the RAM before the end of the reset"
            );
            self.forget();
        }
        interrupts
    }

    fn forget(&mut self) {
        self.has_forgotten = false;
        self.status = 0;
        self.selects = [0; 2];
        self.accepted = 0;
        self.messages = [0xffff; 2];
        self.used_size = 0;
        self.addresses = [0; 3];
        self.is_enabled = false;
        self.count = 0;
        self.finished = 0;
        self.running.clear();
    }

    /// Everything that the driver has shared with it.
    fn ram(&self) -> Vec<u8> {
        let pages = self.known.iter();
        pages.flat_map(|page| self.load(*page, 4_096)).collect()
    }

    fn find(&self, address: u64, count: usize) -> &'static [Cell<u8>] {
        let bytes = self.root.server().device_pages(address);
        let bytes = bytes.and_then(|bytes| bytes.get(..count));
        bytes.expect("the driver names only RAM that is for the device")
    }

    fn load(&self, address: u64, count: usize) -> Vec<u8> {
        self.find(address, count).iter().map(Cell::get).collect()
    }

    fn load_number(&self, address: u64, count: usize) -> u64 {
        assert!(address.is_multiple_of(count as u64));
        let bytes = self.load(address, count);
        bytes
            .iter()
            .rev()
            .fold(0, |number, byte| number << 8 | u64::from(*byte))
    }

    fn store(&self, address: u64, bytes: &[u8]) {
        for (cell, byte) in self.find(address, bytes.len()).iter().zip(bytes) {
            cell.set(*byte);
        }
    }

    /// Takes all new requests out of the queue.
    fn start_all(&mut self, now: u64) {
        if self.has_forgotten {
            return;
        }
        assert!(self.is_on && self.is_enabled && self.status & READY != 0);
        let available = self.addresses[1];
        assert_eq!(self.load_number(available, 2), 0, "it wants interrupts");
        let index = u16::try_from(self.load_number(available + 2, 2)).unwrap();
        let new = index.wrapping_sub(self.count);
        assert!(new > 0 && new <= self.used_size, "{new} new requests");
        while self.count != index {
            self.start(now);
        }
    }

    /// Takes the next request out of the queue, and checks it.
    fn start(&mut self, now: u64) {
        let [descriptors, available, _] = self.addresses;
        let size = u64::from(self.used_size);
        let entry = u64::from(self.count) % size;
        let mut next = self.load_number(available + 4 + 2 * entry, 2);
        self.count = self.count.wrapping_add(1);

        let head = u32::try_from(next).unwrap();
        let mut places = Vec::new();
        let mut chain = Vec::new();
        loop {
            assert!(next < size && chain.len() < self.used_size.into());
            assert!(!places.contains(&next), "a circle");
            places.push(next);
            let place = descriptors + 16 * next;
            let address = self.load_number(place, 8);
            let length = u32::try_from(self.load_number(place + 8, 4)).unwrap();
            let flags = self.load_number(place + 12, 2);
            assert_eq!(flags & !3, 0);
            assert!(length > 0);
            if cfg!(feature = "testing") && address == 0x60_0000 {
                // As in QEMU, the disk stops then.
                self.blocked.push(address);
                self.status |= NEEDS_RESET;
                return;
            }
            // It must be RAM for the device from the first to the last byte.
            self.find(address, length.try_into().unwrap());
            chain.push((address, length, flags & 2 != 0));
            if flags & 1 == 0 {
                break;
            }
            next = self.load_number(place + 14, 2);
        }

        let (header, 16, false) = chain.remove(0) else {
            panic!("a wrong header");
        };
        let Some((result, 1, true)) = chain.pop() else {
            panic!("a wrong place for the result");
        };
        let kind = u32::try_from(self.load_number(header, 4)).unwrap();
        assert_eq!(self.load_number(header + 4, 4), 0);
        let sector = self.load_number(header + 8, 8);
        assert_ne!(self.load(result, 1), [0], "an old result");
        let bytes: u32 = chain.iter().map(|(_, length, _)| length).sum();
        self.seen.push((kind, sector, bytes, chain.len()));
        match kind {
            0 | 1 => {
                assert!(bytes > 0 && bytes.is_multiple_of(4_096));
                assert!(chain.iter().all(|(_, _, writes)| *writes == (kind == 0)));
                assert!(self.features & READ_ONLY == 0 || kind == 0);
                let count = if self.accepted & COUNT_LIMIT == 0 {
                    1
                } else {
                    self.count_limit.max(1)
                };
                assert!(chain.len() <= count.try_into().unwrap());
                if self.accepted & SIZE_LIMIT != 0 {
                    assert!(
                        chain
                            .iter()
                            .all(|(_, length, _)| *length <= self.size_limit)
                    );
                }
            }
            4 => assert!(chain.is_empty() && sector == 0 && self.accepted & FLUSH != 0),
            _ => panic!("a request of kind {kind}"),
        }
        // Nothing of it may belong to another request.
        let ranges = |header, result, places: &[u64], pieces: &[(u64, u32)]| {
            let places = places.iter().map(|place| (descriptors + 16 * place, 16));
            let all = [(header, 16), (result, 1)].into_iter().chain(places);
            all.chain(pieces.iter().copied()).collect::<Vec<_>>()
        };
        let pieces: Vec<_> = chain
            .iter()
            .map(|(address, length, _)| (*address, *length))
            .collect();
        let mine = ranges(header, result, &places, &pieces);
        for (start, length) in &mine {
            self.known.insert(start & !0xfff);
            self.known.extend(
                (*start..start + u64::from(*length))
                    .step_by(512)
                    .map(|a| a & !0xfff),
            );
            let overlaps = |(other, size): &(u64, u32)| {
                start < &(other + u64::from(*size)) && *other < start + u64::from(*length)
            };
            let others = self.running.iter().flat_map(|running| &running.ranges);
            assert!(!others.into_iter().any(overlaps), "two requests share RAM");
        }
        let start = usize::try_from(sector * 512).unwrap();
        assert!(start + usize::try_from(bytes).unwrap() <= self.blocks.len());

        let act = self.acts.pop_front().unwrap_or(Act::Work(100));
        let takes = match act {
            Act::Work(takes) => takes,
            Act::Never => u64::MAX / 2,
            _ => 100,
        };
        let bytes = if kind == 1 {
            self.gather(&pieces)
        } else {
            Vec::new()
        };
        self.running.push(Running {
            kind,
            start,
            pieces,
            result,
            act,
            due: now + takes,
            bytes,
            head,
            ranges: mine,
        });
        self.most_running = self.most_running.max(self.running.len());
    }

    /// Returns what lies in these pieces of RAM.
    fn gather(&self, pieces: &[(u64, u32)]) -> Vec<u8> {
        let pieces = pieces.iter();
        pieces
            .flat_map(|(address, length)| self.load(*address, usize::try_from(*length).unwrap()))
            .collect()
    }

    /// Does what it wants with a request. Returns whether it interrupts.
    fn finish(&mut self, number: usize, now: u64) -> bool {
        let mut running = self.running.remove(number);
        let (mut result, mut first) = (0, running.head);
        let mut index = self.finished.wrapping_add(1);
        if running.kind == 1 {
            let is_same = self.gather(&running.pieces) == running.bytes;
            assert!(is_same, "the driver has changed the RAM of a write");
        }
        let bytes: u32 = running.pieces.iter().map(|(_, length)| length).sum();
        let mut written = if running.kind == 0 { bytes + 1 } else { 1 };
        match running.act {
            Act::Work(_) | Act::Silent | Act::Never => {}
            Act::Result(other) => {
                result = other;
                // Old bytes stay where they are.
                running.pieces.clear();
            }
            Act::Written(other) => written = other,
            Act::Index(more) => index = index.wrapping_add(more),
            Act::First(other) => first = first.wrapping_add(other),
            Act::Noise => {
                running.due = now + 5_000;
                self.running.push(running);
                return true;
            }
            Act::Stop => {
                running.pieces.truncate(1);
                self.move_blocks(&running);
                self.status |= NEEDS_RESET;
                self.keep_ram();
                // It tells of this with the message for changes.
                return true;
            }
            Act::Forget => {
                self.forget();
                self.has_forgotten = true;
                return false;
            }
            Act::Vanish => {
                self.is_gone = true;
                return false;
            }
        }
        self.move_blocks(&running);
        self.store(running.result, &[result]);
        let used = self.addresses[2];
        let entry = u64::from(self.finished % self.used_size);
        self.store(used + 4 + 8 * entry, &first.to_le_bytes());
        self.store(used + 8 + 8 * entry, &written.to_le_bytes());
        self.store(used + 2, &index.to_le_bytes());
        self.finished = self.finished.wrapping_add(1);
        self.keep_ram();
        running.act != Act::Silent && self.table[3] & 1 == 0
    }

    /// Notes that it has written to RAM itself, in case a reset is running.
    fn keep_ram(&mut self) {
        if let Some((due, _)) = self.reset.take() {
            self.reset = Some((due, self.ram()));
        }
    }

    fn move_blocks(&mut self, running: &Running) {
        let mut place = running.start;
        for (address, length) in &running.pieces {
            let count = usize::try_from(*length).unwrap();
            let blocks = place..place + count;
            if running.kind == 0 {
                self.store(*address, &self.blocks[blocks]);
            } else {
                let bytes = self.load(*address, count);
                self.blocks[blocks].copy_from_slice(&bytes);
            }
            place += count;
        }
    }

    pub fn read(&mut self, address: u64, width: Width) -> u32 {
        if self.is_gone {
            return u32::MAX >> (32 - 8 * u32::from(width.bytes()));
        }
        let place = address & 0xfff;
        match (address - place, place, width) {
            (COMMON, 4, Width::Four) => {
                let half = usize::try_from(self.selects[0]).unwrap();
                halves(self.features)[half]
            }
            (COMMON, 16, Width::Two) => self.messages[0].into(),
            (COMMON, 20, Width::One) if self.reset.is_some() => 1,
            (COMMON, 20, Width::One) => self.status.into(),
            (COMMON, 21, Width::One) => self.generation.into(),
            (COMMON, 24, Width::Two) => self.queue_size.into(),
            (COMMON, 26, Width::Two) => self.messages[1].into(),
            (COMMON, 30, Width::Two) => self.notify.0.into(),
            (CONFIG, 0 | 4, Width::Four) => {
                if self.is_restless {
                    self.generation = self.generation.wrapping_add(1);
                }
                let sectors = self.blocks.len() as u64 / 512;
                halves(self.sectors.unwrap_or(sectors))[usize::from(place == 4)]
            }
            (CONFIG, 8, Width::Four) if self.accepted & SIZE_LIMIT != 0 => self.size_limit,
            (CONFIG, 12, Width::Four) if self.accepted & COUNT_LIMIT != 0 => self.count_limit,
            _ => panic!("the driver reads {width:?} at {address:#x}"),
        }
    }

    pub fn write(&mut self, address: u64, width: Width, value: u32, now: u64) {
        if self.is_gone {
            return;
        }
        let place = address & 0xfff;
        let page = address - place;
        if (page, place) == (COMMON, 20) {
            assert_eq!(width, Width::One);
            return self.set_status(u8::try_from(value).unwrap(), now);
        }
        assert!(
            self.reset.is_none(),
            "the driver does not wait for the reset"
        );
        let short = value.try_into().unwrap_or(u16::MAX);
        let message = if self.refuses_messages { 0xffff } else { short };
        let can_set_up = self.status == HAS_DRIVER | FEATURES_OK;
        match (page, place, width) {
            (COMMON, 0, Width::Four) => self.selects[0] = value,
            (COMMON, 8, Width::Four) => self.selects[1] = value,
            (COMMON, 12, Width::Four) => {
                assert_eq!(self.status, HAS_DRIVER);
                let shift = 32 * self.selects[1];
                self.accepted &= !(0xffff_ffff << shift);
                self.accepted |= u64::from(value) << shift;
            }
            (COMMON, 16, Width::Two) => self.messages[0] = message,
            (COMMON, 22, Width::Two) => assert_eq!(value, 0),
            (COMMON, 24, Width::Two) => {
                assert!(can_set_up && short.is_power_of_two() && short <= self.queue_size);
                self.used_size = short;
            }
            (COMMON, 26, Width::Two) => self.messages[1] = message,
            (COMMON, 28, Width::Two) => {
                assert!(can_set_up && value == 1 && self.messages == [0; 2]);
                self.is_enabled = true;
            }
            (COMMON, 32..56, Width::Four) => {
                assert!(can_set_up && !self.is_enabled);
                let index = usize::try_from(place - 32).unwrap();
                let shift = if index % 8 == 0 { 0 } else { 32 };
                let address = &mut self.addresses[index / 8];
                *address = *address & !(0xffff_ffff << shift) | u64::from(value) << shift;
            }
            (NOTIFY, _, Width::Two) => {
                let (number, distance) = self.notify;
                assert_eq!(place, u64::from(number) * u64::from(distance));
                assert_eq!(value, 0, "the first queue");
                self.start_all(now);
            }
            (TABLE, 0 | 4 | 8 | 12, Width::Four) => {
                let index = usize::try_from(place / 4).unwrap();
                self.table[index] = value;
            }
            _ => panic!("the driver writes {width:?} at {address:#x}"),
        }
    }

    fn set_status(&mut self, status: u8, now: u64) {
        if status == 0 {
            if self.reset.is_none() {
                if self.is_enabled {
                    self.known.insert(self.addresses[0] & !0xfff);
                }
                self.resets += 1;
                self.reset = Some((now.saturating_add(self.reset_takes), self.ram()));
            }
            return;
        }
        assert!(
            self.reset.is_none(),
            "the driver does not wait for the reset"
        );
        if status == GIVEN_UP {
            self.status |= GIVEN_UP;
            return;
        }
        assert_eq!(self.status & !status, 0, "the driver only adds bits");
        let added = status & !self.status;
        self.status = status;
        if added & FEATURES_OK != 0 {
            assert_eq!(self.accepted & !self.features, 0);
            assert_eq!(self.accepted & OTHERS, 0);
            assert_eq!((self.features & !self.accepted) & ACCESS_PLATFORM, 0);
            if self.refuses || self.accepted & VERSION_1 == 0 {
                self.status &= !FEATURES_OK;
            }
        }
        if added & READY != 0 {
            assert!(self.is_enabled && self.is_on);
            let [low, high, value, mask] = self.table;
            assert_eq!(
                (halves(MESSAGE.0), MESSAGE.1, 0),
                ([low, high], value, mask)
            );
        }
    }
}

/// The settings of a virtio disk as QEMU has them.
fn settings() -> Vec<u8> {
    let mut settings = vec![0; 4_096];
    let mut set = |place: usize, bytes: &[u8]| {
        settings[place..place + bytes.len()].copy_from_slice(bytes);
    };
    set(0, &[0xf4, 0x1a, 0x42, 0x10]);
    set(6, &[0x10, 0]);
    set(0x10, &[1, 0xc0, 0, 0]);
    set(0x14, &0xfebd_1000_u32.to_le_bytes());
    // 64 bits.
    set(0x20, &0xc000_000c_u32.to_le_bytes());
    set(0x24, &8_u32.to_le_bytes());
    set(0x34, &[0x98]);
    // The table for messages, and the bits for them in area 1.
    set(0x98, &[0x11, 0x84, 1, 0, 1, 0, 0, 0, 1, 8, 0, 0]);
    // Each one: how long it is, what it is, the area, the offset, and the size.
    let mut virtio = |place: usize, next, length, kind, area, offset: u32, size: u32| {
        set(place, &[0x09, next, length, kind, area, 0, 0, 0]);
        set(place + 8, &offset.to_le_bytes());
        set(place + 12, &size.to_le_bytes());
    };
    virtio(0x84, 0x70, 20, 2, 4, 0x3000, 0x1000);
    virtio(0x70, 0x60, 16, 4, 4, 0x2000, 0x1000);
    virtio(0x60, 0x50, 16, 3, 4, 0x1000, 0x1000);
    virtio(0x50, 0x40, 16, 1, 4, 0, 0x1000);
    virtio(0x40, 0, 20, 5, 0, 0, 0);
    set(0x84 + 16, &4_u32.to_le_bytes());
    settings
}
