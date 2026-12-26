//! A virtio network card on paper, which can also lie. It checks everything that a driver must do.

use std::cell::Cell;
use std::collections::VecDeque;

use protocol::pci::Width;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

/// Features of the card.
pub const MTU: u64 = 1 << 3;
pub const MAC: u64 = 1 << 5;
pub const STATUS: u64 = 1 << 16;
pub const VERSION_1: u64 = 1 << 32;
pub const ACCESS_PLATFORM: u64 = 1 << 33;
/// Features that the driver must not use: checksums, large packets, merged buffers, a queue for
/// commands, and those of the queues.
pub const OTHERS: u64 =
    0b11 | 0xf << 7 | 0xf << 11 | 1 << 15 | 1 << 17 | 1 << 22 | 1 << 28 | 1 << 29 | 1 << 34;

/// Bits of the status.
const HAS_DRIVER: u8 = 1 | 2;
const READY: u8 = 4;
const FEATURES_OK: u8 = 8;
const NEEDS_RESET: u8 = 64;

/// The message that the driver must put into the table.
pub const MESSAGE: (u64, u32) = (0xfee0_1000, 0xb1);

/// The areas with registers, and where the structures lie in them.
const TABLE: u64 = 0xfebd_1000;
const AREA: u64 = 0x8_c000_0000;
const COMMON: u64 = AREA;
const CONFIG: u64 = AREA + 0x2000;
const NOTIFY: u64 = AREA + 0x3000;

/// Which queue is for what.
pub const RECEIVE: usize = 0;
pub const SEND: usize = 1;

/// A piece of RAM that the card has got.
#[derive(Clone, Copy, Debug)]
struct Piece {
    head: u16,
    address: u64,
    length: usize,
}

/// A queue, as the card sees it.
#[derive(Clone, Debug, Default)]
struct Line {
    size: u16,
    message: u16,
    addresses: [u64; 3],
    is_enabled: bool,
    /// How many pieces it has taken out of the available ring, and how many it has finished.
    taken: u16,
    finished: u16,
    pieces: VecDeque<Piece>,
}

pub struct PaperCard {
    root: &'static StandIn<RootStandIn>,
    pub settings: Vec<u8>,
    pub features: u64,
    pub refuses: bool,
    pub refuses_messages: bool,
    pub number: [u8; 6],
    pub mtu: u16,
    pub has_cable: bool,
    /// How many descriptors the two queues can have.
    pub sizes: [u16; 2],
    pub is_restless: bool,
    /// How long a reset takes.
    pub reset_takes: u64,
    pub resets: u32,
    /// Whether it may use RAM.
    pub is_on: bool,
    pub is_gone: bool,
    /// Whether it keeps what it should send, and does not finish it.
    pub is_slow: bool,
    /// Whether it has said something wrong. Then it does not know itself what it has.
    pub has_lied: bool,
    /// What it reports as the length of each packet that it has sent.
    pub sent_length: u32,
    /// What it has sent.
    pub sent: Vec<Vec<u8>>,
    /// Whether it has interrupted since somebody asked.
    pub interrupts: bool,
    pub accepted: u64,

    generation: u8,
    status: u8,
    selects: [u32; 2],
    queue: usize,
    change_message: u16,
    lines: [Line; 2],
    table: [u32; 4],
    reset: Option<u64>,
}

fn half(value: u64, high: bool) -> u32 {
    u32::try_from(value >> if high { 32 } else { 0 } & 0xffff_ffff).unwrap()
}

impl PaperCard {
    pub fn new(root: &'static StandIn<RootStandIn>) -> Self {
        Self {
            root,
            settings: settings(),
            features: VERSION_1 | MAC | STATUS | OTHERS,
            refuses: false,
            refuses_messages: false,
            number: [0x52, 0x54, 0, 0x12, 0x34, 0x56],
            mtu: 1_500,
            has_cable: true,
            sizes: [256; 2],
            is_restless: false,
            reset_takes: 0,
            resets: 0,
            is_on: false,
            is_gone: false,
            is_slow: false,
            has_lied: false,
            sent_length: 0,
            sent: Vec::new(),
            interrupts: false,
            accepted: 0,
            generation: 0,
            // The firmware has used it.
            status: 0xf,
            selects: [0; 2],
            queue: 0,
            change_message: 0xffff,
            lines: Default::default(),
            table: [0, 0, 0, 1],
            reset: None,
        }
    }

    /// Whether this Page belongs to it.
    pub fn has(page: u64) -> bool {
        page == TABLE || (AREA..AREA + 0x4000).contains(&page)
    }

