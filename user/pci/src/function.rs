//! The settings of one device, and what the server does with them.
//!
//! PCI calls this a function, because one device can have up to eight, each with settings of its
//! own. All numbers here come from the PCI Express Base Specification, chapter 7.
//!
//! **Nothing here trusts the device.** One that has disappeared answers every read with ones. A
//! damaged one can have a list of capabilities that goes round in a circle.

use protocol::pci::{AREAS, NO_MESSAGES, SETTINGS_SIZE, Setting, Width};
use protocol::{Argument, Error};

use crate::area::Registers;

/// The register with the maker, and the model above it.
const KIND: u32 = 0x00;
/// What the device may do, with the bits below.
const COMMAND: u32 = 0x04;
/// What the device can do. Bit 4 says that it has a list of capabilities.
const STATUS: u32 = 0x06;
/// The revision, and the class above it.
const CLASS: u32 = 0x08;
/// The layout of the settings. Bit 7 says that there are more functions.
const LAYOUT: u32 = 0x0e;
/// The first of the six registers with addresses.
const FIRST_AREA: u32 = 0x10;
/// For a bridge, the number of the bus behind it.
const BUS_BEHIND: u32 = 0x19;
/// Where the list of capabilities starts.
const FIRST_CAPABILITY: u32 = 0x34;

/// `COMMAND`: the areas with memory answer.
const MEMORY: u32 = 1 << 1;
/// `COMMAND`: the areas with ports answer.
const PORTS: u32 = 1 << 0;
/// `COMMAND`: the device may use RAM, and send interrupts as messages.
const USE_RAM: u32 = 1 << 2;
/// `COMMAND`: the device does not use its line for interrupts.
const NO_LINE: u32 = 1 << 10;

/// The capability for interrupts as messages, in its older form (MSI).
const OLD_MESSAGES: u8 = 0x05;
/// The capability of PCI Express itself.
const EXPRESS: u8 = 0x10;
/// The capability for interrupts as messages from a table (MSI-X).
const MESSAGES: u8 = 0x11;

/// In both capabilities for messages, where the register is that switches them on.
const MESSAGE_CONTROL: u32 = 2;
/// The bit for that in `OLD_MESSAGES`.
const OLD_ENABLE: u32 = 1 << 0;
/// In `OLD_MESSAGES`, the bits that let the device use several messages. 0 means one.
const OLD_SEVERAL: u32 = 0b111 << 4;
/// In `OLD_MESSAGES`, the bit that says that an address has 64 bits.
const OLD_IS_LONG: u32 = 1 << 7;
/// In `OLD_MESSAGES`, the bit that says that messages can be held back one by one.
const OLD_HAS_MASK: u32 = 1 << 8;
/// In `OLD_MESSAGES`, where the address is. If it has 64 bits, its upper half follows. Then
/// come the value, and the bits that hold messages back, with 4 bytes for each.
const OLD_ADDRESS: u32 = 4;
/// Among the bits that hold messages back, the one for the first message.
const OLD_HOLD_BACK: u32 = 1 << 0;
/// The bit for that in `MESSAGES`.
const ENABLE: u32 = 1 << 15;
/// In `MESSAGES`, the bit that holds back all messages.
const HOLD_BACK: u32 = 1 << 14;

/// In `EXPRESS`, where the register is that says what the device is doing.
const EXPRESS_STATUS: u32 = 0x0a;
/// The bit in it that says that something is still on its way.
const ON_ITS_WAY: u32 = 1 << 5;

/// The first byte where a capability can be. Before it are the settings that every device has.
const FIRST_PLACE: u32 = 0x40;
/// How many capabilities fit between there and byte 256. A longer list goes round in a circle.
const MOST_CAPABILITIES: u32 = 48;

/// How often the server lets a millisecond pass until the device is quiet.
const PATIENCE: u32 = 100;

/// The kind of all bridges, the highest byte of the class.
const BRIDGES: u32 = 0x06;

/// What an area of a device consists of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AreaKind {
    /// Memory, with an address of 32 bits.
    Short,
    /// Memory, with an address of 64 bits, which also takes the next register.
    Long,
    /// Ports, or something that PCI does not define.
    Other,
}

impl AreaKind {
    /// Reads the lowest bits of the register.
    const fn of(register: u32) -> Self {
        match register & 0b111 {
            // 0b010 meant an address below 1 MiB, long ago.
            0b000 | 0b010 => Self::Short,
            0b100 => Self::Long,
            _ => Self::Other,
        }
    }
}

/// The settings of one device, somewhere among those that are reachable.
#[derive(Debug)]
pub struct Function<'a, R> {
    /// What is reachable.
    settings: &'a R,
    /// Where those of this device start.
    start: u32,
}

