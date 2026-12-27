//! The registers of the controller: what it says about itself, the reset, its ports and its
//! doorbells. All sections named here are of xHCI 1.2.
#![cfg_attr(
    not(test),
    deny(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        reason = "numbers here come from the controller, which can lie"
    )
)]

use alloc::vec::Vec;

use crate::hardware::{Hardware, Page};
use crate::layout::MESSAGE_SIZE;
use crate::ram::{Frame, Ram};
use crate::registers::Registers;
use crate::ring::{Events, Ring};
use crate::speed::{Speed, SpeedNumbers};
use crate::trouble::Trouble;

/// CAPLENGTH: where the operational registers start, in the lowest 8 bits (section 5.3.1).
const LENGTH: u64 = 0x00;
/// HCSPARAMS1: how many devices and ports there can be (section 5.3.3).
const COUNTS: u64 = 0x04;
/// HCSPARAMS2: among others, how many Pages it wants for itself (section 5.3.4).
const WISHES: u64 = 0x08;
/// HCCPARAMS1: what it can do (section 5.3.6).
const ABILITIES: u64 = 0x10;
/// DBOFF: where the doorbells start (section 5.3.7).
const DOORBELLS: u64 = 0x14;
/// RTSOFF: where the registers for interrupts are (section 5.3.8).
const RUNTIME: u64 = 0x18;
/// How many bytes these registers have together.
const FIRST_SIZE: u64 = 0x20;

/// HCCPARAMS1.AC64: it takes addresses with 64 bits.
const HAS_LONG_ADDRESSES: u32 = 1 << 0;
/// HCCPARAMS1.CSZ: a context has 64 bytes instead of 32.
const HAS_LARGE_CONTEXTS: u32 = 1 << 2;
/// HCCPARAMS1.PPC: the power of each port can be switched.
const SWITCHES_POWER: u32 = 1 << 3;

/// USBCMD (section 5.4.1).
const COMMAND: u64 = 0x00;
/// USBCMD.R/S: it runs.
const RUN: u32 = 1 << 0;
/// USBCMD.HCRST: resets it. The bit goes back to 0 when that is over.
const RESET: u32 = 1 << 1;
/// USBCMD.INTE, HSEE and EWE: the three kinds of interrupts.
const INTERRUPTS: u32 = 1 << 2 | 1 << 3 | 1 << 10;
/// USBCMD.INTE: the interrupts that the driver wants.
const INTERRUPT: u32 = 1 << 2;

/// USBSTS (section 5.4.2).
const STATUS: u64 = 0x04;
/// USBSTS.HCH: it has stopped.
const HAS_STOPPED: u32 = 1 << 0;
/// USBSTS.HSE and HCE: it could not use the RAM or the bus, or has found an error in itself.
const ERRORS: u32 = 1 << 2 | 1 << 12;
/// USBSTS.CNR: it is not ready. Until then, nobody may write a register.
const NOT_READY: u32 = 1 << 11;

/// PAGESIZE: bit n stands for Pages of 2^(n + 12) bytes (section 5.4.3).
const PAGE_SIZE: u64 = 0x08;
/// CRCR: where the ring for commands is (section 5.4.5).
const COMMAND_RING: u64 = 0x18;
/// CRCR.CA: gives up the command that is in progress.
const ABORT: u32 = 1 << 2;
/// DCBAAP: where the list with the addresses of the devices is (section 5.4.6).
const DEVICE_LIST: u64 = 0x30;
/// CONFIG: how many devices there can be at once, in the lowest 8 bits (section 5.4.7).
const CONFIGURATION: u64 = 0x38;
/// PORTSC of the first port (section 5.4.8).
const PORTS: u64 = 0x400;
/// How many bytes the registers of a port take.
const PORT_SIZE: u64 = 0x10;

