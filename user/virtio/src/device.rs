//! Getting a virtio device ready, in the modern form of virtio (version 1), as sections 3.1.1 and
//! 4.1.5.1 of the specification say.
//!
//! A driver calls the functions of [`Device`] in this order:
//!
//! 1. [`begin_reset`](Device::begin_reset), and [`is_reset`](Device::is_reset) until that is true.
//! 2. [`greet`](Device::greet), which says what the device can do.
//! 3. [`agree`](Device::agree) on some of it.
//! 4. [`switch_on`](Device::switch_on). From here on, the device can use RAM. Nothing that an older
//!    driver has started can do so any more.
//! 5. [`queue_size`](Device::queue_size) and [`add_queue`](Device::add_queue) for each queue.
//! 6. [`begin`](Device::begin).

use protocol::pci::Width;

use crate::hardware::Hardware;
use crate::layout::{COMMON_SIZE, Kind, Layout, MESSAGE_SIZE, Structure};
use crate::registers::Registers;
use crate::trouble::Trouble;

/// Feature: virtio of version 1 or later.
pub const VERSION_1: u64 = 1 << 32;
/// Feature: the addresses that the device uses are translated, or limited.
pub const ACCESS_PLATFORM: u64 = 1 << 33;

/// The common structure: which 32 bits of the features `OFFERED` shows.
const OFFERED_SELECT: u64 = 0;
/// Features that the device has.
const OFFERED: u64 = 4;
/// Which 32 bits of the features go into `ACCEPTED`.
const ACCEPTED_SELECT: u64 = 8;
/// Features that the driver uses.
const ACCEPTED: u64 = 12;
/// Which message reports that the settings of the device have changed.
const CHANGE_MESSAGE: u64 = 16;
/// How far the driver is, with the bits below. Writing 0 resets the device.
const STATUS: u64 = 20;
/// A number that changes together with the settings of the device.
const GENERATION: u64 = 21;
/// Which queue the registers from here on mean.
const QUEUE_SELECT: u64 = 22;
/// How many descriptors the queue has.
const QUEUE_SIZE: u64 = 24;
/// Which message reports that the device has finished something in the queue.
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

/// How often the driver reads the settings of the device, until they stay the same meanwhile.
const TRIES: u32 = 8;

/// Where the device finds the parts of a queue.
#[derive(Clone, Copy, Debug)]
pub struct Addresses {
    /// The descriptors.
    pub descriptors: u64,
    /// The available ring.
    pub available: u64,
    /// The used ring.
    pub used: u64,
}

/// How to tell the device that there is something new in a queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notify {
    /// The register.
    address: u64,
    /// The number of the queue.
    queue: u16,
}

/// A virtio device.
#[derive(Debug)]
pub struct Device<H: Hardware> {
    /// Its settings and registers.
    hardware: H,
    /// What it must be.
    kind: Kind,
    /// Where the registers are, once the driver has found them.
    layout: Option<Layout>,
    /// Those that are mapped.
    registers: Registers<H::Page>,
}

impl<H: Hardware> Device<H> {
    /// Does nothing with the device yet.
    pub const fn new(hardware: H, kind: Kind) -> Self {
        Self {
            hardware,
            kind,
            layout: None,
            registers: Registers::new(),
        }
    }

    /// Returns what the driver has from outside.
    pub const fn hardware(&mut self) -> &mut H {
        &mut self.hardware
    }

    /// Finds the registers, and maps the common structure. Returns its address.
    fn find_registers(&mut self) -> Result<(Layout, u64), Trouble> {
        let layout = match self.layout {
            Some(layout) => layout,
            None => Layout::find(&mut self.hardware, &self.kind)?,
        };
        let common = layout.common.ok_or(Trouble::NoRegisters)?.address;
        self.registers
            .open(&mut self.hardware, common, COMMON_SIZE)?;
        self.layout = Some(layout);
        Ok((layout, common))
    }

    /// Returns the address of the common structure. A driver finds it with the first reset.
    fn common(&self) -> Result<u64, Trouble> {
        let common = self.layout.and_then(|layout| layout.common);
        Ok(common.ok_or(Trouble::NoRegisters)?.address)
    }

    /// Reads the status. If no device answers, all bits are ones.
    fn status(&self) -> u32 {
        self.common().map_or(u8::MAX.into(), |common| {
            self.registers.read(common + STATUS, Width::One)
        })
    }

    /// Writes the status.
    fn set_status(&self, common: u64, status: u32) {
        self.registers.write(common + STATUS, Width::One, status);
    }

    /// Begins a reset. When it is done, the device knows nothing any more, and does not use RAM.
    ///
    /// # Errors
    /// [`Trouble::NoSettings`], [`Trouble::WrongDevice`], [`Trouble::NoRegisters`] and
    /// [`Trouble::Outside`], but none after it has worked once.
    pub fn begin_reset(&mut self) -> Result<(), Trouble> {
        let (_, common) = self.find_registers()?;
        self.set_status(common, 0);
        Ok(())
    }

    /// Returns whether the reset is done.
    pub fn is_reset(&self) -> bool {
        self.status() == 0
    }

    /// Returns whether the device still works after [`begin`](Self::begin): it does not ask for a
    /// reset, has not forgotten everything, and is there.
    pub fn is_working(&self) -> bool {
        let status = self.status();
        status & NEEDS_RESET == 0 && status & READY != 0
    }