impl<'a, R: Registers> Function<'a, R> {
    /// The device at the first place.
    pub const fn first(settings: &'a R) -> Self {
        Self { settings, start: 0 }
    }

    /// The device whose place is `number` after the first one.
    pub fn at(settings: &'a R, number: u8) -> Self {
        let size = u32::try_from(SETTINGS_SIZE).unwrap_or(0);
        Self {
            settings,
            // At most 1 MiB.
            start: u32::from(number) * size,
        }
    }

    /// Reads what a driver has asked for.
    pub fn read(&self, setting: Setting) -> u32 {
        self.get(setting.first().into(), setting.width())
    }

    /// Reads a register. `place` is below 4,096.
    fn get(&self, place: u32, width: Width) -> u32 {
        self.settings.read(self.start + place, width)
    }

    /// Reads one byte.
    fn get_byte(&self, place: u32) -> u8 {
        let [byte, ..] = self.get(place, Width::One).to_le_bytes();
        byte
    }

    /// Writes a register.
    fn set(&self, place: u32, width: Width, value: u32) {
        self.settings.write(self.start + place, width, value);
    }

    /// Returns the maker and the model, or `None` if there is no device.
    pub fn kind(&self) -> Option<(u16, u16)> {
        let [a, b, c, d] = self.get(KIND, Width::Four).to_le_bytes();
        let (maker, model) = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
        // Nobody has the number 0 either.
        (maker != u16::MAX && maker != 0).then_some((maker, model))
    }

    /// Returns the class, in 24 bits.
    pub fn class(&self) -> u32 {
        self.get(CLASS, Width::Four) >> 8
    }

    /// Returns whether the same device has more functions.
    pub fn has_more(&self) -> bool {
        self.get_byte(LAYOUT) & 0x80 != 0
    }

    /// Returns whether this is a bridge of any kind.
    pub fn is_bridge(&self) -> bool {
        self.class() >> 16 == BRIDGES || self.get_byte(LAYOUT) & 0x7f != 0
    }

    /// Returns the number of the bus behind a bridge, as the firmware has set it. `None` if there
    /// can be none.
    pub fn bus_behind(&self) -> Option<u8> {
        // 1 is the layout of a bridge to another PCI bus, and 2 that of one for old cards of
        // laptops. Both have the number at the same place.
        matches!(self.get_byte(LAYOUT) & 0x7f, 1 | 2).then(|| self.get_byte(BUS_BEHIND))
    }

    /// Returns the address and the size of an area. Both are 0 if it has none of memory. For a
    /// moment, no register of the device answers.
    pub fn area(&self, number: u8) -> (u64, u64) {
        let nothing = (0, 0);
        let mut current = 0;
        while current < AREAS {
            let place = FIRST_AREA + 4 * u32::from(current);
            let kind = AreaKind::of(self.get(place, Width::Four));
            let count = if kind == AreaKind::Long { 2 } else { 1 };
            if current == number {
                let is_whole = current + count <= AREAS;
                return match kind {
                    AreaKind::Short => self.measure(place, false),
                    AreaKind::Long if is_whole => self.measure(place, true),
                    _ => nothing,
                };
            }
            // If the number is that of the second half, the next step is already behind it.
            current += count;
        }
        nothing
    }

    /// Measures an area whose first register is at `place`: the device keeps only those bits of
    /// an address that it can choose.
    fn measure(&self, place: u32, is_long: bool) -> (u64, u64) {
        let command = self.get(COMMAND, Width::Two);
        // Otherwise, its registers would lie over other memory with the address in between.
        self.set(COMMAND, Width::Two, command & !(MEMORY | PORTS));
        let halves = if is_long { 2 } else { 1 };
        let places = [place, place + 4];
        let (mut address, mut mask) = (0, 0);
        for (half, place) in places.into_iter().take(halves).enumerate() {
            let shift = if half == 0 { 0 } else { 32 };
            let before = self.get(place, Width::Four);
            self.set(place, Width::Four, u32::MAX);
            let kept = self.get(place, Width::Four);
            self.set(place, Width::Four, before);
            address |= u64::from(before) << shift;
            mask |= u64::from(kept) << shift;
        }
        self.set(COMMAND, Width::Two, command);
        // The lowest four bits say what kind of memory it is.
        let (address, mask) = (address & !0xf, mask & !0xf);
        // The lowest bit that the device keeps, or 0 without any.
        let size = mask.isolate_lowest_one();
        if size == 0 { (0, 0) } else { (address, size) }
    }

