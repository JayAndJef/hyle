//! Devices on paper that can send messages, as "PCI Local Bus Specification" 3.0, section 6.8,
//! describes them. They look at every single write, because a device can want to interrupt at any
//! moment.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use pci::{Area, Registers};
use protocol::pci::{Place, Width};

/// In the command: the device may use RAM, and send messages.
pub const MASTER: u16 = 1 << 2;
/// In the command: the device answers at its registers.
const MEMORY: u16 = 1 << 1;
/// In the command: the device does not use its old line for interrupts.
const NO_LINE: u16 = 1 << 10;

/// Where the capability for one message of the settings (MSI) starts.
pub const MSI: usize = 0x50;
/// Where the capability for a table of messages (MSI-X) starts.
const TABLE: usize = 0x90;
/// Where the capability of the maker is. It has no meaning for anybody else.
const OWN: usize = 0xb0;

/// Which messages of its settings a device can send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    /// It takes addresses with 64 bits.
    pub is_long: bool,
    /// It can hold back each message.
    pub has_mask: bool,
    /// It could send so many, as a power of two.
    pub count: u8,
}

/// All eight ways in which a device can send messages of its settings, with one and with 32 of
/// them.
pub const KINDS: [Kind; 8] = {
    let mut all = [Kind {
        is_long: false,
        has_mask: false,
        count: 0,
    }; 8];
    let mut number = 0;
    while number < 8 {
        all[number].is_long = number & 1 != 0;
        all[number].has_mask = number & 2 != 0;
        all[number].count = if number & 4 != 0 { 5 } else { 0 };
        number += 1;
    }
    all
};

/// The settings of one device.
#[derive(Clone, Debug)]
pub struct Device {
    bytes: Vec<u8>,
    /// Which bits the software can change.
    changeable: Vec<u8>,
    kind: Option<Kind>,
    has_table: bool,
    /// The messages that it may send now, as the driver has asked for them. The device can
    /// interrupt between any two writes, and then both the old and the new one are good.
    pub allowed: Vec<(u64, u32)>,
    /// How often the server has written.
    pub writes: usize,
}

impl Device {
    /// A USB controller with these ways to send messages. The firmware has filled everything with
    /// values of its own, and has left the device on if it `was_on`.
    pub fn new(kind: Option<Kind>, has_table: bool, was_on: bool) -> Self {
        let mut device = Self {
            bytes: vec![0; 4_096],
            changeable: vec![0; 4_096],
            kind,
            has_table,
            allowed: Vec::new(),
            writes: 0,
        };
        device.set(0, &[0x86, 0x80, 0x31, 0x1e]);
        device.set(8, &[4, 0x30, 0x03, 0x0c]);
        device.changeable[4..6].copy_from_slice(&0x0547_u16.to_le_bytes());
        let command = if was_on { MASTER | MEMORY } else { 0 };
        device.set(4, &command.to_le_bytes());
        // The order of the list is not that of the places.
        let mut list = vec![OWN];
        list.extend(has_table.then_some(TABLE));
        list.extend(kind.map(|_| MSI));
        device.set(6, &[0x10]);
        device.set(0x34, &[u8::try_from(list[0]).unwrap()]);
        for (position, place) in list.iter().enumerate() {
            let next = list.get(position + 1).copied().unwrap_or(0);
            device.set(place + 1, &[u8::try_from(next).unwrap()]);
        }
        device.set(OWN, &[9]);
        device.set(OWN + 2, &[8, 0xaa, 0xbb, 0xcc, 0xdd, 0xee]);
        if let Some(kind) = kind {
            device.add_messages(kind, was_on);
        }
        if has_table {
            device.set(TABLE, &[0x11]);
            // Five messages, in the area 0. The firmware holds all of them back.
            let on = if was_on && kind.is_none() { 0xc0 } else { 0x40 };
            device.set(TABLE + 2, &[4, on, 0, 0x20, 0, 0, 0, 0x30, 0, 0]);
            device.changeable[TABLE + 3] = 0xc0;
        }
        device
    }

