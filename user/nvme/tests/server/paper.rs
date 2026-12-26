//! An NVMe disk on paper, which can also lie.
//!
//! **It is stricter than a real one.** Each access to a register and each command is compared with
//! the NVM Express Base Specification 1.4c, and whatever is undefined or reserved there fails the
//! test. It also checks the promises of the driver, in every test:
//!
//! - Every write lies in the partition of Hyle, and nothing is written with `look=yes`.
//! - No command comes that is not in the list of the driver.
//! - Everything that the disk must use lies in the RAM of the driver, and no two commands share
//!   any.
//! - Nobody touches this RAM while a write or a reset is in progress.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

use crate::gpt::Gpt;

/// The message that the driver must put into the table.
pub const MESSAGE: (u64, u32) = (0xfee0_1000, 0xb1);

/// Where the registers are, above 4 GiB.
pub const REGISTERS: u64 = 0x40_2000_0000;
/// Another area.
pub const OTHER_AREA: u64 = 0xfe80_0000;

/// Bits of CC and CSTS.
const ENABLE: u32 = 1;
const SHUT_DOWN: u32 = 0b11 << 14;
pub const READY: u32 = 1;
pub const FATAL: u32 = 1 << 1;
const SHUTDOWN: u32 = 0b11 << 2;
pub const IS_SHUT_DOWN: u32 = 0b10 << 2;

/// What the disk does with a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// It carries it out, and needs this many microseconds.
    Work(u64),
    /// It does, but does not interrupt.
    Silent,
    /// It does nothing, and reports this type and code.
    Status(u8, u8),
    /// It carries it out, and changes these bits of the command's number in the answer.
    Id(u16),
    /// The same for the number of the queue.
    Queue(u16),
    /// It carries it out, and adds this to how far it says to have come.
    Head(u16),
    /// It carries it out, and answers twice.
    Twice,
    /// It carries it out, and writes the answer with the wrong phase.
    Phase,
    /// It never finishes.
    Never,
    /// It never finishes, and interrupts all the time.
    Noise,
    /// It carries out half of it, and reports a fatal error.
    Stop,
    /// It forgets everything, as after a reset.
    Forget,
    /// It disappears.
    Vanish,
}

/// A command that has come: the opcode, the queue, and for reads and writes the sectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub queue: usize,
    pub opcode: u8,
    pub first: u64,
    pub count: u64,
}

/// What happens at the end of a command.
#[derive(Clone, Debug)]
enum Effect {
    /// The device writes this to RAM.
    Tell(u64, Vec<u8>),
    /// It has nothing to write.
    Nothing,
    CreateAnswers(Ring),
    CreateCommands(Ring),
    Read,
    Write,
}

/// A command that is running.
#[derive(Debug)]
struct Running {
    queue: usize,
    id: u16,
    effect: Effect,
    /// The first sector.
    first: u64,
    /// The pieces of RAM for the data.
    pieces: Vec<(u64, usize)>,
    act: Act,
    due: u64,
    /// What the RAM of a write holds. It must not change before the end.
    bytes: Vec<u8>,
    /// All RAM that belongs to it.
    ranges: Vec<(u64, usize)>,
}

/// One queue in RAM.
#[derive(Clone, Copy, Debug)]
struct Ring {
    address: u64,
    size: u64,
    /// How much the writer has ever put in, and the reader has ever taken out.
    written: u64,
    taken: u64,
}

impl Ring {
    const fn new(address: u64, size: u64) -> Self {
        Self {
            address,
            size,
            written: 0,
            taken: 0,
        }
    }
}

/// Two queues that belong together.
#[derive(Debug, Default)]
struct Pair {
    commands: Option<Ring>,
    answers: Option<Ring>,
    /// The commands that the driver has written, as they were when it rang the doorbell.
    copies: VecDeque<Vec<u8>>,
    /// How far each answer has said that the disk has come, which the driver has not read.
    heads: VecDeque<u64>,
    /// How far the driver knows that the disk has come.
    known: u64,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one thing that a disk can do wrong"
)]
pub struct PaperDisk {
    root: &'static StandIn<RootStandIn>,
    /// The settings, as `pci` shows them.
    pub settings: Vec<u8>,
    /// Where the first message is.
    message_place: u64,
    pub capabilities: u64,
    pub version: u32,
    /// CRTO.
    pub ready_times: u32,
    /// What `Identify` returns.
    pub controller: Vec<u8>,
    pub namespaces: BTreeMap<u32, Vec<u8>>,
    /// If it is there, the list of namespaces is this one.
    pub list: Option<Vec<u32>>,
    /// The size of a sector, and how many there are.
    pub sector: usize,
    pub count: u64,
    /// Sectors that somebody has written. The others hold [`PaperDisk::old`].
    contents: BTreeMap<u64, Vec<u8>>,
    pub table: Gpt,
    /// Where Hyle may write.
    pub borders: Option<(u64, u64)>,
    /// Whether nobody may write at all.
    pub is_look: bool,
    /// How long it takes to switch it on and off, in microseconds.
    pub start_takes: u64,
    pub reset_takes: u64,
    /// Whether it reports a fatal error instead of becoming ready.
    pub fails_to_start: bool,
    /// Whether a fatal error stays after a reset.
    pub is_sticky: bool,
    /// How many commands it works on at once.
    pub width: usize,
    /// What it does with the next commands for the partition, and with those in the first queue.
    /// After that, it works.
    pub acts: VecDeque<Act>,
    pub admin_acts: VecDeque<Act>,
    /// The same for commands in the second queue that read the table.
    pub table_acts: VecDeque<Act>,
    /// The commands that it has got.
    pub seen: Vec<Seen>,
    /// How many resets have begun, and how often it was switched on.
    pub resets: u32,
    pub starts: u32,
    /// Whether it may use RAM.
    pub is_on: bool,
    pub is_gone: bool,

