//! A computer on paper: the settings of its PCI devices, as the rules for PCI Express describe
//! them. It notices what no careful server does, and then the test fails.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use pci::{Area, Registers};
use protocol::pci::{Place, Width};

/// How many bytes of settings a device has.
const SIZE: usize = 4_096;
/// The place of the command, which switches parts of the device on.
pub const COMMAND: usize = 0x04;
/// The place of the status. Its upper bits become 0 when a 1 is written to them.
const STATUS: usize = 0x06;
/// The place of the first address of registers.
const BARS: usize = 0x10;
/// In the command: the device answers at its ports.
pub const PORTS: u16 = 1 << 0;
/// In the command: the device answers at its registers.
pub const MEMORY: u16 = 1 << 1;
/// In the command: the device may use RAM, and send messages.
pub const MASTER: u16 = 1 << 2;
/// In the command: the device does not use its old line for interrupts.
pub const NO_LINE: u16 = 1 << 10;
/// More reads than any search needs. A server that goes on after them never ends.
const MANY: usize = 3_000_000;

/// One of the up to six areas with registers.
#[derive(Clone, Copy, Debug)]
pub enum Bar {
    /// Ports instead of memory.
    Ports(u32, u32),
    /// An address with 32 bits, and the size.
    Short(u32, u64),
    /// An address with 64 bits, and the size. It takes the next place too.
    Long(u64, u64),
}

/// The settings of one device, or of one function of it.
#[derive(Clone, Debug)]
pub struct Function {
    /// What the server reads.
    bytes: Vec<u8>,
    /// Which bits it can change.
    changeable: Vec<u8>,
    /// How many milliseconds something is on its way after the device was switched off.
    pub is_busy_for: u32,
}

impl Function {
    /// A device without areas and capabilities.
    pub fn new(maker: u16, model: u16, class: u32) -> Self {
        let mut function = Self {
            bytes: vec![0; SIZE],
            changeable: vec![0; SIZE],
            is_busy_for: 0,
        };
        function.set(0, &maker.to_le_bytes());
        function.set(2, &model.to_le_bytes());
        // The revision comes before the three bytes of the class.
        function.set(8, &(class << 8 | 0x17).to_le_bytes());
        function.allow(COMMAND, &0x0547_u16.to_le_bytes());
        // The number of the line belongs to the software.
        function.allow(0x3c, &[0xff]);
        function
    }

    /// A bridge to this bus.
    pub fn bridge(behind: u8) -> Self {
        let mut function = Self::new(0x8086, 0x3420, 0x06_0400);
        function.set(0x0e, &[1]);
        function.set(0x18, &[0, behind, 0xff]);
        function
    }

    /// A bridge without a bus of its own, such as the one to the processor.
    pub fn host() -> Self {
        Self::new(0x8086, 0x29c0, 0x06_0000)
    }

    /// Says that the device has more functions than this one.
    pub fn with_others(mut self) -> Self {
        self.bytes[0x0e] |= 0x80;
        self
    }

    /// Sets the command, as the firmware has left it.
    pub fn with_command(mut self, command: u16) -> Self {
        self.set(COMMAND, &command.to_le_bytes());
        self
    }

    /// Adds an area with registers.
    pub fn with_bar(mut self, number: usize, bar: Bar) -> Self {
        let place = BARS + 4 * number;
        match bar {
            Bar::Ports(address, size) => {
                self.set(place, &(address | 1).to_le_bytes());
                self.allow(place, &(!(size - 1) & !3).to_le_bytes());
            }
            Bar::Short(address, size) => {
                let mask = u32::try_from(!(size - 1) & 0xffff_fff0).unwrap();
                self.set(place, &address.to_le_bytes());
                self.allow(place, &mask.to_le_bytes());
            }
            Bar::Long(address, size) => {
                // 4 says that it has 64 bits, and 8 that reading changes nothing.
                self.set(place, &(address | 0xc).to_le_bytes());
                self.allow(place, &(!(size - 1) & !0xf).to_le_bytes());
            }
        }
        self
    }

    /// Adds a capability at `place`, whose successor is at `next`.
    pub fn with_capability(mut self, place: u8, id: u8, next: u8, rest: &[u8]) -> Self {
        self.bytes[STATUS] |= 0x10;
        if self.bytes[0x34] == 0 {
            self.bytes[0x34] = place;
        }
        self.set(place.into(), &[id, next]);
        self.set(usize::from(place) + 2, rest);
        self
    }