/// The registers of interrupter 0, from the start of the runtime registers on (section 5.5.2).
const INTERRUPTER: u64 = 0x20;
/// IMAN: whether it interrupts (section 5.5.2.1).
const MANAGEMENT: u64 = 0x00;
/// IMOD: how long it waits between two interrupts, in units of 250 ns (section 5.5.2.2).
const MODERATION: u64 = 0x04;
/// ERSTSZ: how many pieces the ring for events has (section 5.5.2.3.1).
const PIECES: u64 = 0x08;
/// ERSTBA: where the table of these pieces is (section 5.5.2.3.2).
const PIECE_TABLE: u64 = 0x10;
/// ERDP: how far the driver has read (section 5.5.2.3.3).
const READ_SO_FAR: u64 = 0x18;
/// ERDP.EHB: the driver is still reading, so no interrupt comes. Writing 1 ends that.
const IS_READING: u64 = 1 << 3;
/// How many bytes the registers of an interrupter have.
const INTERRUPTER_SIZE: u64 = 0x20;
/// 1 ms, which is also what the specification has built in.
const ONE_MILLISECOND: u32 = 4_000;

/// The number of the capability with which the firmware gives the controller away (section 7.1).
const FIRMWARE: u32 = 1;
/// The controller belongs to the firmware.
const FIRMWARE_OWNS: u32 = 1 << 16;
/// The controller belongs to the operating system.
const SYSTEM_OWNS: u32 = 1 << 24;
/// In the 4 bytes behind that: the interrupts for the firmware (section 7.1.2).
const FIRMWARE_INTERRUPTS: u32 = 1 << 0 | 1 << 4 | 1 << 13 | 1 << 14 | 1 << 15;
/// The bits there that say what has happened. Writing 1 clears them.
const FIRMWARE_EVENTS: u32 = 1 << 29 | 1 << 30 | 1 << 31;

/// The number of the capability that says which ports speak which protocol (section 7.2).
const PROTOCOL: u32 = 2;
/// The name in it: `USB `.
const NAME: u32 = u32::from_le_bytes(*b"USB ");
/// In the 4 bytes that say which ports are meant, for USB 2: a hub is in the controller
/// ("Integrated Hub Implemented", section 7.2.2.1.3.2).
const HAS_INNER_HUB: u32 = 1 << 18;
/// How many capabilities the driver looks at.
const MOST_CAPABILITIES: usize = 64;

/// How long the firmware may take to give the controller away, in thousandths of a second.
const FIRMWARE_TIME: u32 = 1_000;
/// How long stopping and the reset may take together.
const RESET_TIME: u32 = 5_000;
/// How long it may take to start. Section 5.4.1.1 gives it 16 ms to stop.
const START_TIME: u32 = 1_000;
/// How long the power of a port needs (section 5.4.8, bit PP).
const POWER_TIME: u32 = 20;

/// PORTSC (section 5.4.8): the bits that a write must leave as they are. PP, the lights, and what
/// wakes the computer.
const KEPT: u32 = 1 << 9 | 0b11 << 14 | 0b111 << 25;
/// PORTSC.PED: the port is on. Writing 1 switches it off.
const IS_ENABLED: u32 = 1 << 1;
/// PORTSC.PR: the port is being reset. Writing 1 begins that.
const IS_IN_RESET: u32 = 1 << 4;
/// PORTSC.PLS: the state of the connection, in 4 bits from here on.
const LINK: u32 = 5;
/// PORTSC.WPR: resets the connection too. Only for USB 3 (section 4.19.5.1).
const RESETS_LINK: u32 = 1 << 31;
/// The state "inactive" of a connection: after an error, or if the training has ended in a wrong
/// way.
const IS_INACTIVE: u32 = 6;
/// It is being trained ("polling").
const IS_TRAINING: u32 = 7;
/// "Compliance mode", which is for measuring. A port gets there if nobody answers at the training.
const IS_IN_COMPLIANCE: u32 = 10;
/// PORTSC.PP: it has power.
const HAS_POWER: u32 = 1 << 9;
/// PORTSC.CSC, PEC, WRC, OCC, PRC, PLC and CEC: what has changed. Writing 1 clears a bit, and there
/// is no other event for this port until all are clear (section 4.19.2).
const CHANGES: u32 = 0b111_1111 << 17;
/// PORTSC.CSC: a device has come or gone.
const HAS_CHANGED: u32 = 1 << 17;
/// PORTSC.OCC: a device takes too much power, or does not any more.
const POWER_CHANGED: u32 = 1 << 20;
/// PORTSC.PRC: a reset is over.
const RESET_OVER: u32 = 1 << 21;
/// How often the driver clears the changes of a port at once.
const LOOKS: usize = 8;