    /// CC and CSTS.
    pub configuration: u32,
    pub status: u32,
    /// The state that RDY gets, and when.
    pub change: Option<u64>,
    /// Whether it has forgotten everything by itself, so that the driver cannot know it.
    has_forgotten: bool,
    /// Whether it has given an answer too many, which takes the room of another one.
    has_lied: bool,
    sizes: u32,
    addresses: [u64; 2],
    message: [u32; 4],
    pairs: [Pair; 2],
    has_asked_for_queues: bool,
    running: Vec<Running>,
    /// The most commands that were running at once.
    pub most_running: usize,
    /// The Pages of RAM that it has ever used.
    known: BTreeSet<u64>,
    /// While it is being switched off: what the RAM must still hold afterwards.
    before: Option<Vec<u8>>,
}

/// Splits 64 bits, the lower half first.
fn halves(value: u64) -> [u32; 2] {
    [0, 32].map(|shift| u32::try_from(value >> shift & 0xffff_ffff).unwrap())
}

/// Where the partition lies on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Where {
    /// Directly behind the table, up to the last usable sector.
    Everything,
    /// Other partitions before it and behind it.
    Middle,
}

impl PaperDisk {
    /// A disk whose partition has so many blocks.
    pub fn new(
        root: &'static StandIn<RootStandIn>,
        blocks: u64,
        sector: usize,
        place: Where,
    ) -> Self {
        let per_block = 4_096 / sector as u64;
        // Sector 0, the header, and the list, up to a whole block.
        let table = (2 + 16_384 / sector as u64).next_multiple_of(per_block);
        let gap = if place == Where::Middle { 40 } else { 0 };
        let first = table + gap;
        let last = first + blocks * per_block - 1;
        let count = last + gap + 1 + 16_384 / sector as u64 + 1;
        let mut disk = Self {
            root,
            settings: Vec::new(),
            message_place: 0,
            // MQES 1,023, CQR, TO 2 (1 s), CSS bit 0, and MPSMAX 4.
            capabilities: 1_023 | 1 << 16 | 2 << 24 | 1 << 37 | 4 << 52,
            version: 0x0001_0400,
            ready_times: 0,
            controller: vec![0; 4_096],
            namespaces: BTreeMap::new(),
            list: None,
            sector,
            count,
            contents: BTreeMap::new(),
            table: Gpt::new(first, last),
            borders: Some((first, last)),
            is_look: false,
            start_takes: 2_000,
            reset_takes: 1_000,
            fails_to_start: false,
            is_sticky: false,
            width: usize::MAX,
            acts: VecDeque::new(),
            admin_acts: VecDeque::new(),
            table_acts: VecDeque::new(),
            seen: Vec::new(),
            resets: 0,
            starts: 0,
            is_on: false,
            is_gone: false,
            configuration: 0,
            status: 0,
            change: None,
            has_forgotten: false,
            has_lied: false,
            sizes: 0,
            addresses: [0; 2],
            message: [0, 0, 0, 1],
            pairs: Default::default(),
            has_asked_for_queues: false,
            running: Vec::new(),
            most_running: 0,
            known: BTreeSet::new(),
            before: None,
        };
        if place == Where::Middle {
            disk.table.first_usable = table;
            disk.table.last_usable = last + gap;
            for (number, first, last) in [(1, table, first - 1), (2, last + 1, last + gap)] {
                disk.table.entries.push(crate::gpt::Entry {
                    kind: crate::gpt::LINUX,
                    id: partitions::Id::from_bytes([number; 16]),
                    first,
                    last,
                });
            }
        }
        // Behind all doorbells, however far they are apart.
        disk.set_settings(REGISTERS + 0x8_0000);
        disk.write_table();
        // MDTS 5 (128 KiB), CNTRLTYPE, SQES, CQES, NN and VWC.
        let set = [
            (77, 5),
            (111, 1),
            (512, 0x66),
            (513, 0x44),
            (516, 8),
            (525, 7),
        ];
        for (place, byte) in set {
            disk.controller[place] = byte;
        }
        let namespace = disk.namespace();
        disk.namespaces.insert(1, namespace);
        disk
    }

