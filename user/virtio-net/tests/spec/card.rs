//! A strict network card on paper, from section 4.1 and 5.1 of "Virtual I/O Device (VIRTIO)
//! Version 1.2". It panics as soon as the driver does something that the pages do not allow.

use std::cell::Cell;
use std::collections::VecDeque;

use protocol::pci::Width;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

pub const MTU: u64 = 1 << 3;
pub const MAC: u64 = 1 << 5;
pub const STATUS: u64 = 1 << 16;
pub const VERSION_1: u64 = 1 << 32;
pub const ACCESS_PLATFORM: u64 = 1 << 33;
/// Every other bit, which the driver must leave alone.
pub const OTHERS: u64 = !(MTU | MAC | STATUS | VERSION_1 | ACCESS_PLATFORM);

/// Bits of the status of the card.
const ACKNOWLEDGE: u8 = 1;
const DRIVER: u8 = 2;
const DRIVER_OK: u8 = 4;
const FEATURES_OK: u8 = 8;
const NEEDS_RESET: u8 = 64;
const FAILED: u8 = 128;

/// What the program puts into the table to get its interrupt.
pub const MESSAGE: (u64, u32) = (0xfee0_3000, 0x4_00c5);

pub const RECEIVE: usize = 0;
pub const SEND: usize = 1;

/// How many bytes a place offers to the card.
const OFFERED: usize = 1_526;
/// How many bytes stand in front of each packet.
pub const HEADER: usize = 12;

/// Which structure lies where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// The physical address of its first byte.
    pub start: u64,
    pub length: u32,
}

impl Region {
    fn find(self, address: u64) -> Option<u64> {
        let place = address.checked_sub(self.start)?;
        (place < u64::from(self.length)).then_some(place)
    }
}

/// The registers of the card, and the settings that say where they are.
#[derive(Clone, Debug)]
pub struct Layout {
    pub settings: Vec<u8>,
    pub common: Region,
    pub notify: Region,
    pub interrupt_status: Region,
    pub own: Region,
    pub table: Region,
    /// The Pages with registers that the program may map.
    pub pages: Vec<u64>,
}

/// Where the capability of each structure begins in the settings of [`Layout::usual`].
pub const NOTIFY_CAPABILITY: usize = 0x84;
pub const OWN_CAPABILITY: usize = 0x70;
pub const STATUS_CAPABILITY: usize = 0x60;
pub const COMMON_CAPABILITY: usize = 0x50;
pub const TABLE_CAPABILITY: usize = 0x98;

fn put(settings: &mut [u8], place: usize, bytes: &[u8]) {
    settings[place..place + bytes.len()].copy_from_slice(bytes);
}

/// Writes a capability of virtio: where the next one is, which structure, and where it lies.
pub fn put_structure(settings: &mut [u8], place: usize, head: [u8; 4], offset: u32, length: u32) {
    let [next, size, kind, area] = head;
    put(settings, place, &[9, next, size, kind, area, 0, 0, 0]);
    put(settings, place + 8, &offset.to_le_bytes());
    put(settings, place + 12, &length.to_le_bytes());
}

impl Layout {
    /// The areas as QEMU has them: 1 has the table for interrupts, and 4 all structures, with one
    /// Page for each.
    pub fn usual() -> Self {
        let mut settings = vec![0; 4_096];
        let set = &mut settings;
        put(set, 0, &[0xf4, 0x1a, 0x41, 0x10]);
        put(set, 6, &[0x10, 0]);
        put(set, 0x14, &0xfebd_1000_u32.to_le_bytes());
        put(set, 0x20, &0x0000_000c_u32.to_le_bytes());
        put(set, 0x24, &0x18_u32.to_le_bytes());
        put(set, 0x34, &[0x98]);
        // Three messages, the table at the start of area 1, and the bits for those that wait.
        put(set, 0x98, &[0x11, 0x84, 2, 0, 1, 0, 0, 0, 1, 8, 0, 0]);
        put_structure(set, NOTIFY_CAPABILITY, [0x70, 20, 2, 4], 0x3000, 0x1000);
        put(set, NOTIFY_CAPABILITY + 16, &4_u32.to_le_bytes());
        put_structure(set, OWN_CAPABILITY, [0x60, 16, 4, 4], 0x2000, 0x1000);
        put_structure(set, STATUS_CAPABILITY, [0x50, 16, 3, 4], 0x1000, 0x1000);
        put_structure(set, COMMON_CAPABILITY, [0, 16, 1, 4], 0, 0x1000);
        let area = 0x18_0000_0000;
        let region = |start, length| Region { start, length };
        Self {
            settings,
            common: region(area, 0x1000),
            notify: region(area + 0x3000, 0x1000),
            interrupt_status: region(area + 0x1000, 0x1000),
            own: region(area + 0x2000, 0x1000),
            table: region(0xfebd_1000, 3 * 16),
            pages: vec![
                area,
                area + 0x1000,
                area + 0x2000,
                area + 0x3000,
                0xfebd_1000,
            ],
        }
    }