/// Several ports in a row that speak the same protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ports {
    /// The first one, at least 1.
    first: u8,
    /// The last one.
    last: u8,
    /// What the command for a new device there needs to know (section 7.2.2.1.4).
    pub(crate) slot_type: u32,
    /// By which numbers the controller calls the speeds there.
    pub(crate) speeds: SpeedNumbers,
    /// Whether they speak USB 3, and not USB 2.
    pub(crate) is_usb3: bool,
    /// Whether there is a hub in the controller behind them, so that they are not the ports that
    /// one can see from outside.
    has_inner_hub: bool,
}

/// What can be seen at a port, of the controller or of a hub.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Look {
    /// There is a device.
    pub(crate) is_connected: bool,
    /// Since the last look, a device has come or gone.
    pub(crate) has_changed: bool,
    /// The port is on, so the device hears what is said.
    pub(crate) is_enabled: bool,
    /// Since the last look, a reset has ended.
    pub(crate) is_reset_over: bool,
    /// How fast the device is. Only known after a reset.
    pub(crate) speed: Option<Speed>,
    /// The port was without power, and the driver has switched it on again.
    pub(crate) has_new_power: bool,
    /// The port is one of USB 3, and its connection has failed. Then nothing is connected.
    pub(crate) has_failed: bool,
    /// The port is one of USB 3, and its connection is being trained. Until that is over, nothing
    /// is connected.
    pub(crate) is_training: bool,
}

/// The controller.
#[derive(Debug)]
pub(crate) struct Controller<P> {
    /// Its registers.
    registers: Registers<P>,
    /// Where the operational registers start.
    operational: u64,
    /// Where the registers of interrupter 0 start.
    interrupter: u64,
    /// Where the doorbells start.
    doorbells: u64,
    /// Where the firmware gives it away, if it does.
    firmware: Option<u64>,
    /// What it can do.
    abilities: u32,
    /// How many devices it can know at once.
    pub(crate) slots: u8,
    /// How many Pages it wants for itself.
    pub(crate) own_pages: u32,
    /// The ports, by the protocol that they speak.
    ports: Vec<Ports>,
}

impl<P: Page> Controller<P> {
    /// Reads what the controller says about itself. This changes nothing.
    ///
    /// # Errors
    /// [`Trouble::Outside`], [`Trouble::Gone`] and [`Trouble::Senseless`].
    pub(crate) fn find(hardware: &mut impl Hardware<Page = P>, base: u64) -> Result<Self, Trouble> {
        let mut registers = Registers::new();
        registers.open(hardware, base, FIRST_SIZE)?;
        let read = |place: u64| match registers.read(base.saturating_add(place)) {
            u32::MAX => Err(Trouble::Gone),
            value => Ok(value),
        };
        let [length, ..] = read(LENGTH)?.to_le_bytes();
        let [slots, _, _, last_port] = read(COUNTS)?.to_le_bytes();
        let wishes = read(WISHES)?;
        let abilities = read(ABILITIES)?;
        let doorbells = base.saturating_add(u64::from(read(DOORBELLS)? & !0b11));
        let runtime = base.saturating_add(u64::from(read(RUNTIME)? & !0x1f));
        let operational = base.saturating_add(length.into());
        if u64::from(length) < FIRST_SIZE || !length.is_multiple_of(4) || slots == 0 {
            return Err(Trouble::Senseless);
        }
        let interrupter = runtime.saturating_add(INTERRUPTER);
        let size = port_place(last_port).saturating_add(PORT_SIZE);
        registers.open(hardware, operational, size)?;
        registers.open(hardware, interrupter, INTERRUPTER_SIZE)?;
        // One for commands, and one for each device.
        let bells = u64::from(slots).saturating_add(1).saturating_mul(4);
        registers.open(hardware, doorbells, bells)?;
        let mut controller = Self {
            registers,
            operational,
            interrupter,
            doorbells,
            firmware: None,
            abilities,
            slots,
            own_pages: own_pages(wishes),
            ports: Vec::new(),
        };
        controller.read_capabilities(hardware, base, last_port)?;
        Ok(controller)
    }