    /// Makes the disk larger, with the partition somewhere else on it.
    pub fn resize(&mut self, first: u64, last: u64, count: u64) {
        self.count = count;
        self.table = Gpt::new(first, last);
        self.table.first_usable = 2_048;
        self.borders = Some((first, last));
        self.write_table();
        let namespace = self.namespace();
        self.namespaces.insert(1, namespace);
    }

    /// Whether it is switched off, and can write nowhere any more.
    pub fn is_off(&self) -> bool {
        self.configuration & ENABLE == 0 && self.status & READY == 0 && self.change.is_none()
    }

    /// Describes a namespace that has all sectors.
    pub fn namespace(&self) -> Vec<u8> {
        let mut bytes = vec![0; 4_096];
        for place in [0, 8, 16] {
            bytes[place..place + 8].copy_from_slice(&self.count.to_le_bytes());
        }
        // Two more formats than the one that is in use. The other ones do not fit.
        bytes[25] = 2;
        bytes[26] = 1;
        let size = u8::try_from(self.sector.trailing_zeros()).unwrap();
        bytes[128..140].copy_from_slice(&[8, 0, 9, 0, 0, 0, size, 2, 64, 0, 12, 0]);
        bytes
    }

    /// Writes the table to the disk.
    pub fn write_table(&mut self) {
        let sectors = self.table.sectors(self.sector, self.count);
        self.contents.extend((0..).zip(sectors));
    }

    /// Changes one byte of a sector.
    pub fn damage(&mut self, sector: u64, place: usize) {
        let mut bytes = self.sector(sector);
        bytes[place] ^= 1;
        self.contents.insert(sector, bytes);
    }

    /// Writes the settings of the device. The first message is at this address, in the area of the
    /// registers or in the other one.
    pub fn set_settings(&mut self, message: u64) {
        self.message_place = message;
        let mut settings = vec![0; 4_096];
        let mut set = |place: usize, bytes: &[u8]| {
            settings[place..place + bytes.len()].copy_from_slice(bytes);
        };
        set(0, &[0x36, 0x1b, 0x10, 0]);
        set(6, &[0x10, 0]);
        // The revision, then the class.
        set(8, &[2, 0x02, 0x08, 0x01]);
        set(0x10, &(REGISTERS | 0b100).to_le_bytes());
        set(0x18, &OTHER_AREA.to_le_bytes()[..4]);
        set(0x34, &[0x40]);
        // Two other capabilities, and then the one for messages.
        set(0x40, &[0x01, 0x50, 3, 0]);
        set(0x50, &[0x10, 0xb0, 2, 0]);
        let table = if message >= REGISTERS {
            message - REGISTERS
        } else {
            (message - OTHER_AREA) | 2
        };
        set(0xb0, &[0x11, 0, 32, 0]);
        set(0xb4, &table.to_le_bytes()[..4]);
        self.settings = settings;
    }

    /// How many bytes are between two doorbells.
    const fn stride(&self) -> u64 {
        4 << (self.capabilities >> 32 & 0xf)
    }

    /// Whether this Page belongs to it, and has something that the driver needs.
    pub fn has(&self, page: u64) -> bool {
        let is_in = |address: u64| address & !0xfff == page;
        let mut bells = (0..4).map(|number| REGISTERS + 0x1000 + number * self.stride());
        let message = self.message_place;
        page == REGISTERS || bells.any(is_in) || is_in(message) || is_in(message + 15)
    }

    /// What a sector holds that nobody has written.
    fn old(&self, number: u64) -> Vec<u8> {
        (0..self.sector)
            .map(|place| (number * 31 + (place / 512) as u64 * 7) as u8 ^ (place % 249) as u8)
            .collect()
    }

    fn sector(&self, number: u64) -> Vec<u8> {
        let written = self.contents.get(&number);
        written.cloned().unwrap_or_else(|| self.old(number))
    }

    /// What a block of the partition holds.
    pub fn block(&self, number: u64) -> Vec<u8> {
        let per_block = 4_096 / self.sector as u64;
        let first = self.borders.unwrap().0 + number * per_block;
        (first..first + per_block)
            .flat_map(|sector| self.sector(sector))
            .collect()
    }

    /// The writes that have come, as numbers of sectors.
    pub fn writes(&self) -> Vec<(u64, u64)> {
        self.seen_as(1)
    }