    /// Adds the capability for interrupts as messages, with a table for `count` of them in
    /// area 1.
    pub fn with_messages(self, place: u8, next: u8, count: u16) -> Self {
        let [low, high] = (count - 1).to_le_bytes();
        let mut function =
            self.with_capability(place, 0x11, next, &[low, high, 1, 0, 0, 0, 1, 8, 0, 0]);
        function.allow(usize::from(place) + 2, &0xc000_u16.to_le_bytes());
        function
    }

    /// Adds the older way to send interrupts as messages, which the firmware has left on.
    pub fn with_old_messages(self, place: u8, next: u8) -> Self {
        let mut function = self.with_capability(place, 0x05, next, &[1, 0, 0, 0, 0xe0, 0xfe]);
        function.allow(usize::from(place) + 2, &[0x71]);
        function
    }

    /// Adds the capability of PCI Express, which says whether something is on its way.
    pub fn with_express(self, place: u8, next: u8) -> Self {
        let mut function = self.with_capability(place, 0x10, next, &[2, 0]);
        // The control of the device can be changed, and its status is behind it.
        function.allow(usize::from(place) + 8, &[0xff, 0x7f]);
        function
    }

    /// Changes bytes, as the device or the firmware does.
    pub fn set(&mut self, place: usize, bytes: &[u8]) {
        self.bytes[place..place + bytes.len()].copy_from_slice(bytes);
    }

    /// Says which bits the software can change.
    fn allow(&mut self, place: usize, bits: &[u8]) {
        self.changeable[place..place + bits.len()].copy_from_slice(bits);
    }

    /// Returns 2 bytes.
    fn half(&self, place: usize) -> u16 {
        u16::from_le_bytes([self.bytes[place], self.bytes[place + 1]])
    }

    /// Returns the command.
    pub fn command(&self) -> u16 {
        self.half(COMMAND)
    }

    /// Returns the place of a capability. The lists of careless makers can go in a circle.
    fn capability(&self, id: u8) -> Option<usize> {
        if self.bytes[STATUS] & 0x10 == 0 {
            return None;
        }
        let mut place = usize::from(self.bytes[0x34] & 0xfc);
        for _ in 0..48 {
            if place < 0x40 {
                return None;
            }
            if self.bytes[place] == id {
                return Some(place);
            }
            place = usize::from(self.bytes[place + 1] & 0xfc);
        }
        None
    }

    /// Returns whether the device can use RAM.
    pub fn uses_ram(&self) -> bool {
        self.command() & MASTER != 0
    }

    /// Returns whether an interrupt can arrive as a message from the new table.
    pub fn sends_messages(&self) -> bool {
        let control = self.capability(0x11).map_or(0, |at| self.half(at + 2));
        self.uses_ram() && control & 0xc000 == 0x8000
    }

    /// Returns whether an interrupt can arrive in any other way: on the old line, which no
    /// device uses after it was told to send messages, or as a message of the older kind.
    pub fn interrupts_otherwise(&self) -> bool {
        let new = self.capability(0x11).map_or(0, |at| self.half(at + 2)) & 0x8000 != 0;
        let old = self.capability(0x05).map_or(0, |at| self.half(at + 2)) & 1 != 0;
        (self.command() & NO_LINE == 0 && !new && !old) || (old && self.uses_ram())
    }

    /// Returns whether the device is switched off, as the page describes it.
    pub fn is_off(&self) -> bool {
        !self.uses_ram() && !self.sends_messages() && !self.interrupts_otherwise()
    }

    /// Returns whether it answers at its registers.
    pub fn answers(&self) -> bool {
        self.command() & MEMORY != 0
    }

    /// Returns which bit of the command lets the device answer at the address that is here.
    fn answered_through(&self, place: usize) -> u16 {
        let start = place & !3;
        let is_second_half = start > BARS && self.bytes[start - 4] & 7 == 4;
        if !is_second_half && self.bytes[start] & 1 != 0 {
            PORTS
        } else {
            MEMORY
        }
    }

    /// Returns all bytes, to compare them.
    pub fn all(&self) -> Vec<u8> {
        self.bytes.clone()
    }
}