    /// Reads the list of the extended capabilities (section 7).
    fn read_capabilities(
        &mut self,
        hardware: &mut impl Hardware<Page = P>,
        base: u64,
        last_port: u8,
    ) -> Result<(), Trouble> {
        // Both the start and the way to the next one are in units of 4 bytes. So the list only
        // goes forwards, and ends.
        let mut place = base;
        let mut step = self.abilities.wrapping_shr(16);
        for _ in 0..MOST_CAPABILITIES {
            if step == 0 {
                break;
            }
            place = place.saturating_add(u64::from(step).saturating_mul(4));
            self.registers.open(hardware, place, 4)?;
            let word = self.registers.read(place);
            if word == u32::MAX {
                return Err(Trouble::Gone);
            }
            match word & 0xff {
                FIRMWARE => {
                    self.registers.open(hardware, place, 8)?;
                    self.firmware = Some(place);
                }
                PROTOCOL => self.read_protocol(hardware, place, last_port)?,
                _ => {}
            }
            step = word.wrapping_shr(8) & 0xff;
        }
        Ok(())
    }

    /// Reads which ports speak a protocol (section 7.2).
    fn read_protocol(
        &mut self,
        hardware: &mut impl Hardware<Page = P>,
        place: u64,
        last_port: u8,
    ) -> Result<(), Trouble> {
        self.registers.open(hardware, place, 16)?;
        let read = |number: u64| {
            let place = place.saturating_add(number.saturating_mul(4));
            self.registers.read(place)
        };
        let [.., major] = read(0).to_le_bytes();
        if !matches!(major, 2 | 3) || read(1) != NAME {
            return Ok(());
        }
        // Table 7-7: the first port, how many there are, and in bits 28 to 31 how many speeds are
        // listed behind.
        let [first, count, ..] = read(2).to_le_bytes();
        let listed = u64::from(read(2).wrapping_shr(28));
        let slot_type = read(3) & 0b1_1111;
        let has_inner_hub = major == 2 && read(2) & HAS_INNER_HUB != 0;
        let last = first.saturating_add(count.saturating_sub(1)).min(last_port);
        let list = place.saturating_add(16);
        self.registers
            .open(hardware, list, listed.saturating_mul(4))?;
        let speeds = (0..listed).map(|number: u64| {
            let place = list.saturating_add(number.saturating_mul(4));
            self.registers.read(place)
        });
        let speeds = SpeedNumbers::new(speeds);
        if first != 0 && count != 0 && first <= last {
            self.ports.push(Ports {
                first,
                last,
                slot_type,
                speeds,
                is_usb3: major == 3,
                has_inner_hub,
            });
        }
        Ok(())
    }

    /// Returns whether it takes addresses with 64 bits, as it says itself.
    pub(crate) const fn has_long_addresses(&self) -> bool {
        self.abilities & HAS_LONG_ADDRESSES != 0
    }

    /// Returns how many bytes a context has.
    pub(crate) const fn context_size(&self) -> u16 {
        if self.abilities & HAS_LARGE_CONTEXTS == 0 {
            32
        } else {
            64
        }
    }

    /// Reads an operational register.
    fn read(&self, place: u64) -> u32 {
        self.registers.read(self.operational.saturating_add(place))
    }

    /// Writes an operational register.
    fn write(&self, place: u64, value: u32) {
        let address = self.operational.saturating_add(place);
        self.registers.write(address, value);
    }

    /// Reads the status.
    ///
    /// # Errors
    /// [`Trouble::Gone`].
    fn status(&self) -> Result<u32, Trouble> {
        match self.read(STATUS) {
            u32::MAX => Err(Trouble::Gone),
            status => Ok(status),
        }
    }