    /// All in one Page of an area with addresses of 32 bits, with no byte too many, and only one
    /// message.
    pub fn small() -> Self {
        let mut settings = vec![0; 4_096];
        let set = &mut settings;
        let area = 0xe000_0000;
        put(set, 0, &[0xf4, 0x1a, 0x00, 0x10]);
        put(set, 6, &[0x10, 0]);
        put(set, 0x10, &0xe000_0000_u32.to_le_bytes());
        put(set, 0x34, &[0x40]);
        put_structure(set, 0x40, [0x50, 16, 1, 0], 0x100, 56);
        put_structure(set, 0x50, [0x60, 16, 3, 0], 0x13b, 1);
        put_structure(set, 0x60, [0x70, 16, 4, 0], 0x140, 12);
        put_structure(set, 0x70, [0x90, 20, 2, 0], 0x202, 2);
        put(set, 0x90, &[0x11, 0, 0, 0, 0, 8, 0, 0, 0, 0x0c, 0, 0]);
        let region = |start, length| Region { start, length };
        Self {
            settings,
            common: region(area + 0x100, 56),
            notify: region(area + 0x202, 2),
            interrupt_status: region(area + 0x13b, 1),
            own: region(area + 0x140, 12),
            table: region(area + 0x800, 16),
            pages: vec![area],
        }
    }
}

/// A place that belongs to the card at this moment.
#[derive(Clone, Debug)]
pub struct Held {
    pub head: u16,
    pub address: u64,
    pub length: usize,
    /// What the driver must not change as long as the card has it.
    descriptor: Vec<u8>,
    content: Vec<u8>,
}

#[derive(Clone, Debug)]
struct Queue {
    size: u16,
    vector: u16,
    is_enabled: bool,
    /// The descriptors, the available ring and the used ring.
    parts: [u64; 3],
    taken: u16,
    finished: u16,
    held: VecDeque<Held>,
}

pub struct Card {
    root: &'static StandIn<RootStandIn>,
    pub layout: Layout,
    pub offers: u64,
    pub number: [u8; 6],
    pub mtu: u16,
    pub has_cable: bool,
    /// The bits of the status of the network that mean nothing to the driver.
    pub junk: u16,
    pub sizes: [u16; 2],
    /// What the driver reads as the place of each register for notifying.
    pub notify_places: [u16; 2],
    pub notify_step: u64,
    /// It does not take the features.
    pub refuses_features: bool,
    /// It does not take the number of a message.
    pub refuses_vectors: bool,
    /// How long a reset takes. `None` if it never ends.
    pub reset_takes: Option<u64>,
    /// After so many reads of its own settings, it gets this number.
    pub renumber: Option<(u32, [u8; 6])>,
    /// Its settings change each time that somebody asks.
    pub is_restless: bool,
    /// It answers nothing any more.
    pub is_gone: bool,
    /// It sends each packet as soon as it gets it.
    pub sends_at_once: bool,
    /// It gives up a packet as soon as it has a place: this is what a flood is.
    pub flood: Option<Vec<u8>>,
    /// The driver need not notify.
    pub looks_by_itself: bool,
    /// Its registers are not where its settings say, so something else answers there.
    pub answers_junk: Option<u64>,
    /// It has written into RAM that the driver should not have trusted.
    pub has_scribbled: bool,
    /// The number of new places that it has put there itself.
    junk_count: Option<u16>,

    /// Whether `pci` has switched it on.
    pub is_on: bool,
    pub interrupts: bool,
    pub resets: u32,
    /// How often it was ready.
    pub times_ready: u32,
    /// Whether it has given back a place for sending since the driver was woken.
    pub has_sent: bool,
    /// What it got to send, in this order.
    pub taken: Vec<Vec<u8>>,
    /// What it has sent, in this order.
    pub sent: Vec<Vec<u8>>,
    pub accepted: u64,
    status: u8,
    reset_at: Option<u64>,
    selects: [u32; 2],
    selected: u16,
    change_vector: u16,
    generation: u8,
    queues: [Queue; 2],
    table: Vec<[u32; 4]>,
    halves_read: [bool; 2],
}