    /// Whether the driver uses it.
    pub fn is_ready(&self) -> bool {
        self.status & READY != 0 && self.reset.is_none() && !self.is_gone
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
        let bytes = bytes.iter().rev();
        bytes.fold(0, |number, byte| number << 8 | u64::from(*byte))
    }

    pub fn store(&self, address: u64, bytes: &[u8]) {
        for (cell, byte) in self.find(address, bytes.len()).iter().zip(bytes) {
            cell.set(*byte);
        }
    }

    fn interrupt(&mut self) {
        assert!(self.is_on);
        self.interrupts |= self.table[3] & 1 == 0;
    }

    /// Takes all new pieces out of a queue, and checks them.
    fn take(&mut self, queue: usize) {
        let line = self.lines[queue].clone();
        let [descriptors, available, _] = line.addresses;
        assert_eq!(self.load_number(available, 2), 0, "it wants interrupts");
        let index = u16::try_from(self.load_number(available + 2, 2)).unwrap();
        let new = index.wrapping_sub(line.taken);
        assert!(
            self.has_lied || usize::from(new) + line.pieces.len() <= line.size.into(),
            "more places than there are"
        );
        for number in 0..new {
            let entry = u64::from(line.taken.wrapping_add(number) % line.size);
            let head = self.load_number(available + 4 + 2 * entry, 2);
            assert!(head < line.size.into());
            let place = descriptors + 16 * head;
            let address = self.load_number(place, 8);
            let length = usize::try_from(self.load_number(place + 8, 4)).unwrap();
            let flags = self.load_number(place + 12, 2);
            // Whatever the card may not use is empty too.
            let bytes = self.load(address, 2_048);
            let used = if queue == RECEIVE {
                assert_eq!((flags, length), (2, 1_526));
                0
            } else {
                assert_eq!(flags, 0);
                assert!((26..=1_526).contains(&length), "{length} bytes");
                assert_eq!(bytes[..12], [0; 12], "the header");
                length
            };
            assert!(bytes[used..].iter().all(|byte| *byte == 0), "old bytes");
            let pieces = &mut self.lines[queue].pieces;
            let is_other = |piece: &Piece| {
                u64::from(piece.head) != head && piece.address.abs_diff(address) >= 2_048
            };
            let is_new = pieces.iter().all(is_other);
            assert!(self.has_lied || is_new, "one place twice");
            pieces.push_back(Piece {
                head: u16::try_from(head).unwrap(),
                address,
                length,
            });
        }
        self.lines[queue].taken = index;
        if queue == SEND && !self.is_slow {
            self.send(usize::MAX);
        }
    }

    /// Sends up to so many packets that wait. Returns how many it was.
    pub fn send(&mut self, most: usize) -> usize {
        let mut count = 0;
        while count < most && self.is_ready() {
            let Some(piece) = self.lines[SEND].pieces.pop_front() else {
                break;
            };
            let bytes = self.load(piece.address, piece.length);
            self.sent.push(bytes[12..].to_vec());
            self.finish(SEND, piece.head.into(), self.sent_length);
            count += 1;
        }
        count
    }

    /// How many packets wait to be sent.
    pub fn waiting(&self) -> usize {
        self.lines[SEND].pieces.len()
    }

    /// Lets a packet arrive. Returns whether there was room.
    pub fn receive(&mut self, packet: &[u8]) -> bool {
        // What stands in front of it can be anything.
        let bytes: Vec<u8> = [0xa5; 12].iter().chain(packet).copied().collect();
        self.receive_bytes(&bytes, u32::try_from(bytes.len()).unwrap())
    }

    /// Lets bytes arrive with the header in front, and says that there are `written` of them.
    pub fn receive_bytes(&mut self, bytes: &[u8], written: u32) -> bool {
        if !self.is_ready() {
            return false;
        }
        let Some(piece) = self.lines[RECEIVE].pieces.pop_front() else {
            return false;
        };
        assert!(bytes.len() <= piece.length);
        self.store(piece.address, bytes);
        self.finish(RECEIVE, piece.head.into(), written);
        true
    }

    /// Writes an entry into the used ring, and counts it.
    pub fn finish(&mut self, queue: usize, head: u32, written: u32) {
        let line = self.lines[queue].clone();
        let entry = line.addresses[2] + 4 + 8 * u64::from(line.finished % line.size);
        self.store(entry, &head.to_le_bytes());
        self.store(entry + 4, &written.to_le_bytes());
        self.count(queue, 1);
    }