    /// Returns whether it can use Pages of 4,096 bytes.
    ///
    /// # Errors
    /// [`Trouble::Gone`].
    pub(crate) fn has_right_pages(&self) -> Result<bool, Trouble> {
        self.status()?;
        Ok(self.read(PAGE_SIZE) & 1 != 0)
    }

    /// Takes the controller from the firmware (section 4.22.1), and switches off the interrupts
    /// for it. If the firmware does not answer, the driver goes on.
    pub(crate) fn take_from_firmware(&self, hardware: &mut impl Hardware) {
        let Some(place) = self.firmware else {
            return;
        };
        let owner = self.registers.read(place);
        self.registers.write(place, owner | SYSTEM_OWNS);
        let start = hardware.now();
        while self.registers.read(place) & FIRMWARE_OWNS != 0
            && has_time(hardware, start, FIRMWARE_TIME)
        {
            hardware.pause(1);
        }
        let control = place.saturating_add(4);
        let value = self.registers.read(control) & !FIRMWARE_INTERRUPTS;
        self.registers.write(control, value | FIRMWARE_EVENTS);
    }

    /// Stops the controller and resets it (section 4.2). All of its RAM is free after that.
    ///
    /// # Errors
    /// [`Trouble::Gone`], [`Trouble::NotReset`], and [`Trouble::Broken`] if it reports an error
    /// even after the reset.
    pub(crate) fn reset(&self, hardware: &mut impl Hardware) -> Result<(), Trouble> {
        let start = hardware.now();
        let mut wait = |bit: u32, is_set: bool| {
            // The last look comes after the time.
            loop {
                let is_in_time = has_time(hardware, start, RESET_TIME);
                if (self.status()? & bit != 0) == is_set {
                    return Ok(());
                }
                if !is_in_time {
                    return Err(Trouble::NotReset);
                }
                hardware.pause(1);
            }
        };
        // Before this, a write would be undefined (section 5.4.2, bit CNR).
        wait(NOT_READY, false)?;
        let command = self.read(COMMAND) & !(RUN | INTERRUPTS);
        self.write(COMMAND, command);
        wait(HAS_STOPPED, true)?;
        self.write(COMMAND, command | RESET);
        // No register may be touched now. Some controllers of Intel stop the whole computer
        // otherwise.
        hardware.pause(1);
        loop {
            let is_in_time = has_time(hardware, start, RESET_TIME);
            let command = self.read(COMMAND);
            let status = self.status()?;
            if command == u32::MAX {
                return Err(Trouble::Gone);
            }
            if command & RESET == 0 && status & NOT_READY == 0 {
                break;
            }
            if !is_in_time {
                return Err(Trouble::NotReset);
            }
            hardware.pause(1);
        }
        match self.status()? {
            status if status & ERRORS != 0 => Err(Trouble::Broken(status)),
            _ => Ok(()),
        }
    }

    /// Tells the controller where everything is, and lets it run (section 4.2). `table` has the
    /// address of the one piece of the ring for events.
    ///
    /// # Errors
    /// [`Trouble::Gone`], [`Trouble::NotStarted`] and [`Trouble::Broken`].
    pub(crate) fn run(
        &self,
        hardware: &mut impl Hardware,
        ram: &Ram,
        tables: Tables<'_>,
    ) -> Result<(), Trouble> {
        let configuration = self.read(CONFIGURATION) & !0xff;
        let slots = u32::from(tables.slots);
        self.write(CONFIGURATION, configuration | slots);
        self.write_long(DEVICE_LIST, ram.address(tables.devices, 0));
        self.write_long(COMMAND_RING, tables.commands.position(ram));

        let interrupter = self.interrupter;
        let register = |place: u64| interrupter.saturating_add(place);
        let read = |place: u64| self.registers.read(register(place));
        let (frame, place) = tables.pieces;
        self.registers
            .write(register(PIECES), read(PIECES) & !0xffff | 1);
        self.registers
            .write_long(register(READ_SO_FAR), tables.events.address(ram));
        // This makes the controller read the table, so it comes last (section 4.9.4).
        self.registers
            .write_long(register(PIECE_TABLE), ram.address(frame, place));
        self.registers.write(register(MODERATION), ONE_MILLISECOND);
        // Bit 1 allows the interrupt. Writing 1 to bit 0 clears an old one.
        self.registers
            .write(register(MANAGEMENT), read(MANAGEMENT) | 0b11);

        let command = self.read(COMMAND) & !INTERRUPTS;
        self.write(COMMAND, command | RUN | INTERRUPT);
        let start = hardware.now();
        while self.status()? & HAS_STOPPED != 0 {
            if !has_time(hardware, start, START_TIME) {
                return Err(Trouble::NotStarted);
            }
            hardware.pause(1);
        }
        self.check()
    }