impl Queue {
    fn new(size: u16) -> Self {
        Self {
            size,
            vector: 0xffff,
            is_enabled: false,
            parts: [0; 3],
            taken: 0,
            finished: 0,
            held: VecDeque::new(),
        }
    }

    /// The bytes of the three parts.
    fn sizes(&self) -> [u64; 3] {
        let size = u64::from(self.size);
        [16 * size, 6 + 2 * size, 6 + 8 * size]
    }
}

fn number(bytes: &[u8]) -> u64 {
    let bytes = bytes.iter().rev();
    bytes.fold(0, |number, byte| number << 8 | u64::from(*byte))
}

fn low(value: u64) -> u32 {
    u32::try_from(value & 0xffff_ffff).unwrap()
}

impl Card {
    pub fn with(root: &'static StandIn<RootStandIn>, layout: Layout) -> Self {
        let vectors = usize::try_from(layout.table.length / 16).unwrap();
        let has_one_register = layout.notify.length < 4;
        Self {
            root,
            layout,
            offers: VERSION_1 | MAC | STATUS,
            number: [0x52, 0x54, 0, 0x12, 0x34, 0x56],
            mtu: 1_500,
            has_cable: true,
            junk: 0,
            sizes: [256; 2],
            notify_places: if has_one_register { [0, 0] } else { [5, 2] },
            notify_step: if has_one_register { 0 } else { 4 },
            refuses_features: false,
            refuses_vectors: false,
            reset_takes: Some(0),
            renumber: None,
            is_restless: false,
            is_gone: false,
            sends_at_once: true,
            flood: None,
            looks_by_itself: false,
            answers_junk: None,
            has_scribbled: false,
            junk_count: None,
            is_on: false,
            interrupts: false,
            resets: 0,
            times_ready: 0,
            has_sent: false,
            taken: Vec::new(),
            sent: Vec::new(),
            accepted: 0,
            // Somebody has used it before.
            status: ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK,
            reset_at: None,
            selects: [7; 2],
            selected: 1,
            change_vector: 0xffff,
            generation: 250,
            queues: [Queue::new(256), Queue::new(256)],
            table: vec![[0, 0, 0, 1]; vectors],
            halves_read: [false; 2],
        }
    }

    // RAM.