    /// Adds the capability, with values that the firmware has left.
    fn add_messages(&mut self, kind: Kind, was_on: bool) {
        let control = u16::from(was_on)
            | u16::from(kind.count) << 1
            // The firmware has let it use all of them.
            | u16::from(kind.count) << 4
            | u16::from(kind.is_long) << 7
            | u16::from(kind.has_mask) << 8;
        self.set(MSI, &[5]);
        self.set(MSI + 2, &control.to_le_bytes());
        self.changeable[MSI + 2] = 0x71;
        self.set(MSI + 4, &0xfeed_c0dc_u32.to_le_bytes());
        self.changeable[MSI + 4..MSI + 8].copy_from_slice(&[0xfc, 0xff, 0xff, 0xff]);
        if kind.is_long {
            self.set(MSI + 8, &0x12_3456_u32.to_le_bytes());
            self.changeable[MSI + 8..MSI + 12].fill(0xff);
        }
        let value = self.value_place();
        self.set(value, &[0x66, 0x77]);
        self.changeable[value..value + 2].fill(0xff);
        if kind.has_mask {
            // A bit for each message that it could send. The rest is reserved.
            let bits = u32::try_from((1_u64 << (1 << kind.count)) - 1).unwrap();
            self.set(value + 4, &bits.to_le_bytes());
            self.changeable[value + 4..value + 8].copy_from_slice(&bits.to_le_bytes());
        } else {
            // Here, something else begins, which the server must not touch.
            self.set(value + 4, &[0x5a; 8]);
        }
    }

    fn set(&mut self, place: usize, bytes: &[u8]) {
        self.bytes[place..place + bytes.len()].copy_from_slice(bytes);
    }

    /// The device has disappeared, and every read gives ones.
    pub fn disappear(&mut self) {
        self.bytes.fill(0xff);
        self.changeable.fill(0);
        self.kind = None;
        self.has_table = false;
    }

    /// The driver, the firmware or the user changes bits that hold messages back.
    pub fn hold_back(&mut self) {
        if self.kind.is_some_and(|kind| kind.has_mask) {
            let place = self.value_place() + 4;
            self.bytes[place] |= 1;
        }
        if self.has_table {
            self.bytes[TABLE + 3] |= 0x40;
        }
    }

    fn half(&self, place: usize) -> u16 {
        u16::from_le_bytes([self.bytes[place], self.bytes[place + 1]])
    }

    fn word(&self, place: usize) -> u32 {
        u32::from(self.half(place)) | u32::from(self.half(place + 2)) << 16
    }

    /// Where the value of the message is.
    fn value_place(&self) -> usize {
        let is_long = self.kind.is_some_and(|kind| kind.is_long);
        MSI + if is_long { 12 } else { 8 }
    }

    /// Returns whether it may use RAM.
    pub fn uses_ram(&self) -> bool {
        self.half(4) & MASTER != 0
    }

    /// Returns whether it answers at its registers.
    pub fn answers(&self) -> bool {
        self.half(4) & MEMORY != 0
    }

    /// Returns whether it can send messages from its table.
    pub fn uses_table(&self) -> bool {
        self.uses_ram() && self.has_table && self.half(TABLE + 2) & 0xc000 == 0x8000
    }

    /// Returns whether the way with the table is on, also if everything is held back.
    fn table_is_on(&self) -> bool {
        self.has_table && self.half(TABLE + 2) & 0x8000 != 0
    }

    /// Returns whether the way with the settings is on, also if the message is held back.
    fn message_is_on(&self) -> bool {
        self.kind.is_some() && self.half(MSI + 2) & 1 != 0
    }

    /// Returns the messages that it can send from its settings: the first address and value, and
    /// how many.
    pub fn message(&self) -> Option<(u64, u32, u32)> {
        let kind = self.kind?;
        let control = self.half(MSI + 2);
        if !self.uses_ram() || control & 1 == 0 {
            return None;
        }
        let value = self.value_place();
        // Bit 0 holds the first one back.
        if kind.has_mask && self.word(value + 4) & 1 != 0 {
            return None;
        }
        let upper = if kind.is_long { self.word(MSI + 8) } else { 0 };
        let address = u64::from(upper) << 32 | u64::from(self.word(MSI + 4));
        Some((address, self.half(value).into(), 1 << (control >> 4 & 7)))
    }