/// What the computer consists of.
#[derive(Debug, Default)]
pub struct Machine {
    /// The devices, by their places.
    pub functions: BTreeMap<u16, Function>,
    /// The first bus that lies in the area.
    pub first_bus: u16,
    /// How many there are.
    pub bus_count: u16,
    /// How often the server has read since somebody has set this to 0.
    pub reads: usize,
    /// How often it has written.
    pub writes: usize,
    /// The last register that it has read.
    pub last_read: Option<(u16, u32, u16)>,
    /// How many milliseconds it has waited.
    pub waited: u32,
    /// How many windows are open.
    pub open: usize,
    /// How many more windows can be opened. `None` for any number.
    pub can_open: Option<usize>,
    /// Buses whose settings cannot be reached.
    pub unreachable: BTreeSet<u16>,
}

/// The way of the server to the computer.
#[derive(Clone, Debug)]
pub struct Shared(pub Rc<RefCell<Machine>>);

/// A part of the area that is reachable.
#[derive(Debug)]
pub struct Window {
    machine: Shared,
    first: u16,
    count: u16,
}

impl Area for Shared {
    type Registers = Window;

    fn open(&mut self, first: Place, count: u16) -> Option<Window> {
        assert!([1, 256].contains(&count), "it opens a device or a bus");
        let mut machine = self.0.borrow_mut();
        let bus = first.0 / 256;
        let end = machine.first_bus + machine.bus_count;
        assert!(
            (machine.first_bus..end).contains(&bus),
            "bus {bus} is not in the area"
        );
        assert!(count == 1 || first.0.is_multiple_of(256));
        if machine.unreachable.contains(&bus) || machine.can_open == Some(0) {
            return None;
        }
        machine.can_open = machine.can_open.map(|count| count - 1);
        machine.open += 1;
        drop(machine);
        Some(Window {
            machine: self.clone(),
            first: first.0,
            count,
        })
    }

    fn close(&mut self, registers: Window) {
        self.0.borrow_mut().open -= 1;
        drop(registers);
    }

    fn wait(&mut self) {
        let mut machine = self.0.borrow_mut();
        machine.waited += 1;
        assert!(machine.waited < 100_000, "it waits for ever");
        for function in machine.functions.values_mut() {
            if !function.uses_ram() {
                function.is_busy_for = function.is_busy_for.saturating_sub(1);
            }
        }
    }
}

impl Window {
    /// Returns the place of a device, and the place in its settings.
    fn find(&self, place: u32, width: Width) -> (u16, usize) {
        let bytes = u32::from(width.bytes());
        assert!(place.is_multiple_of(bytes), "{place:#x} is not aligned");
        assert!(
            place < u32::from(self.count) * 4_096,
            "{place:#x} is behind"
        );
        let device = self.first + u16::try_from(place / 4_096).unwrap();
        (device, usize::try_from(place % 4_096).unwrap())
    }
}

impl Registers for Window {
    fn read(&self, place: u32, width: Width) -> u32 {
        let (device, start) = self.find(place, width);
        let mut machine = self.machine.0.borrow_mut();
        machine.reads += 1;
        assert!(machine.reads < MANY, "the server reads for ever");
        let short = u32::try_from(start).unwrap();
        machine.last_read = Some((device, short, width.bytes()));
        let count = usize::from(width.bytes());
        let mut value = [0; 4];
        let Some(function) = machine.functions.get(&device) else {
            value[..count].fill(0xff);
            return u32::from_le_bytes(value);
        };
        value[..count].copy_from_slice(&function.bytes[start..start + count]);
        // The status of a device that has something on its way.
        if let Some(express) = function.capability(0x10) {
            let status = express + 0x0a;
            if function.is_busy_for > 0 && (start..start + count).contains(&status) {
                value[status - start] |= 0x20;
            }
        }
        u32::from_le_bytes(value)
    }

    fn write(&self, place: u32, width: Width, value: u32) {
        let (device, start) = self.find(place, width);
        let mut machine = self.machine.0.borrow_mut();
        machine.writes += 1;
        let Some(function) = machine.functions.get_mut(&device) else {
            return;
        };
        let command = function.command();
        let count = usize::from(width.bytes());
        for (place, byte) in (start..start + count).zip(value.to_le_bytes()) {
            let bits = function.changeable[place];
            let new = function.bytes[place] & !bits | byte & bits;
            let answers = (BARS..BARS + 24).contains(&place)
                && command & function.answered_through(place) != 0;
            assert!(
                !answers || new == function.bytes[place],
                "registers move while the device answers there"
            );
            function.bytes[place] = new;
            if place == STATUS + 1 {
                function.bytes[place] &= !(byte & 0xf9);
            }
        }
    }
}