    /// Writes an operational register with 64 bits.
    fn write_long(&self, place: u64, value: u64) {
        let address = self.operational.saturating_add(place);
        self.registers.write_long(address, value);
    }

    /// Returns whether the controller still works.
    ///
    /// # Errors
    /// [`Trouble::Gone`], [`Trouble::Broken`] and [`Trouble::Stopped`].
    pub(crate) fn check(&self) -> Result<(), Trouble> {
        let status = self.status()?;
        if status & ERRORS != 0 {
            return Err(Trouble::Broken(status));
        }
        if status & HAS_STOPPED != 0 {
            return Err(Trouble::Stopped);
        }
        Ok(())
    }

    /// Tells the controller that the driver has read all events before this address. From now on,
    /// it interrupts again.
    pub(crate) fn has_read(&self, address: u64) {
        let place = self.interrupter.saturating_add(READ_SO_FAR);
        self.registers.write_long(place, address | IS_READING);
    }

    /// Returns whether the controller thinks that the driver is still reading.
    pub(crate) fn thinks_of_reading(&self) -> bool {
        let place = self.interrupter.saturating_add(READ_SO_FAR);
        u64::from(self.registers.read(place)) & IS_READING != 0
    }

    /// Tells the controller that there is work (section 4.7). The slot 0 stands for commands, and
    /// `target` is 0 then. Otherwise it is the number of the endpoint.
    pub(crate) fn ring(&self, slot: u8, target: u8) {
        let place = u64::from(slot).saturating_mul(4);
        let address = self.doorbells.saturating_add(place);
        self.registers.write(address, target.into());
    }

    /// Tells the controller to give up the command that is in progress (section 4.6.1.2). `ring` is
    /// where the ring starts.
    pub(crate) fn abort(&self, ring: u64) {
        // The address counts only while the ring stands still (section 5.4.5). But it can stop
        // between the two halves of this write. Then the higher half counts, and must be right.
        self.write_long(COMMAND_RING, ring | u64::from(ABORT));
    }

    /// Makes an entry of the table for messages reachable (section 5.2.8.3).
    ///
    /// # Errors
    /// [`Trouble::Outside`].
    pub(crate) fn open_message(
        &mut self,
        hardware: &mut impl Hardware<Page = P>,
        entry: u64,
    ) -> Result<(), Trouble> {
        self.registers.open(hardware, entry, MESSAGE_SIZE)
    }

    /// Writes a message into its entry of the table: the address, the value, and a bit that holds
    /// it back.
    pub(crate) fn set_message(&self, entry: u64, address: u64, value: u32) {
        let place = |place: u64| entry.saturating_add(place);
        let control = self.registers.read(place(12));
        self.registers.write(place(12), control | 1);
        self.registers.write_long(entry, address);
        self.registers.write(place(8), value);
        self.registers.write(place(12), control & !1);
    }

    /// Returns the ports to which this one belongs. `None` if the controller has not said which
    /// protocol it speaks.
    pub(crate) fn ports_with(&self, port: u8) -> Option<&Ports> {
        let mut ports = self.ports.iter();
        ports.find(|ports| (ports.first..=ports.last).contains(&port))
    }