    /// The same for reads of the partition.
    pub fn reads(&self) -> Vec<(u64, u64)> {
        let mut reads = self.seen_as(2);
        reads.retain(|(first, _)| *first >= self.table.first_usable);
        reads
    }

    fn seen_as(&self, opcode: u8) -> Vec<(u64, u64)> {
        let seen = self.seen.iter();
        seen.filter(|seen| seen.queue == 1 && seen.opcode == opcode)
            .map(|seen| (seen.first, seen.count))
            .collect()
    }

    /// When something happens next.
    pub fn due(&self) -> Option<u64> {
        let running = self.running.iter().map(|running| running.due);
        running.chain(self.change).min()
    }

    /// How many writes are running.
    pub fn count_writes(&self) -> usize {
        let running = self.running.iter();
        running
            .filter(|running| matches!(running.effect, Effect::Write))
            .count()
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
            self.start_all(now);
        }
        if self.change.is_some_and(|due| due <= now) {
            self.change = None;
            if self.configuration & ENABLE == 0 {
                self.end_reset();
            } else if self.fails_to_start {
                self.status |= FATAL;
            } else {
                self.status |= READY;
            }
        }
        interrupts
    }

    fn end_reset(&mut self) {
        if let Some(before) = self.before.take() {
            assert!(
                before == self.ram(),
                "the driver has used the RAM before the end of the reset"
            );
        }
        self.forget();
        if !self.is_sticky {
            self.status &= !FATAL;
        }
        self.status &= !(READY | SHUTDOWN);
    }

    /// Forgets the queues. The registers with their addresses keep what they have.
    fn forget(&mut self) {
        self.pairs = Default::default();
        self.has_asked_for_queues = false;
        self.has_lied = false;
        self.running.clear();
    }

    /// Everything that the driver has shared with it.
    fn ram(&self) -> Vec<u8> {
        let pages = self.known.iter();
        pages.flat_map(|page| self.load(*page, 4_096)).collect()
    }

    fn find(&self, address: u64, count: usize) -> &'static [Cell<u8>] {
        assert!(self.is_on, "it may not use RAM yet");
        let bytes = self.root.server().device_pages(address);
        let bytes = bytes.and_then(|bytes| bytes.get(..count));
        bytes.expect("the driver names only RAM that is for the device")
    }

    fn load(&self, address: u64, count: usize) -> Vec<u8> {
        self.find(address, count).iter().map(Cell::get).collect()
    }

    fn store(&self, address: u64, bytes: &[u8]) {
        for (cell, byte) in self.find(address, bytes.len()).iter().zip(bytes) {
            cell.set(*byte);
        }
    }

    /// Notes a queue that the driver has made, and checks where it lies.
    fn check_ring(&mut self, address: u64, size: u64, entry: usize, is_answers: bool) {
        assert!(address.is_multiple_of(4_096), "a queue starts at a Page");
        let length = usize::try_from(size).unwrap() * entry;
        let bytes = self.load(address, length);
        self.known
            .extend((address..address + length as u64).step_by(4_096));
        if is_answers {
            let is_old = |entry: &[u8]| entry[14] & 1 == 0;
            assert!(bytes.chunks(16).all(is_old), "an old answer looks new");
        }
    }

    /// Takes new commands out of the queues, as many as it works on at once.
    fn start_all(&mut self, now: u64) {
        if self.has_forgotten || self.status & (READY | FATAL) != READY {
            return;
        }
        if self.configuration & ENABLE == 0 {
            return;
        }
        for queue in [0, 1] {
            while self.running.len() < self.width {
                let Some(copy) = self.pairs[queue].copies.pop_front() else {
                    break;
                };
                let ring = self.pairs[queue].commands.as_mut().unwrap();
                let place = ring.address + 64 * (ring.taken % ring.size);
                ring.taken += 1;
                let bytes = self.load(place, 64);
                assert!(bytes == copy, "the driver has changed a command");
                self.start(queue, &bytes, now);
            }
        }
    }

    /// Checks a command, and begins it.
    fn start(&mut self, queue: usize, bytes: &[u8], now: u64) {
        let words: Vec<u32> = bytes
            .chunks(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect();
        let long = |index: usize| u64::from(words[index]) | u64::from(words[index + 1]) << 32;
        let opcode = words[0] as u8;
        let id = (words[0] >> 16) as u16;
        assert_eq!(words[0] >> 8 & 0xff, 0, "no fused commands, and only PRPs");
        assert_ne!(id, 0xffff, "this number is not allowed");
        let mut others = self.running.iter();
        assert!(
            !others.any(|other| (other.queue, other.id) == (queue, id)),
            "two commands have the same number"
        );
        assert_eq!(words[2..6], [0; 4], "reserved, and the metadata");
        let (namespace, first, second) = (words[1], long(6), long(8));
        let rest = &words[10..16];

        let mut running = Running {
            queue,
            id,
            effect: Effect::Nothing,
            first: 0,
            pieces: Vec::new(),
            act: Act::Work(100),
            due: 0,
            bytes: Vec::new(),
            ranges: Vec::new(),
        };
        let mut seen = Seen {
            queue,
            opcode,
            first: 0,
            count: 0,
        };
        if queue == 0 {
            assert_eq!(second, 0, "one address is enough");
            running.effect = self.admin(opcode, namespace, first, rest);
        } else {
            let lowest = self.lowest();
            assert_eq!(namespace, lowest, "another namespace");
            if opcode == 0 {
                assert_eq!((first, second, rest), (0, 0, &[0; 6][..]));
                assert_eq!(self.controller[525] & 1, 1, "there is no cache");
                assert_eq!(self.count_writes(), 0, "a write is in progress");
            } else {
                seen.first = long(10);
                seen.count = u64::from(rest[2] & 0xffff) + 1;
                assert_eq!(rest[2] >> 16, 0, "no other bits");
                assert_eq!(rest[3..], [0; 3]);
                running.first = seen.first;
                self.check_sectors(opcode, seen.first, seen.count);
                running.effect = if opcode == 1 {
                    Effect::Write
                } else {
                    Effect::Read
                };
                let length = usize::try_from(seen.count).unwrap() * self.sector;
                self.find_pieces(&mut running, first, second, length);
                if opcode == 1 {
                    running.bytes = self.gather(&running.pieces);
                }
            }
        }
        self.seen.push(seen);
        for (address, length) in &running.ranges {
            let others = self.running.iter().flat_map(|running| &running.ranges);
            for (other, size) in others {
                let is_apart =
                    address + *length as u64 <= *other || other + *size as u64 <= *address;
                assert!(is_apart, "two commands share RAM");
            }
        }
        for (address, length) in &running.ranges {
            let pages = (address & !0xfff..address + *length as u64).step_by(4_096);
            self.known.extend(pages);
        }
        let is_table = opcode == 2 && seen.first < self.table.first_usable;
        let acts = match queue {
            0 => &mut self.admin_acts,
            _ if is_table => &mut self.table_acts,
            _ => &mut self.acts,
        };
        running.act = acts.pop_front().unwrap_or(Act::Work(100));
        running.due = now
            + match running.act {
                Act::Work(takes) => takes,
                Act::Never => u64::MAX / 2,
                _ => 100,
            };
        self.running.push(running);
        self.most_running = self.most_running.max(self.running.len());
    }

    /// The active namespace with the lowest number.
    fn lowest(&self) -> u32 {
        *self.namespaces.keys().next().unwrap()
    }

    /// Checks a command about the disk.
    fn admin(&mut self, opcode: u8, namespace: u32, address: u64, rest: &[u32]) -> Effect {
        let has_one_page = |disk: &Self| {
            assert!(address.is_multiple_of(4_096));
            disk.find(address, 4_096);
        };
        match opcode {
            // Identify.
            0x06 => {
                assert_eq!(rest[1..], [0; 5]);
                has_one_page(self);
                self.known.insert(address);
                let mut bytes = match rest[0] {
                    0 => {
                        assert!(![0, u32::MAX].contains(&namespace));
                        assert!(namespace <= u32::from(self.controller[516]));
                        let namespace = self.namespaces.get(&namespace);
                        namespace.cloned().unwrap_or_default()
                    }
                    1 => {
                        assert_eq!(namespace, 0);
                        self.controller.clone()
                    }
                    2 => {
                        assert!(self.version >= 0x0001_0100, "version 1.0 has no list");
                        assert_eq!(namespace, 0);
                        let numbers = self.namespaces.keys().copied().collect();
                        let numbers = self.list.clone().unwrap_or(numbers);
                        numbers.iter().flat_map(|n| n.to_le_bytes()).collect()
                    }
                    other => panic!("the driver asks for {other:#x}"),
                };
                bytes.resize(4_096, 0);
                Effect::Tell(address, bytes)
            }
            // Set Features: only the number of queues, one pair.
            0x09 => {
                assert_eq!((namespace, address), (0, 0));
                assert_eq!(rest, [7, 0, 0, 0, 0, 0]);
                assert!(self.pairs[1].answers.is_none(), "too late");
                self.has_asked_for_queues = true;
                Effect::Nothing
            }
            // The queue for answers, and the one for commands.
            0x05 | 0x01 => {
                assert!(self.has_asked_for_queues);
                assert_eq!(namespace, 0);
                assert_eq!(rest[0] & 0xffff, 1, "the number of the queue");
                let more = u64::from(rest[0] >> 16);
                assert!(more >= 1 && more <= self.capabilities & 0xffff);
                assert_eq!(rest[2..], [0; 4]);
                let is_answers = opcode == 0x05;
                let entry = if is_answers { 16 } else { 64 };
                self.check_ring(address, more + 1, entry, is_answers);
                let ring = Ring::new(address, more + 1);
                if is_answers {
                    assert_eq!(rest[1], 0b11, "in one piece, and the first message");
                    assert!(self.pairs[1].answers.is_none());
                    Effect::CreateAnswers(ring)
                } else {
                    assert_eq!(rest[1], 1 << 16 | 1, "in one piece, with queue 1");
                    assert!(self.pairs[1].answers.is_some() && self.pairs[1].commands.is_none());
                    Effect::CreateCommands(ring)
                }
            }
            _ => panic!("the driver sends the command {opcode:#x} about the disk"),
        }
    }

    /// Checks where a command reads or writes. This is what must never go wrong.
    fn check_sectors(&self, opcode: u8, first: u64, count: u64) {
        let last = first.checked_add(count - 1).unwrap();
        assert!(last < self.count, "the sector does not exist");
        let is_own = |(start, end)| first >= start && last <= end;
        match opcode {
            1 => {
                assert!(!self.is_look, "`look=yes` writes nothing");
                assert!(
                    self.borders.is_some_and(is_own),
                    "A WRITE OUTSIDE OF THE PARTITION: {first} to {last}"
                );
                // NSATTR. The driver knows that already.
                assert_eq!(
                    self.namespaces[&self.lowest()][99] & 1,
                    0,
                    "write protected"
                );
            }
            2 => assert!(
                self.borders.is_some_and(is_own) || last < self.table.first_usable,
                "a read outside of the partition: {first} to {last}"
            ),
            _ => panic!("the driver sends the command {opcode:#x}"),
        }
        let limit = self.controller[77];
        let length = count * self.sector as u64;
        assert!(limit == 0 || limit > 40 || length <= 4_096 << limit, "MDTS");
    }

    /// Follows the addresses of a command (section 4.3).
    fn find_pieces(&self, running: &mut Running, first: u64, second: u64, length: usize) {
        let mut pages = vec![first];
        let count = length.div_ceil(4_096);
        match count {
            1 => assert_eq!(second, 0, "this address is reserved"),
            2 => pages.push(second),
            _ => {
                let length = 8 * (count - 1);
                assert!(second.is_multiple_of(8));
                assert!(
                    second % 4_096 + length as u64 <= 4_096,
                    "it needs a second list"
                );
                let list = self.load(second, length);
                running.ranges.push((second, length));
                pages.extend(
                    list.chunks(8)
                        .map(|entry| u64::from_le_bytes(entry.try_into().unwrap())),
                );
            }
        }
        let mut rest = length;
        for page in pages {
            assert!(page.is_multiple_of(4_096), "only the first one may differ");
            let piece = rest.min(4_096);
            self.find(page, piece);
            running.pieces.push((page, piece));
            rest -= piece;
        }
        running.ranges.extend(running.pieces.clone());
    }

    /// Returns what lies in these pieces of RAM.
    fn gather(&self, pieces: &[(u64, usize)]) -> Vec<u8> {
        let pieces = pieces.iter();
        pieces
            .flat_map(|(address, length)| self.load(*address, *length))
            .collect()
    }

    /// Does what it wants with a command. Returns whether it interrupts.
    fn finish(&mut self, number: usize, now: u64) -> bool {
        let mut running = self.running.remove(number);
        if matches!(running.effect, Effect::Write) {
            let is_same = self.gather(&running.pieces) == running.bytes;
            assert!(is_same, "the driver has changed the RAM of a write");
        }
        let mut answer = Answer {
            ring: running.queue,
            id: running.id,
            queue: running.queue as u16,
            ..Answer::default()
        };
        match running.act {
            Act::Work(_) | Act::Silent | Act::Never | Act::Twice => {}
            Act::Status(kind, code) => {
                answer.status = u16::from(kind) << 8 | u16::from(code);
                // Old bytes stay where they are.
                if answer.status != 0 {
                    running.effect = Effect::Nothing;
                }
            }
            Act::Id(bits) => answer.id ^= bits,
            Act::Queue(bits) => answer.queue ^= bits,
            Act::Head(more) => answer.ahead = more,
            Act::Phase => answer.is_old = true,
            Act::Noise => {
                running.due = now + 5_000;
                self.running.push(running);
                return true;
            }
            Act::Stop => {
                running.pieces.truncate(1);
                self.carry_out(&running);
                self.status |= FATAL;
                self.keep_ram();
                return false;
            }
            Act::Forget => {
                self.forget();
                self.status = 0;
                self.configuration = 0;
                // Also if it was being switched off.
                self.change = None;
                self.before = None;
                self.has_forgotten = true;
                return false;
            }
            Act::Vanish => {
                self.is_gone = true;
                return false;
            }
        }
        self.carry_out(&running);
        self.answer(&answer);
        let ring = self.pairs[running.queue].answers.as_ref().unwrap();
        if running.act == Act::Twice && ring.written - ring.taken < ring.size - 1 {
            self.has_lied = true;
            self.answer(&answer);
        }
        self.keep_ram();
        let [low, high, value, control] = self.message;
        if control & 1 != 0 || !self.is_on {
            return false;
        }
        assert_eq!((halves(MESSAGE.0), MESSAGE.1), ([low, high], value));
        running.act != Act::Silent
    }

    /// Writes an answer (section 4.6).
    fn answer(&mut self, answer: &Answer) {
        let pair = &mut self.pairs[answer.ring];
        let (Some(commands), Some(ring)) = (&pair.commands, &mut pair.answers) else {
            panic!("a queue is missing");
        };
        if ring.written - ring.taken >= ring.size - 1 {
            assert!(self.has_lied, "there is no room for the answer");
            return;
        }
        pair.heads.push_back(commands.taken);
        let head = commands.taken % commands.size;
        let is_first_phase = (ring.written / ring.size).is_multiple_of(2);
        let phase = u16::from(is_first_phase != answer.is_old);
        let mut bytes = vec![0xee; 8];
        bytes.extend((head as u16).wrapping_add(answer.ahead).to_le_bytes());
        bytes.extend(answer.queue.to_le_bytes());
        bytes.extend(answer.id.to_le_bytes());
        // Bits that say whether another attempt makes sense mean nothing here.
        let more = if answer.status == 0 { 0 } else { 1 << 15 };
        bytes.extend((phase | answer.status << 1 | more).to_le_bytes());
        let place = ring.address + 16 * (ring.written % ring.size);
        ring.written += 1;
        self.store(place, &bytes);
    }

    /// Notes that it has written to RAM itself, in case a reset is running.
    fn keep_ram(&mut self) {
        if self.before.is_some() {
            self.before = Some(self.ram());
        }
    }

    fn carry_out(&mut self, running: &Running) {
        match &running.effect {
            Effect::Nothing => {}
            Effect::Tell(address, bytes) => self.store(*address, bytes),
            Effect::CreateAnswers(ring) => self.pairs[1].answers = Some(*ring),
            Effect::CreateCommands(ring) => self.pairs[1].commands = Some(*ring),
            Effect::Read => {
                let mut sectors = (running.first..).flat_map(|number| self.sector(number));
                for (address, length) in &running.pieces {
                    let bytes: Vec<u8> = sectors.by_ref().take(*length).collect();
                    self.store(*address, &bytes);
                }
            }
            Effect::Write => {
                let bytes = self.gather(&running.pieces);
                let sectors = bytes.chunks(self.sector).map(<[u8]>::to_vec);
                self.contents.extend((running.first..).zip(sectors));
            }
        }
    }

    pub fn read(&self, address: u64) -> u32 {
        if self.is_gone {
            return u32::MAX;
        }
        if let Some(place) = address.checked_sub(self.message_place)
            && place < 16
        {
            return self.message[(place / 4) as usize];
        }
        match address - REGISTERS {
            0 => halves(self.capabilities)[0],
            4 => halves(self.capabilities)[1],
            0x08 => self.version,
            0x14 => self.configuration,
            0x1c => self.status,
            0x68 if self.capabilities >> 59 & 3 != 0 => self.ready_times,
            place => panic!("the driver reads at {place:#x}"),
        }
    }

    pub fn write(&mut self, address: u64, value: u32, now: u64) {
        if self.is_gone {
            return;
        }
        if let Some(place) = address.checked_sub(self.message_place)
            && place < 16
        {
            assert!(
                place == 12 || self.message[3] & 1 == 1,
                "the message changes while it can go out"
            );
            self.message[(place / 4) as usize] = value;
            return;
        }
        let place = address - REGISTERS;
        if let Some(place) = place.checked_sub(0x1000) {
            assert!(place.is_multiple_of(self.stride()));
            return self.ring((place / self.stride()) as usize, value, now);
        }
        if place == 0x14 {
            return self.configure(value, now);
        }
        assert!(
            self.configuration & ENABLE == 0 && self.status & READY == 0 && self.change.is_none(),
            "this register can only change while the disk is off"
        );
        match place {
            0x24 => self.sizes = value,
            0x28..0x38 => {
                let index = (place - 0x28) as usize / 4;
                let shift = if index.is_multiple_of(2) { 0 } else { 32 };
                let address = &mut self.addresses[index / 2];
                *address = *address & !(0xffff_ffff << shift) | u64::from(value) << shift;
            }
            _ => panic!("the driver writes at {place:#x}"),
        }
    }

    /// CC.
    fn configure(&mut self, value: u32, now: u64) {
        let old = std::mem::replace(&mut self.configuration, value);
        let changes = old ^ value;
        let is_shut_down = self.status & SHUTDOWN == IS_SHUT_DOWN;
        match (old & ENABLE, value & ENABLE) {
            (1, 0) => {
                assert!(
                    self.status & (READY | FATAL) != 0 || is_shut_down,
                    "undefined: it is still being switched on"
                );
                assert_eq!(changes & !(ENABLE | SHUT_DOWN), 0, "only while it is off");
                self.resets += 1;
                if self.status & READY == 0 && is_shut_down {
                    // It has finished everything long ago.
                    return self.end_reset();
                }
                self.before = self.is_on.then(|| self.ram());
                self.change = Some(now.saturating_add(self.reset_takes));
            }
            (0, 1) => {
                assert!(
                    self.status & READY == 0 && self.change.is_none(),
                    "undefined: it is still being switched off"
                );
                assert_eq!(changes & !(ENABLE | SHUT_DOWN), 0, "the choices come first");
                assert_eq!(value, 1 | 6 << 16 | 4 << 20);
                assert!(self.is_on, "it may not use RAM yet");
                self.status &= !SHUTDOWN;
                self.has_forgotten = false;
                self.starts += 1;
                let sizes = [self.sizes, self.sizes >> 16].map(|size| u64::from(size & 0xfff) + 1);
                assert_eq!(self.sizes & 0xf000_f000, 0);
                assert!(sizes.iter().all(|size| *size >= 2));
                let [commands, answers] = self.addresses;
                self.check_ring(commands, sizes[0], 64, false);
                self.check_ring(answers, sizes[1], 16, true);
                self.pairs[0] = Pair {
                    commands: Some(Ring::new(commands, sizes[0])),
                    answers: Some(Ring::new(answers, sizes[1])),
                    ..Pair::default()
                };
                self.change = Some(now.saturating_add(self.start_takes));
            }
            (0, _) => {
                assert!(self.status & READY == 0 && self.change.is_none());
                assert_eq!(value & !SHUT_DOWN, 6 << 16 | 4 << 20);
                assert!(
                    !is_shut_down || changes & SHUT_DOWN == 0,
                    "it only wakes together with EN"
                );
            }
            _ => panic!("the driver changes a disk that works"),
        }
    }

    /// A doorbell (sections 3.1.24 and 3.1.25).
    fn ring(&mut self, number: usize, value: u32, now: u64) {
        // The driver cannot know it yet.
        if self.has_forgotten || self.status & FATAL != 0 {
            return;
        }
        assert_eq!(self.configuration & ENABLE, 1, "the disk is off");
        assert_eq!(self.status & READY, READY, "it is not ready");
        assert!(number < 4, "there is no such doorbell");
        let pair = &mut self.pairs[number / 2];
        let value = u64::from(value);
        if number.is_multiple_of(2) {
            let ring = pair.commands.as_mut().expect("this queue does not exist");
            assert!(value < ring.size);
            let new = (value + ring.size - ring.written % ring.size) % ring.size;
            assert_ne!(new, 0, "nothing is new");
            assert!(
                ring.written + new - pair.known < ring.size,
                "the driver uses entries again too early"
            );
            let places = ring.written..ring.written + new;
            ring.written += new;
            let (address, size) = (ring.address, ring.size);
            for place in places {
                let bytes = self.load(address + 64 * (place % size), 64);
                self.pairs[number / 2].copies.push_back(bytes);
            }
            self.start_all(now);
        } else {
            let ring = pair.answers.as_mut().expect("this queue does not exist");
            assert!(value < ring.size);
            let new = (value + ring.size - ring.taken % ring.size) % ring.size;
            assert_ne!(new, 0, "nothing is new");
            assert!(
                ring.taken + new <= ring.written,
                "the driver has read answers that do not exist"
            );
            ring.taken += new;
            for _ in 0..new {
                pair.known = pair.known.max(pair.heads.pop_front().unwrap());
            }
        }
    }

    /// Leaves the disk as an earlier driver would that has crashed, with RAM that is gone.
    pub fn leave(&mut self, configuration: u32, status: u32, change: Option<u64>) {
        self.configuration = configuration;
        self.status = status;
        self.change = change;
    }
}

/// What the disk writes about a command.
#[derive(Default)]
struct Answer {
    /// In which queue it comes.
    ring: usize,
    id: u16,
    /// Which queue it names.
    queue: u16,
    status: u16,
    /// Added to how far it has come.
    ahead: u16,
    is_old: bool,
}