    /// Returns whether an interrupt can arrive on the old line.
    pub fn uses_line(&self) -> bool {
        self.half(4) & NO_LINE == 0 && !self.table_is_on() && !self.message_is_on()
    }

    /// Returns whether nothing of the device can reach anybody.
    pub fn is_off(&self) -> bool {
        !self.uses_ram() && !self.uses_line()
    }

    /// Returns all settings, to compare them.
    pub fn all(&self) -> Vec<u8> {
        self.bytes.clone()
    }

    /// Notices everything that no careful server does.
    fn check(&self) {
        assert!(
            !(self.table_is_on() && self.message_is_on()),
            "both ways are on, which is forbidden"
        );
        if let Some((address, value, count)) = self.message() {
            assert_eq!(count, 1, "the device can send more than one message");
            assert!(
                self.allowed.contains(&(address, value)),
                "the device can send {value:#x} to {address:#x}, and may send {:x?}",
                self.allowed
            );
        }
    }

    /// Takes a write.
    fn write(&mut self, start: usize, bytes: &[u8]) {
        self.writes += 1;
        let before = self.bytes.clone();
        for (place, byte) in (start..).zip(bytes) {
            let bits = self.changeable[place];
            // The bits of the status become 0 when somebody writes a 1.
            let kept = if place == 7 { !byte } else { 0xff };
            self.bytes[place] = self.bytes[place] & !bits & kept | byte & bits;
        }
        if start >= 0x40 {
            // Whoever writes there must know what is there. Zeros for reserved bits are good.
            for (place, byte) in (start..).zip(bytes) {
                let is_known = self.changeable[place] != 0 || *byte == before[place] || *byte == 0;
                assert!(is_known, "nobody may write {byte:#x} to {place:#x}");
                let is_other = self.changeable[place] == 0 && before[place] == 0x5a;
                assert!(!is_other, "{place:#x} does not belong to the messages");
            }
        }
        self.check();
    }
}

/// All devices, on the bus 0.
#[derive(Clone, Debug, Default)]
pub struct Paper(pub Rc<RefCell<BTreeMap<u16, Device>>>);

/// A part of the settings that is reachable.
#[derive(Debug)]
pub struct Window {
    paper: Paper,
    first: u16,
}

impl Area for Paper {
    type Registers = Window;

    fn open(&mut self, first: Place, _count: u16) -> Option<Window> {
        Some(Window {
            paper: self.clone(),
            first: first.0,
        })
    }

    fn close(&mut self, registers: Window) {
        drop(registers);
    }

    fn wait(&mut self) {}
}

impl Window {
    fn find(&self, place: u32, width: Width) -> (u16, usize) {
        assert!(place.is_multiple_of(width.bytes().into()), "{place:#x}");
        let device = self.first + u16::try_from(place / 4_096).unwrap();
        (device, usize::try_from(place % 4_096).unwrap())
    }
}

impl Registers for Window {
    fn read(&self, place: u32, width: Width) -> u32 {
        let (device, start) = self.find(place, width);
        let count = usize::from(width.bytes());
        let devices = self.paper.0.borrow();
        let mut value = [0; 4];
        match devices.get(&device) {
            Some(device) => value[..count].copy_from_slice(&device.bytes[start..start + count]),
            None => value[..count].fill(0xff),
        }
        u32::from_le_bytes(value)
    }

    fn write(&self, place: u32, width: Width, value: u32) {
        let (device, start) = self.find(place, width);
        let count = usize::from(width.bytes());
        if let Some(device) = self.paper.0.borrow_mut().get_mut(&device) {
            device.write(start, &value.to_le_bytes()[..count]);
        }
    }
}