    /// Returns whether a port speaks USB 3.
    pub(crate) fn is_usb3(&self, port: u8) -> bool {
        self.ports_with(port).is_some_and(|ports| ports.is_usb3)
    }

    /// Returns all ports.
    pub(crate) fn all_ports(&self) -> Vec<u8> {
        let ports = self.ports.iter();
        ports.flat_map(|ports| ports.first..=ports.last).collect()
    }

    /// Reads a port.
    fn port(&self, port: u8) -> u32 {
        self.read(port_place(port))
    }

    /// Writes a port. `value` only has bits that mean something when they are written.
    fn write_port(&self, port: u8, value: u32) {
        let kept = self.port(port) & KEPT;
        self.write(port_place(port), kept | value);
    }

    /// Switches on the power of all ports, and waits until it is there.
    pub(crate) fn power_ports(&self, hardware: &mut impl Hardware) {
        for port in self.all_ports() {
            if self.port(port) & HAS_POWER == 0 {
                self.write_port(port, HAS_POWER);
            }
        }
        if self.abilities & SWITCHES_POWER != 0 {
            hardware.pause(POWER_TIME);
        }
    }

    /// Looks at a port, and clears what has changed there.
    ///
    /// # Errors
    /// [`Trouble::Gone`].
    pub(crate) fn look(&self, port: u8) -> Result<Look, Trouble> {
        let mut changes = 0;
        let mut value = self.port(port);
        for _ in 0..LOOKS {
            if value == u32::MAX {
                return Err(Trouble::Gone);
            }
            let new = value & CHANGES;
            if new == 0 {
                break;
            }
            changes |= new;
            self.write_port(port, new);
            // Something else can have changed in between, and no event would tell that.
            value = self.port(port);
        }
        if value == u32::MAX {
            return Err(Trouble::Gone);
        }
        // After too much power was taken, the port is off (section 4.19.1.1.7).
        let has_new_power = changes & POWER_CHANGED != 0 && value & HAS_POWER == 0;
        if has_new_power {
            self.write_port(port, HAS_POWER);
        }
        let ports = self.ports_with(port);
        let number = value.wrapping_shr(10) & 0xf;
        let [name, ..] = number.to_le_bytes();
        let speed = match ports {
            // Every speed is right there, also one that the controller does not list. 0 stands for
            // an unknown one.
            Some(ports) if ports.is_usb3 => (name != 0).then_some(Speed::Super(name)),
            Some(ports) => ports.speeds.speed(number),
            None => None,
        };
        let is_usb3 = ports.is_some_and(|ports| ports.is_usb3);
        let is_training = value.wrapping_shr(LINK) & 0xf == IS_TRAINING;
        Ok(Look {
            is_connected: value & 1 != 0,
            has_changed: changes & HAS_CHANGED != 0,
            is_enabled: value & IS_ENABLED != 0,
            is_reset_over: changes & RESET_OVER != 0 && value & IS_IN_RESET == 0,
            speed,
            has_new_power,
            has_failed: is_usb3 && has_failed(value),
            is_training: is_usb3 && value & 1 == 0 && is_training,
        })
    }

    /// Begins to reset a port. If its connection has failed, that is reset too.
    pub(crate) fn reset_port(&self, port: u8) {
        if self.is_usb3(port) && is_link_broken(self.port(port)) {
            self.reset_link(port);
        } else {
            self.write_port(port, IS_IN_RESET);
        }
    }

    /// Returns whether the connection of a port of USB 3 has failed, so that nothing is connected.
    pub(crate) fn has_failed(&self, port: u8) -> bool {
        has_failed(self.port(port))
    }

    /// Returns whether a port is being reset.
    pub(crate) fn is_in_reset(&self, port: u8) -> bool {
        self.port(port) & IS_IN_RESET != 0
    }

    /// Returns whether a hub at this port is a part of the controller, and not one that somebody has
    /// connected.
    pub(crate) fn has_inner_hub(&self, port: u8) -> bool {
        self.ports_with(port)
            .is_some_and(|ports| ports.has_inner_hub)
    }