    /// Adds to the number of finished pieces, whether there are any or not.
    pub fn count(&mut self, queue: usize, more: u16) {
        let line = &mut self.lines[queue];
        line.finished = line.finished.wrapping_add(more);
        let line = line.clone();
        self.store(line.addresses[2] + 2, &line.finished.to_le_bytes());
        self.interrupt();
    }

    /// Fills the Page of a queue with junk, apart from the number of finished pieces.
    pub fn scribble(&mut self, queue: usize) {
        let line = self.lines[queue].clone();
        for place in 0..64 {
            self.store(line.addresses[0] + 16 * place, &[0xee; 16]);
        }
        for entry in 0..64 {
            self.store(line.addresses[1] + 4 + 2 * entry, &[0xee; 2]);
        }
    }

    /// Changes the cable, and tells the driver.
    pub fn plug(&mut self, has_cable: bool) {
        if self.has_cable != has_cable {
            self.has_cable = has_cable;
            self.generation = self.generation.wrapping_add(1);
            if self.is_ready() && self.accepted & STATUS != 0 {
                self.interrupt();
            }
        }
    }

    /// Says that it cannot go on.
    pub fn stop(&mut self) {
        if self.is_ready() {
            self.status |= NEEDS_RESET;
            self.interrupt();
        }
    }

    /// Forgets everything by itself.
    pub fn forget(&mut self) {
        self.status = 0;
        self.has_lied = false;
        self.selects = [0; 2];
        self.accepted = 0;
        self.queue = 0;
        self.change_message = 0xffff;
        self.lines = Default::default();
        self.reset = None;
    }

    pub fn read(&mut self, address: u64, width: Width, now: u64) -> u32 {
        if self.is_gone {
            return u32::MAX >> (32 - 8 * u32::from(width.bytes()));
        }
        if self.reset.is_some_and(|due| due <= now) {
            self.forget();
        }
        let place = address & 0xfff;
        let line = &self.lines[self.queue.min(1)];
        match (address - place, place, width) {
            (COMMON, 4, Width::Four) => half(self.features, self.selects[0] == 1),
            (COMMON, 16, Width::Two) => self.change_message.into(),
            (COMMON, 20, Width::One) if self.reset.is_some() => 0xf,
            (COMMON, 20, Width::One) => self.status.into(),
            (COMMON, 21, Width::One) => {
                if self.is_restless {
                    self.generation = self.generation.wrapping_add(1);
                }
                self.generation.into()
            }
            (COMMON, 24, Width::Two) => self.sizes[self.queue].into(),
            (COMMON, 26, Width::Two) => line.message.into(),
            // The registers for notifying are the other way round.
            (COMMON, 30, Width::Two) => u32::try_from(1 - self.queue).unwrap(),
            (CONFIG, 0..6, Width::One) => {
                assert_ne!(self.features & MAC, 0);
                self.number[usize::try_from(place).unwrap()].into()
            }
            (CONFIG, 6, Width::Two) => {
                assert_ne!(self.accepted & STATUS, 0);
                // The other bits mean nothing without another feature.
                0xfffe | u32::from(self.has_cable)
            }
            (CONFIG, 10, Width::Two) => {
                assert_ne!(self.features & MTU, 0);
                self.mtu.into()
            }
            _ => panic!("the driver reads {width:?} at {address:#x}"),
        }
    }