    /// The RAM at this address, which the card may use only if the driver has got it for that.
    fn find(&self, address: u64, count: usize) -> &'static [Cell<u8>] {
        assert!(self.is_on, "the card uses RAM, and is switched off");
        let bytes = self.root.server().device_pages(address);
        let bytes = bytes.and_then(|bytes| bytes.get(..count));
        let Some(bytes) = bytes else {
            panic!("{count} bytes at {address:#x} are no RAM for the card");
        };
        bytes
    }

    pub fn load(&self, address: u64, count: usize) -> Vec<u8> {
        self.find(address, count).iter().map(Cell::get).collect()
    }

    pub fn store(&self, address: u64, bytes: &[u8]) {
        for (cell, byte) in self.find(address, bytes.len()).iter().zip(bytes) {
            cell.set(*byte);
        }
    }

    // What the driver has done.

    /// Whether the card works, so that it can use RAM.
    pub fn is_live(&self) -> bool {
        self.status & DRIVER_OK != 0 && self.reset_at.is_none() && !self.is_gone
    }

    /// Whether somebody has asked for a reset since it was ready, and it has finished that.
    pub fn is_reset(&self) -> bool {
        self.resets > 0 && self.status & !FAILED == 0 && self.reset_at.is_none()
    }

    pub fn size(&self, queue: usize) -> usize {
        self.queues[queue].size.into()
    }

    /// How many places belong to the card.
    pub fn held(&self, queue: usize) -> usize {
        self.queues[queue].held.len()
    }

    /// Those places themselves.
    pub fn places(&self, queue: usize) -> Vec<Held> {
        self.queues[queue].held.iter().cloned().collect()
    }

    /// Whether the driver wants to hear of each finished place.
    pub fn may_interrupt(&self, queue: usize) -> bool {
        let flags = number(&self.load(self.queues[queue].parts[1], 2));
        assert!(flags < 2, "flags of the available ring: {flags:#x}");
        flags == 0
    }

    /// The largest packet that may be sent.
    fn largest(&self) -> usize {
        if self.accepted & MTU == 0 {
            1_514
        } else {
            usize::from(self.mtu) + 14
        }
    }

    // Queues.

    /// Looks for new places in a queue, and checks all about them.
    pub fn look(&mut self, index: usize) {
        let queue = self.queues[index].clone();
        let size = queue.size;
        let available = queue.parts[1];
        self.may_interrupt(index);
        let new = number(&self.load(available + 2, 2));
        let new = u16::try_from(new).unwrap();
        // If the driver had nothing new, the junk of the card still stands there.
        let is_junk = self.junk_count == Some(new);
        let new = if is_junk {
            0
        } else {
            new.wrapping_sub(queue.taken)
        };
        assert!(
            usize::from(new) + queue.held.len() <= size.into(),
            "queue {index}: {new} new places and {} old ones",
            queue.held.len()
        );
        for entry in 0..new {
            let entry = u64::from(queue.taken.wrapping_add(entry) % size);
            let head = number(&self.load(available + 4 + 2 * entry, 2));
            assert!(head < size.into(), "queue {index}: place {head}");
            self.take(index, u16::try_from(head).unwrap());
        }
        self.queues[index].taken = queue.taken.wrapping_add(new);
        if index == SEND && self.sends_at_once {
            while self.send(0) {}
        }
        if index == RECEIVE {
            while let Some(packet) = self.flood.clone() {
                if !self.arrive(&packet) {
                    break;
                }
            }
        }
    }

    fn take(&mut self, index: usize, head: u16) {
        let queue = &self.queues[index];
        let descriptor = self.load(queue.parts[0] + 16 * u64::from(head), 16);
        let address = number(&descriptor[..8]);
        let length = usize::try_from(number(&descriptor[8..12])).unwrap();
        let flags = number(&descriptor[12..14]);
        let mut content = Vec::new();
        if index == RECEIVE {
            assert_eq!(flags, 2, "only the card writes to a place for receiving");
            assert_eq!(length, OFFERED, "bytes of a place for receiving");
        } else {
            assert_eq!(flags, 0, "only the driver writes to a place for sending");
            let most = HEADER + self.largest();
            assert!(
                (HEADER + 14..=most).contains(&length),
                "{length} bytes to send"
            );
            content = self.load(address, length);
            assert_eq!(content[..HEADER], [0; HEADER], "the 12 bytes in front");
        }
        self.find(address, length);
        let end = address + u64::try_from(length).unwrap();
        for (other, queue) in self.queues.iter().enumerate() {
            for (start, size) in queue.parts.into_iter().zip(queue.sizes()) {
                assert!(end <= start || start + size <= address, "a place in a ring");
            }
            for held in &queue.held {
                let is_same = other == index && held.head == head;
                assert!(!is_same, "queue {index}: place {head} a second time");
                let distance = held.address.abs_diff(address);
                assert!(distance >= 2_048, "two places have the same RAM");
            }
        }
        if index == SEND {
            self.taken.push(content[HEADER..].to_vec());
        }
        self.queues[index].held.push_back(Held {
            head,
            address,
            length,
            descriptor,
            content,
        });
    }

    /// Takes a place away from the card, and checks that the driver has left it alone.
    fn give_back(&mut self, index: usize, which: usize) -> Option<Held> {
        if !self.is_live() {
            return None;
        }
        let held = self.queues[index].held.remove(which)?;
        if !self.has_scribbled {
            let place = self.queues[index].parts[0] + 16 * u64::from(held.head);
            assert_eq!(
                self.load(place, 16),
                held.descriptor,
                "a changed descriptor"
            );
        }
        let content = self.load(held.address, held.content.len());
        assert!(content == held.content, "a packet has changed on its way");
        Some(held)
    }

    /// Sends one of the packets that wait. Returns whether there was one.
    pub fn send(&mut self, which: usize) -> bool {
        let Some(held) = self.give_back(SEND, which) else {
            return false;
        };
        self.has_sent = true;
        self.sent.push(held.content[HEADER..].to_vec());
        // The card has written nothing into this place.
        self.finish(SEND, held.head.into(), 0);
        true
    }

    /// Lets a packet arrive. Returns whether there was a place for it.
    pub fn arrive(&mut self, packet: &[u8]) -> bool {
        self.arrive_at(0, packet)
    }

    /// The same, but uses another one of its places.
    pub fn arrive_at(&mut self, which: usize, packet: &[u8]) -> bool {
        let mut bytes = vec![0xc3; HEADER];
        bytes.extend_from_slice(packet);
        let length = u32::try_from(bytes.len()).unwrap();
        self.write(which, &bytes, length)
    }

    /// Writes these bytes into a place, and says how many it was.
    pub fn write(&mut self, which: usize, bytes: &[u8], length: u32) -> bool {
        let Some(held) = self.give_back(RECEIVE, which) else {
            return false;
        };
        assert!(bytes.len() <= held.length);
        // Whatever stands behind the packet is no part of it.
        let mut all = vec![0xe7; held.length];
        all[..bytes.len()].copy_from_slice(bytes);
        self.store(held.address, &all);
        self.finish(RECEIVE, held.head.into(), length);
        true
    }

    /// Writes an entry into the used ring, whether it is true or not, and interrupts.
    pub fn finish(&mut self, index: usize, head: u32, length: u32) {
        let queue = &self.queues[index];
        let entry = queue.parts[2] + 4 + 8 * u64::from(queue.finished % queue.size);
        self.store(entry, &head.to_le_bytes());
        self.store(entry + 4, &length.to_le_bytes());
        self.count(index, 1);
    }

    /// Adds to the number of finished places, whether there are any or not.
    pub fn count(&mut self, index: usize, more: u16) {
        let queue = &mut self.queues[index];
        queue.finished = queue.finished.wrapping_add(more);
        let (used, vector) = (queue.parts[2], queue.vector);
        let finished = queue.finished;
        self.store(used + 2, &finished.to_le_bytes());
        if self.has_scribbled || self.may_interrupt(index) {
            self.interrupt(vector);
        }
    }

    /// Counts so many entries of a used ring as finished, whatever stands there. Returns the
    /// packets that this means for the driver, or `None` if it must end.
    pub fn publish(&mut self, index: usize, more: u16) -> Option<Vec<Vec<u8>>> {
        let queue = self.queues[index].clone();
        let mut packets = Some(Vec::new());
        if usize::from(more) > queue.held.len() {
            packets = None;
        }
        for entry in 0..more.min(queue.size) {
            let entry = queue.finished.wrapping_add(entry) % queue.size;
            let entry = self.load(self.used_entries(index) + 8 * u64::from(entry), 8);
            let (head, length) = (number(&entry[..4]), number(&entry[4..]));
            let held = &mut self.queues[index].held;
            let which = held.iter().position(|held| u64::from(held.head) == head);
            let is_right = index == SEND || (12..=1_526).contains(&length);
            let Some(which) = which.filter(|_| is_right) else {
                packets = None;
                break;
            };
            let held = held.remove(which).unwrap();
            if index == SEND {
                self.has_sent = true;
                self.sent.push(held.content[HEADER..].to_vec());
            } else if length >= 26 {
                let packet = self.load(held.address, usize::try_from(length).unwrap());
                if let Some(packets) = &mut packets {
                    packets.push(packet[HEADER..].to_vec());
                }
            }
        }
        self.count(index, more);
        packets
    }

    /// Writes one entry of a used ring, this many places behind the next one.
    pub fn put_entry(&mut self, index: usize, ahead: u16, head: u32, length: u32) {
        let queue = &self.queues[index];
        let entry = u64::from(queue.finished.wrapping_add(ahead) % queue.size);
        let entry = self.used_entries(index) + 8 * entry;
        self.store(entry, &[head.to_le_bytes(), length.to_le_bytes()].concat());
    }

    /// Writes junk everywhere into the descriptors and the available ring, which only the driver
    /// should write.
    pub fn scribble(&mut self, junk: u8) {
        self.has_scribbled = true;
        self.junk_count = Some(u16::from_le_bytes([junk; 2]));
        for index in [RECEIVE, SEND] {
            let queue = self.queues[index].clone();
            let [descriptors, available, _] = queue.sizes();
            self.store(
                queue.parts[0],
                &vec![junk; usize::try_from(descriptors).unwrap()],
            );
            self.store(
                queue.parts[1],
                &vec![junk; usize::try_from(available).unwrap()],
            );
        }
    }

    /// Writes zeros over the flags of both available rings.
    pub fn clear_flags(&mut self) {
        for index in [RECEIVE, SEND] {
            self.store(self.queues[index].parts[1], &[0; 2]);
        }
    }

    /// Where the entries of a used ring begin.
    pub fn used_entries(&self, index: usize) -> u64 {
        self.queues[index].parts[2] + 4
    }

    /// Says in the used ring that it needs no notifications, or that it does.
    pub fn quiet(&mut self, is_quiet: bool) {
        self.looks_by_itself = is_quiet;
        for index in [RECEIVE, SEND] {
            self.store(self.queues[index].parts[2], &[u8::from(is_quiet), 0]);
        }
    }

    fn interrupt(&mut self, vector: u16) {
        let Some(entry) = self.table.get(usize::from(vector)) else {
            return;
        };
        assert!(self.is_on, "an interrupt of a card that is switched off");
        let [first, second, value, mask] = *entry;
        let address = u64::from(second) << 32 | u64::from(first);
        if mask & 1 == 0 {
            assert_eq!((address, value), MESSAGE, "the message for the interrupt");
            self.interrupts = true;
        }
    }

    fn change(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.is_live() {
            self.interrupt(self.change_vector);
        }
    }

    // What happens to the card.

    pub fn plug(&mut self, has_cable: bool) {
        if self.has_cable != has_cable {
            self.has_cable = has_cable;
            if self.offers & STATUS != 0 {
                self.change();
            }
        }
    }

    /// Says that only a reset can help.
    pub fn fail(&mut self) {
        if self.is_live() {
            self.status |= NEEDS_RESET;
            self.interrupt(self.change_vector);
        }
    }

    fn finish_reset(&mut self) {
        self.reset_at = None;
        self.status = 0;
        self.selects = [7; 2];
        self.selected = 1;
        self.accepted = 0;
        self.change_vector = 0xffff;
        self.queues = self.sizes.map(Queue::new);
        self.halves_read = [false; 2];
    }

    // Registers.

    pub fn read(&mut self, address: u64, width: Width, now: u64) -> u32 {
        if self.is_gone {
            return match width {
                Width::One => 0xff,
                Width::Two => 0xffff,
                Width::Four => u32::MAX,
            };
        }
        if let Some(junk) = self.answers_junk {
            let value = low((address ^ junk).wrapping_mul(junk) >> 7);
            return value >> (32 - 8 * u32::from(width.bytes()));
        }
        if self.reset_at.is_some_and(|due| due <= now) {
            self.finish_reset();
        }
        if let Some(place) = self.layout.common.find(address) {
            return self.read_common(place, width);
        }
        if let Some(place) = self.layout.own.find(address) {
            return self.read_own(place, width);
        }
        if let Some(place) = self.layout.table.find(address) {
            assert_eq!((width, place % 4), (Width::Four, 0));
            let place = usize::try_from(place / 4).unwrap();
            return self.table[place / 4][place % 4];
        }
        panic!("the driver reads {width:?} at {address:#x}");
    }

    fn read_common(&mut self, place: u64, width: Width) -> u32 {
        let queue = self.queues.get(usize::from(self.selected));
        if place != 20 {
            assert!(self.reset_at.is_none(), "it reads {place} during a reset");
            assert_ne!(self.resets, 0, "it reads {place} before the reset");
        }
        match (place, width) {
            (0, Width::Four) => self.selects[0],
            (4, Width::Four) => {
                assert_eq!(
                    self.status,
                    ACKNOWLEDGE | DRIVER,
                    "features come after these"
                );
                match self.selects[0] {
                    0 | 1 => {
                        let half = usize::try_from(self.selects[0]).unwrap();
                        self.halves_read[half] = true;
                        low(self.offers >> (32 * self.selects[0]))
                    }
                    _ => 0,
                }
            }
            (8, Width::Four) => self.selects[1],
            (12, Width::Four) => match self.selects[1] {
                half @ (0 | 1) => low(self.accepted >> (32 * half)),
                _ => 0,
            },
            (16, Width::Two) => self.change_vector.into(),
            (18, Width::Two) => 2,
            (20, Width::One) if self.reset_at.is_some() => (DRIVER | ACKNOWLEDGE).into(),
            (20, Width::One) => self.status.into(),
            (21, Width::One) => {
                if self.is_restless {
                    self.generation = self.generation.wrapping_add(1);
                }
                self.generation.into()
            }
            (22, Width::Two) => self.selected.into(),
            (24, Width::Two) => queue.map_or(0, |queue| queue.size).into(),
            (26, Width::Two) => queue.map_or(0xffff, |queue| queue.vector).into(),
            (28, Width::Two) => queue.is_some_and(|queue| queue.is_enabled).into(),
            (30, Width::Two) => {
                let places = self.notify_places.get(usize::from(self.selected));
                places.copied().unwrap_or(0).into()
            }
            _ => panic!("the driver reads {width:?} at {place} of the common structure"),
        }
    }

    fn read_own(&mut self, place: u64, width: Width) -> u32 {
        assert_ne!(self.status & DRIVER, 0, "it does not know the card yet");
        let has_settled = self.status & FEATURES_OK != 0;
        let features = if has_settled {
            self.accepted
        } else {
            self.offers
        };
        let has = |feature| assert_ne!(features & feature, 0, "field {place} does not exist");
        let value = match (place, width) {
            (0..6, Width::One) => {
                has(MAC);
                self.number[usize::try_from(place).unwrap()].into()
            }
            (6, Width::Two) => {
                has(STATUS);
                (self.junk & !1 | u16::from(self.has_cable)).into()
            }
            (10, Width::Two) => {
                assert_ne!(self.offers & MTU, 0);
                self.mtu.into()
            }
            _ => panic!("the driver reads {width:?} at {place} of the own structure"),
        };
        match self.renumber.take() {
            Some((0, number)) => {
                self.number = number;
                self.generation = self.generation.wrapping_add(1);
            }
            Some((count, number)) => self.renumber = Some((count - 1, number)),
            None => {}
        }
        value
    }

    pub fn write_register(&mut self, address: u64, width: Width, value: u32, now: u64) {
        if self.is_gone || self.answers_junk.is_some() {
            return;
        }
        if let Some(place) = self.layout.common.find(address) {
            return self.write_common(place, width, value, now);
        }
        if let Some(place) = self.layout.notify.find(address) {
            let index = usize::try_from(value).unwrap();
            assert_eq!(width, Width::Two);
            assert!(index < 2, "the driver notifies queue {index}");
            let right = u64::from(self.notify_places[index]) * self.notify_step;
            assert_eq!(place, right, "the register for queue {index}");
            assert!(self.is_live(), "it notifies a card that is not ready");
            return self.look(index);
        }
        if let Some(place) = self.layout.table.find(address) {
            assert_eq!((width, place % 4), (Width::Four, 0));
            let place = usize::try_from(place / 4).unwrap();
            self.table[place / 4][place % 4] = value;
            return;
        }
        panic!("the driver writes {width:?} at {address:#x}");
    }

    fn write_common(&mut self, place: u64, width: Width, value: u32, now: u64) {
        if place == 20 {
            assert_eq!(width, Width::One);
            return self.write_status(u8::try_from(value).unwrap(), now);
        }
        assert!(self.reset_at.is_none(), "it does not wait for the reset");
        assert_ne!(self.resets, 0, "the reset comes first");
        let can_set_up = self.status == ACKNOWLEDGE | DRIVER | FEATURES_OK;
        let short = u16::try_from(value);
        let vectors = self.table.len();
        let vector = |value: u16| {
            assert!(
                value == 0xffff || usize::from(value) < vectors,
                "message {value}"
            );
        };
        let refuses = self.refuses_vectors;
        match (place, width) {
            (0, Width::Four) => self.selects[0] = value,
            (8, Width::Four) => self.selects[1] = value,
            (12, Width::Four) => {
                assert_eq!(
                    self.status,
                    ACKNOWLEDGE | DRIVER,
                    "features come after these"
                );
                assert_eq!(self.halves_read, [true; 2], "it has not read all features");
                assert!(self.selects[1] < 2 || value == 0);
                if self.selects[1] < 2 {
                    let shift = 32 * self.selects[1];
                    self.accepted &= !(0xffff_ffff << shift);
                    self.accepted |= u64::from(value) << shift;
                }
            }
            (16, Width::Two) => {
                assert!(can_set_up);
                vector(short.unwrap());
                self.change_vector = if refuses { 0xffff } else { short.unwrap() };
            }
            (22, Width::Two) => self.selected = short.unwrap(),
            (24..56, _) => {
                assert!(can_set_up, "a queue comes after the features");
                self.write_queue(place, width, value);
            }
            _ => panic!("the driver writes {width:?} at {place} of the common structure"),
        }
    }

    fn write_queue(&mut self, place: u64, width: Width, value: u32) {
        let index = usize::from(self.selected);
        let most = self.sizes[index];
        let queue = &mut self.queues[index];
        assert!(!queue.is_enabled, "queue {index} is in use already");
        match (place, width) {
            (24, Width::Two) => {
                assert!(
                    value.is_power_of_two() && value <= most.into(),
                    "{value} places"
                );
                queue.size = u16::try_from(value).unwrap();
            }
            (26, Width::Two) => {
                let vectors = u32::try_from(self.table.len()).unwrap();
                assert!(value == 0xffff || value < vectors, "message {value}");
                let value = if self.refuses_vectors { 0xffff } else { value };
                queue.vector = u16::try_from(value).unwrap();
            }
            (28, Width::Two) => {
                assert_eq!(value, 1);
                queue.is_enabled = true;
                self.check_queue(index);
            }
            (32..56, Width::Four) => {
                let part = &mut queue.parts[usize::try_from((place - 32) / 8).unwrap()];
                let shift = 8 * (place % 8);
                assert!(shift == 0 || shift == 32);
                *part = *part & !(0xffff_ffff << shift) | u64::from(value) << shift;
            }
            _ => panic!("the driver writes {width:?} at {place} of the common structure"),
        }
    }

    /// Checks a queue that the driver switches on.
    fn check_queue(&self, index: usize) {
        let queue = &self.queues[index];
        let most = self.sizes[index].min(64);
        // Another number is a lie, and the driver may take any smaller one.
        let is_right = queue.size == most || !self.sizes[index].is_power_of_two();
        assert!(
            is_right,
            "queue {index}: {} places instead of {most}",
            queue.size
        );
        assert_ne!(queue.vector, 0xffff, "nobody hears of queue {index}");
        assert_ne!(self.change_vector, 0xffff, "nobody hears of changes");
        for ((start, size), unit) in queue.parts.into_iter().zip(queue.sizes()).zip([16, 2, 4]) {
            assert!(start.is_multiple_of(unit), "a ring at {start:#x}");
            let ram = self.root.server().device_pages(start);
            let count = usize::try_from(size).unwrap();
            let ram = ram.and_then(|ram| ram.get(..count));
            assert!(ram.is_some(), "a ring outside of the RAM for the card");
        }
        let all = self.queues.iter().filter(|queue| queue.is_enabled);
        let mut parts: Vec<(u64, u64)> = all
            .flat_map(|queue| queue.parts.into_iter().zip(queue.sizes()))
            .collect();
        parts.sort_unstable();
        for pair in parts.windows(2) {
            assert!(pair[0].0 + pair[0].1 <= pair[1].0, "two rings overlap");
        }
        // The used ring is empty at first.
        let used = self.root.server().device_pages(queue.parts[2]).unwrap();
        let count = usize::try_from(queue.sizes()[2]).unwrap();
        assert!(used[..count].iter().all(|byte| byte.get() == 0));
    }

    fn write_status(&mut self, status: u8, now: u64) {
        if status == 0 {
            if self.reset_at.is_none() {
                self.resets += 1;
                self.reset_at = Some(self.reset_takes.map_or(u64::MAX, |takes| now + takes));
            }
            return;
        }
        assert_ne!(self.resets, 0, "the reset comes first");
        assert!(self.reset_at.is_none(), "it does not wait for the reset");
        assert_eq!(self.status & !status, 0, "the driver takes a bit away");
        let added = status & !self.status;
        self.status = status;
        if added & FAILED != 0 {
            assert_eq!(added, FAILED);
            return;
        }
        assert_eq!(status & FAILED, 0, "it goes on after a failure");
        let steps = [
            ACKNOWLEDGE,
            ACKNOWLEDGE | DRIVER,
            ACKNOWLEDGE | DRIVER | FEATURES_OK,
            ACKNOWLEDGE | DRIVER | FEATURES_OK | DRIVER_OK,
        ];
        assert!(steps.contains(&status), "the status {status:#x}");
        assert!(added.count_ones() <= 1, "two steps at once");
        if added == FEATURES_OK {
            assert_eq!(
                self.accepted & !self.offers,
                0,
                "features that nobody offers"
            );
            if self.refuses_features {
                self.status &= !FEATURES_OK;
            }
        }
        if added == DRIVER_OK {
            assert!(self.is_on, "`pci` has not switched it on");
            assert!(self.queues.iter().all(|queue| queue.is_enabled));
            self.times_ready += 1;
        }
    }

    pub fn map(&self, address: u64) -> bool {
        self.layout.pages.contains(&address)
    }
}