    /// Begins to reset a port of USB 3 with its connection ("Warm Reset", section 4.19.5.1).
    pub(crate) fn reset_link(&self, port: u8) {
        self.write_port(port, RESETS_LINK);
    }

    /// Returns the port of USB 2 that belongs to the same hole in the case as this one of USB 3, if
    /// that is known. The first ones of both kinds belong together, and so on (section 4.24.2.2).
    pub(crate) fn other_half(&self, port: u8) -> Option<u8> {
        let ports = |is_usb3: bool| {
            let mut all: Vec<u8> = self.all_ports();
            all.retain(|port| self.is_usb3(*port) == is_usb3);
            all.sort_unstable();
            all
        };
        if self.ports.iter().any(|ports| ports.has_inner_hub) {
            return None;
        }
        let index = ports(true).iter().position(|other| *other == port)?;
        ports(false).get(index).copied()
    }

    /// Switches off the power of a port of USB 3. At the hole in the case, it stays on as long as
    /// the port of USB 2 there has power (section 4.19.4).
    pub(crate) fn switch_power_off(&self, port: u8) {
        self.write(port_place(port), self.port(port) & KEPT & !HAS_POWER);
    }

    /// Switches it on again, and the port looks for a device. Returns `false` if the port still has
    /// power: section 5.4.8 allows the next change only after the last one can be seen.
    pub(crate) fn switch_power_on(&self, port: u8) -> bool {
        let is_off = self.port(port) & HAS_POWER == 0;
        if is_off {
            self.write_port(port, HAS_POWER);
        }
        is_off
    }

    /// Switches a port off, so that its device hears nothing any more.
    pub(crate) fn disable_port(&self, port: u8) {
        if self.is_on(port) {
            self.write_port(port, IS_ENABLED);
        }
    }

    /// Returns whether a port is on. After [`disable_port`](Self::disable_port), that can take a
    /// while to change, and there is no event for it (section 5.4.8, bit PED).
    pub(crate) fn is_on(&self, port: u8) -> bool {
        self.port(port) & IS_ENABLED != 0
    }
}

/// What the controller must know before it runs.
#[derive(Debug)]
pub(crate) struct Tables<'a> {
    /// How many devices there will be at once.
    pub(crate) slots: u8,
    /// The Page that starts with the addresses of the devices.
    pub(crate) devices: Frame,
    /// The ring for commands.
    pub(crate) commands: &'a Ring,
    /// Where the table with the pieces of the ring for events is.
    pub(crate) pieces: (Frame, u16),
    /// The ring for events.
    pub(crate) events: &'a Events,
}

/// Returns whether a port of USB 3 with this value can only go on after a reset of its connection.
const fn is_link_broken(value: u32) -> bool {
    matches!(
        value.wrapping_shr(LINK) & 0xf,
        IS_INACTIVE | IS_IN_COMPLIANCE
    )
}

/// Returns whether the connection of this port of USB 3 has failed, so that nothing is connected.
const fn has_failed(value: u32) -> bool {
    // While it is being reset, the state of the connection means nothing.
    value & (1 | IS_IN_RESET) == 0 && is_link_broken(value)
}

/// Returns where the registers of a port are among the operational ones. `port` is at least 1.
fn port_place(port: u8) -> u64 {
    let number = u64::from(port.saturating_sub(1));
    PORTS.saturating_add(number.saturating_mul(PORT_SIZE))
}

/// Returns how many Pages the controller wants for itself (section 5.3.4): the higher 5 bits of
/// the number are in bits 21 to 25, and the lower 5 in bits 27 to 31.
const fn own_pages(wishes: u32) -> u32 {
    let high = wishes.wrapping_shr(21) & 0x1f;
    let low = wishes.wrapping_shr(27);
    high.wrapping_shl(5) | low
}

/// Returns whether less time than this has passed.
fn has_time(hardware: &mut impl Hardware, start: u64, milliseconds: u32) -> bool {
    let passed = hardware.now().saturating_sub(start);
    passed < u64::from(milliseconds).saturating_mul(1_000)
}