    pub fn write(&mut self, address: u64, width: Width, value: u32, now: u64) {
        if self.is_gone {
            return;
        }
        let place = address & 0xfff;
        let page = address - place;
        let is_reset = (page, place) == (COMMON, 20);
        assert!(
            self.reset.is_none() || is_reset,
            "the driver does not wait for the reset"
        );
        let short = value.try_into().unwrap_or(u16::MAX);
        let message = if self.refuses_messages { 0xffff } else { short };
        let can_set_up = self.status == HAS_DRIVER | FEATURES_OK;
        match (page, place, width) {
            (COMMON, 20, Width::One) => self.set_status(u8::try_from(value).unwrap(), now),
            (COMMON, 0, Width::Four) => self.selects[0] = value,
            (COMMON, 8, Width::Four) => self.selects[1] = value,
            (COMMON, 12, Width::Four) => {
                assert_eq!(self.status, HAS_DRIVER);
                let shift = 32 * self.selects[1];
                self.accepted &= !(0xffff_ffff << shift);
                self.accepted |= u64::from(value) << shift;
            }
            (COMMON, 16, Width::Two) => self.change_message = message,
            (COMMON, 22, Width::Two) => {
                assert!(short < 2, "there are two queues");
                self.queue = short.into();
            }
            (COMMON, 24, Width::Two) => {
                assert!(can_set_up && short.is_power_of_two());
                assert!(short <= self.sizes[self.queue] && short <= 64);
                self.lines[self.queue].size = short;
            }
            (COMMON, 26, Width::Two) => self.lines[self.queue].message = message,
            (COMMON, 28, Width::Two) => {
                assert!(can_set_up && value == 1);
                assert_eq!(
                    (self.lines[self.queue].message, self.change_message),
                    (0, 0)
                );
                self.lines[self.queue].is_enabled = true;
            }
            (COMMON, 32..56, Width::Four) => {
                assert!(can_set_up && !self.lines[self.queue].is_enabled);
                let index = usize::try_from(place - 32).unwrap();
                let shift = if index % 8 == 0 { 0 } else { 32 };
                let address = &mut self.lines[self.queue].addresses[index / 8];
                *address = *address & !(0xffff_ffff << shift) | u64::from(value) << shift;
            }
            (NOTIFY, 0 | 4, Width::Two) => {
                assert!(self.is_on && self.status & READY != 0);
                let queue = usize::try_from(value).unwrap();
                assert_eq!(
                    place,
                    4 - 4 * u64::from(value),
                    "the register of this queue"
                );
                self.take(queue);
            }
            (TABLE, 0 | 4 | 8 | 12, Width::Four) => {
                self.table[usize::try_from(place / 4).unwrap()] = value;
            }
            _ => panic!("the driver writes {width:?} at {address:#x}"),
        }
    }

    fn set_status(&mut self, status: u8, now: u64) {
        if status == 0 {
            if self.reset.is_none() {
                self.resets += 1;
                self.reset = Some(now.saturating_add(self.reset_takes));
            }
            return;
        }
        assert!(self.reset.is_none(), "it does not wait for the reset");
        assert_eq!(self.status & !status, 0, "the driver only adds bits");
        let added = status & !self.status;
        self.status = status;
        if added & FEATURES_OK != 0 {
            assert_eq!(self.accepted & !self.features, 0);
            assert_eq!(self.accepted & OTHERS, 0);
            if self.refuses {
                self.status &= !FEATURES_OK;
            }
        }
        if added & READY != 0 {
            assert!(self.lines.iter().all(|line| line.is_enabled) && self.is_on);
            let [low, high, value, mask] = self.table;
            let wanted = [half(MESSAGE.0, false), half(MESSAGE.0, true), MESSAGE.1, 0];
            assert_eq!([low, high, value, mask], wanted);
        }
    }
}

/// The settings of a virtio network card as QEMU has them.
fn settings() -> Vec<u8> {
    let mut settings = vec![0; 4_096];
    let mut set = |place: usize, bytes: &[u8]| {
        settings[place..place + bytes.len()].copy_from_slice(bytes);
    };
    set(0, &[0xf4, 0x1a, 0x41, 0x10]);
    set(6, &[0x10, 0]);
    set(0x14, &0xfebd_1000_u32.to_le_bytes());
    // 64 bits.
    set(0x20, &0xc000_000c_u32.to_le_bytes());
    set(0x24, &8_u32.to_le_bytes());
    set(0x34, &[0x98]);
    set(0x98, &[0x11, 0x84, 2, 0, 1, 0, 0, 0, 1, 8, 0, 0]);
    // Each one: how long it is, what it is, the area, the offset, and the size.
    let mut virtio = |place: usize, next, length, kind, area, offset: u32, size: u32| {
        set(place, &[0x09, next, length, kind, area, 0, 0, 0]);
        set(place + 8, &offset.to_le_bytes());
        set(place + 12, &size.to_le_bytes());
    };
    virtio(0x84, 0x70, 20, 2, 4, 0x3000, 0x1000);
    virtio(0x70, 0x60, 16, 4, 4, 0x2000, 0x1000);
    virtio(0x60, 0x50, 16, 3, 4, 0x1000, 0x1000);
    virtio(0x50, 0, 16, 1, 4, 0, 0x1000);
    set(0x84 + 16, &4_u32.to_le_bytes());
    settings
}

/// Sets how many bytes the structure of the card has.
pub fn set_own_size(settings: &mut [u8], size: u32) {
    settings[0x70 + 12..0x70 + 16].copy_from_slice(&size.to_le_bytes());
}