    /// Returns where a capability starts, if the device has it.
    fn capability(&self, wanted: u8) -> Option<u32> {
        if self.get(STATUS, Width::Two) & 1 << 4 == 0 {
            return None;
        }
        let mut place = self.next_capability(FIRST_CAPABILITY);
        for _ in 0..MOST_CAPABILITIES {
            if place < FIRST_PLACE {
                return None;
            }
            if self.get_byte(place) == wanted {
                return Some(place);
            }
            place = self.next_capability(place + 1);
        }
        None
    }

    /// Reads where the next capability starts. The lowest two bits mean nothing, and the result
    /// is below 256.
    fn next_capability(&self, place: u32) -> u32 {
        u32::from(self.get_byte(place) & !0b11)
    }

    /// Changes the register that switches one kind of messages on.
    fn change_messages(&self, capability: u8, off: u32, on: u32) {
        if let Some(place) = self.capability(capability) {
            let control = self.get(place + MESSAGE_CONTROL, Width::Two);
            let changed = control & !off | on;
            self.set(place + MESSAGE_CONTROL, Width::Two, changed);
        }
    }

    /// Keeps the device from using RAM and from interrupting. Its registers go on answering.
    pub fn switch_off(&self) {
        // This first: it stops everything, and the rest is only for later.
        let command = self.get(COMMAND, Width::Two);
        self.set(COMMAND, Width::Two, command & !USE_RAM | NO_LINE);
        self.change_messages(MESSAGES, ENABLE, 0);
        self.change_messages(OLD_MESSAGES, OLD_ENABLE, 0);
    }

    /// Lets the areas with memory answer.
    pub fn let_registers_answer(&self) {
        let command = self.get(COMMAND, Width::Two);
        self.set(COMMAND, Width::Two, command | MEMORY);
    }

    /// Lets the device use RAM and send messages from its table (MSI-X).
    ///
    /// # Errors
    /// [`NO_MESSAGES`] if it has no such table. Nothing has changed then.
    pub fn switch_on(&self) -> Result<(), Error> {
        self.capability(MESSAGES).ok_or(NO_MESSAGES)?;
        self.change_messages(OLD_MESSAGES, OLD_ENABLE, 0);
        self.change_messages(MESSAGES, HOLD_BACK, ENABLE);
        self.let_work();
        Ok(())
    }

    /// Lets the device use RAM and send this one message (MSI).
    ///
    /// # Errors
    /// Nothing has changed then. In this order:
    /// - [`Error::InvalidArgument`] with [`Argument::Word1`] if the device has only 32 bits for
    ///   the address, and these are not enough.
    /// - [`NO_MESSAGES`] if it cannot send messages in this way.
    pub fn switch_on_with(&self, address: u64, value: u16) -> Result<(), Error> {
        let place = self.capability(OLD_MESSAGES).ok_or(NO_MESSAGES)?;
        let control = self.get(place + MESSAGE_CONTROL, Width::Two);
        let is_long = control & OLD_IS_LONG != 0;
        let [a, b, c, d, upper @ ..] = address.to_le_bytes();
        let (lower, upper) = (u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes(upper));
        if upper != 0 && !is_long {
            return Err(Error::InvalidArgument(Argument::Word1));
        }

        self.change_messages(MESSAGES, ENABLE, 0);
        // Off meanwhile. Otherwise the device could send one half of the old message and one of
        // the new.
        self.change_messages(OLD_MESSAGES, OLD_ENABLE | OLD_SEVERAL, 0);
        let mut next = place + OLD_ADDRESS;
        self.set(next, Width::Four, lower);
        if is_long {
            next += 4;
            self.set(next, Width::Four, upper);
        }
        next += 4;
        self.set(next, Width::Two, value.into());
        if control & OLD_HAS_MASK != 0 {
            next += 4;
            let held_back = self.get(next, Width::Four);
            self.set(next, Width::Four, held_back & !OLD_HOLD_BACK);
        }
        self.change_messages(OLD_MESSAGES, 0, OLD_ENABLE);
        self.let_work();
        Ok(())
    }

    /// Lets the device use RAM, which its messages need too, and switches its old line off.
    fn let_work(&self) {
        let command = self.get(COMMAND, Width::Two);
        self.set(COMMAND, Width::Two, command | USE_RAM | NO_LINE | MEMORY);
    }

    /// Waits until nothing is on its way any more, if the device can say that. `wait` lets a
    /// millisecond pass.
    pub fn wait_until_quiet(&self, mut wait: impl FnMut()) {
        let Some(place) = self.capability(EXPRESS) else {
            return;
        };
        for _ in 0..PATIENCE {
            let is_busy = self.get(place + EXPRESS_STATUS, Width::Two) & ON_ITS_WAY != 0;
            // A device that has disappeared answers with ones, and nothing of it is on its way.
            if !is_busy || self.kind().is_none() {
                return;
            }
            wait();
        }
    }
}