    /// Begins with a device that has finished its reset. Returns the features that it offers, and
    /// how many bytes the structure of its own kind has. The driver can read the first `used` of
    /// them from now on, if there are so many.
    ///
    /// # Errors
    /// Those of [`begin_reset`](Self::begin_reset), [`Trouble::NoInterrupt`], and also:
    /// - [`Trouble::TooOld`] if it does not offer [`VERSION_1`].
    /// - [`Trouble::GoesAround`] if there is an IOMMU, and it does not offer [`ACCESS_PLATFORM`].
    pub fn greet(&mut self, used: u64) -> Result<(u64, u64), Trouble> {
        let (layout, common) = self.find_registers()?;
        layout.notify.ok_or(Trouble::NoRegisters)?;
        let own = layout.own.ok_or(Trouble::NoRegisters)?;
        let message = layout.message.ok_or(Trouble::NoInterrupt)?;
        self.registers
            .open(&mut self.hardware, own.address, own.size.min(used))?;
        self.registers
            .open(&mut self.hardware, message, MESSAGE_SIZE)?;

        self.set_status(common, NOTICED);
        self.set_status(common, NOTICED | HAS_DRIVER);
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
        Ok((offered, own.size))
    }

    /// Agrees with the device about the features. `accepted` has only some of those that it offers.
    ///
    /// # Errors
    /// [`Trouble::Refused`].
    pub fn agree(&self, accepted: u64) -> Result<(), Trouble> {
        let common = self.common()?;
        let [a, b, c, d, e, f, g, h] = accepted.to_le_bytes();
        let halves = [[a, b, c, d], [e, f, g, h]].map(u32::from_le_bytes);
        for (number, half) in (0..).zip(halves) {
            self.registers
                .write(common + ACCEPTED_SELECT, Width::Four, number);
            self.registers.write(common + ACCEPTED, Width::Four, half);
        }
        self.set_status(common, NOTICED | HAS_DRIVER | FEATURES_OK);
        if self.status() & FEATURES_OK != 0 {
            Ok(())
        } else {
            Err(Trouble::Refused)
        }
    }

    /// Lets the device use RAM and send its interrupt, also after a change of its settings.
    ///
    /// # Errors
    /// [`Trouble::NotSwitchedOn`] and [`Trouble::NoInterrupt`].
    pub fn switch_on(&mut self) -> Result<(), Trouble> {
        let common = self.common()?;
        let message = self.layout.and_then(|layout| layout.message);
        self.set_message(message.ok_or(Trouble::NoInterrupt)?);
        self.hardware.switch_on().map_err(Trouble::NotSwitchedOn)?;
        self.take_message(common + CHANGE_MESSAGE)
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

    /// Returns the highest power of 2 that is not above the number of descriptors that this queue
    /// can have, or 0 if there is no such queue.
    ///
    /// # Errors
    /// None in practice.
    pub fn queue_size(&self, queue: u16) -> Result<u16, Trouble> {
        let common = self.common()?;
        self.registers
            .write(common + QUEUE_SELECT, Width::Two, queue.into());
        let most = self.registers.read_short(common + QUEUE_SIZE);
        Ok(most.checked_ilog2().map_or(0, |bits| 1 << bits))
    }

    /// Switches on the queue that the last [`queue_size`](Self::queue_size) has named, with `size`
    /// descriptors: a power of 2 that is not above what that has returned.
    ///
    /// # Errors
    /// [`Trouble::NoInterrupt`], [`Trouble::NoRegisters`] and [`Trouble::Outside`].
    pub fn add_queue(
        &mut self,
        queue: u16,
        size: u16,
        addresses: Addresses,
    ) -> Result<Notify, Trouble> {
        let common = self.common()?;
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

        let layout = self.layout.ok_or(Trouble::NoRegisters)?;
        let Structure { address, size } = layout.notify.ok_or(Trouble::NoRegisters)?;
        let number = self.registers.read_short(common + QUEUE_NOTIFY);
        // Neither overflows: the factors have 16 and 32 bits.
        let place = u64::from(number) * u64::from(layout.multiplier);
        if place + 2 > size {
            return Err(Trouble::NoRegisters);
        }
        let address = address.checked_add(place);
        let address = address.filter(|address| address.is_multiple_of(2));
        let address = address.ok_or(Trouble::NoRegisters)?;
        self.registers.open(&mut self.hardware, address, 2)?;
        Ok(Notify { address, queue })
    }

    /// Lets the device begin.
    ///
    /// # Errors
    /// None in practice.
    pub fn begin(&self) -> Result<(), Trouble> {
        let common = self.common()?;
        self.set_status(common, NOTICED | HAS_DRIVER | FEATURES_OK | READY);
        Ok(())
    }

    /// Tells the device that the driver cannot use it.
    pub fn give_up(&self) {
        if let Ok(common) = self.common() {
            // A driver may set bits, but clear none.
            self.set_status(common, self.status() | GIVEN_UP);
        }
    }

    /// Tells the device that there is something new in a queue.
    pub fn notify(&self, notify: Notify) {
        self.registers
            .write(notify.address, Width::Two, notify.queue.into());
    }

    /// Reads a register of the structure that only this kind of device has. `place` is one of those
    /// that [`greet`](Self::greet) has made readable, and a multiple of the width. Otherwise all
    /// bits are ones.
    pub fn read_own(&self, place: u64, width: Width) -> u32 {
        let own = self.layout.and_then(|layout| layout.own);
        own.map_or(u32::MAX, |own| {
            self.registers.read(own.address + place, width)
        })
    }

    /// Reads several of these registers, until they have not changed meanwhile.
    ///
    /// # Errors
    /// [`Trouble::Restless`].
    pub fn read_steady<T>(&self, read: impl Fn(&Self) -> T) -> Result<T, Trouble> {
        let common = self.common()?;
        let generation = || self.registers.read(common + GENERATION, Width::One);
        for _ in 0..TRIES {
            let before = generation();
            let value = read(self);
            if generation() == before {
                return Ok(value);
            }
        }
        Err(Trouble::Restless)
    }
}
