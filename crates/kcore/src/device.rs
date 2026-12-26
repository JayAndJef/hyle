//! Interrupts and I/O ports: who may use which, and what to do when an interrupt
//! comes. One interrupt is the timer that the kernel offers to one program.
//!
//! `docs/spec/devices.md` specifies them, and `docs/design/devices.md` explains the
//! table of connections and the states of a line. The core never touches a device.
//! It returns what must be done as [`DeviceWork`], and the `kernel` crate does it.
//!
//! **A connection** is a capability for a Notification in a CapTable of the kernel,
//! which no program can name. So it ends like any other capability when the one that
//! it was made from is revoked. Interrupt `n` has slot `n + 2` there, because slot 1
//! names the table itself (rule 25 of the invariants).

use abi::Error;

use crate::addr::{PhysAddr, SizeBits};
use crate::cap::{Cap, Range, Rights};
use crate::clock::{self, ticks_for};
use crate::mem::limit;
use crate::ops::Core;
use crate::slot::{SlotAddr, store_cap};
use crate::tree;

/// How many interrupts there are.
pub(crate) const INTERRUPTS: u64 = 177;

/// The same, as the length of an array.
const COUNT: usize = 177;

/// The first interrupt that is a message.
const FIRST_MESSAGE: u64 = 128;

/// The interrupt that is the timer. No device sends it.
const TIMER: u64 = 176;

/// How many I/O ports there are.
const PORTS: u64 = 65_536;

/// How many places PCI devices can have.
const PLACES: u64 = 65_536;

/// The slot of interrupt 0 in the table of connections.
const FIRST_CONNECTION: u64 = 2;

/// The number of an interrupt, from 0 to 176.
///
/// # Examples
/// ```
/// use kcore::device::Interrupt;
///
/// assert_eq!(Interrupt::new(176), Ok(Interrupt::TIMER));
/// assert!(Interrupt::new(177).is_err());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interrupt(u64);

impl Interrupt {
    /// How many there are.
    pub const COUNT: usize = COUNT;

    /// The timer, which is a part of the processor.
    pub const TIMER: Self = Self(TIMER);

    /// Wraps the number of an interrupt.
    ///
    /// # Errors
    /// `OutOfRange` if it is above 176.
    pub fn new(number: u64) -> Result<Self, Error> {
        if number < INTERRUPTS {
            // It chooses a place in several tables.
            Ok(Self(limit(number, INTERRUPTS)))
        } else {
            Err(Error::OutOfRange)
        }
    }

    /// Returns the number.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Returns its number among those that are messages, from 0 to 47, or `None` if it is
    /// not one.
    pub(crate) fn message(self) -> Option<u8> {
        let number = self.0.checked_sub(FIRST_MESSAGE)?;
        if self.is_message() {
            // It chooses a place in the table of who sends which message.
            u8::try_from(limit(number, TIMER - FIRST_MESSAGE)).ok()
        } else {
            None
        }
    }

    /// Reports whether a device sends it as a message, instead of using a line.
    #[must_use]
    pub const fn is_message(self) -> bool {
        FIRST_MESSAGE <= self.0 && self.0 < TIMER
    }

    /// Returns its position in an array with one element for each interrupt.
    fn index(self) -> usize {
        // At most 176, so it always fits.
        usize::try_from(self.0).unwrap_or(0)
    }
}

/// What kind of source an interrupt has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The computer has no line for this number.
    Missing,
    /// A line that stays active until the device is served.
    StaysActive,
    /// A line that reports a change.
    Changes,
    /// A message, which uses no line.
    Message,
    /// The timer. Its signal comes from [`Core::advance`], and never from a device.
    Timer,
}

/// How many bytes one access to a port reads or writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortSize {
    /// 1 byte.
    One,
    /// 2 bytes.
    Two,
    /// 4 bytes.
    Four,
}

impl PortSize {
    /// Decodes the `size` argument of a call.
    ///
    /// # Errors
    /// `InvalidSize` if it is not 1, 2 or 4.
    pub const fn new(bytes: u64) -> Result<Self, Error> {
        match bytes {
            1 => Ok(Self::One),
            2 => Ok(Self::Two),
            4 => Ok(Self::Four),
            _ => Err(Error::InvalidSize),
        }
    }

    /// Returns the number of bytes, which is also the number of ports touched.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Four => 4,
        }
    }

    /// Returns the part of `value` that fits into this many bytes.
    fn cut(self, value: u64) -> u32 {
        let mask = match self {
            Self::One => 0xff,
            Self::Two => 0xffff,
            Self::Four => 0xffff_ffff,
        };
        // No mask has more than 32 bits, so it always fits.
        u32::try_from(value & mask).unwrap_or(0)
    }
}

/// Something that only the `kernel` crate can do for a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum DeviceWork {
    /// Read from a port, and give the value to [`Core::set_port_value`].
    PortIn {
        /// The first port to read.
        port: u16,
        /// How many bytes to read.
        size: PortSize,
    },
    /// Write to a port.
    PortOut {
        /// The first port to write to.
        port: u16,
        /// How many bytes to write.
        size: PortSize,
        /// What to write. The bits that do not fit into `size` are 0.
        value: u32,
    },
    /// Set up a line for a new connection and switch it on.
    Connect(Interrupt),
    /// Switch a line on again.
    Unmask(Interrupt),
    /// Switch a line off.
    Mask(Interrupt),
}

/// What has come from a connected line since its driver last served the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    /// Nothing. The line is switched on.
    Nothing,
    /// An interrupt, for which the driver got a signal. A line that stays active is
    /// switched off now. One that reports changes is not, because the interrupt
    /// controller forgets what comes from a line that is switched off.
    Waiting,
    /// Another one, which the driver does not know of. The line is switched off.
    CameAgain,
}

/// What follows from an interrupt, or from the driver's `acknowledge`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reaction {
    /// What is pending from now on.
    pending: Pending,
    /// Whether the driver gets a signal.
    signal: bool,
    /// Whether the line must be switched: off after an interrupt, and on after
    /// `acknowledge`.
    switch: bool,
}

impl Reaction {
    /// Nothing is pending, and nothing must be done.
    const NONE: Self = Self {
        pending: Pending::Nothing,
        signal: false,
        switch: false,
    };
}

/// Decides what to do when a connected interrupt comes.
const fn arrive(source: Source, pending: Pending) -> Reaction {
    match (source, pending) {
        // A device that may send messages can also send one with the number of the timer.
        // That says nothing about the time.
        (Source::Missing | Source::Timer, _) => Reaction::NONE,
        (Source::Message, _) => Reaction {
            signal: true,
            ..Reaction::NONE
        },
        (Source::StaysActive, Pending::Nothing) => Reaction {
            pending: Pending::Waiting,
            signal: true,
            switch: true,
        },
        (Source::Changes, Pending::Nothing) => Reaction {
            pending: Pending::Waiting,
            signal: true,
            switch: false,
        },
        // The line is switched off, so this should not happen. The driver has its
        // signal already, and the line is still active after `acknowledge` if the
        // device needs something then.
        (Source::StaysActive, Pending::Waiting | Pending::CameAgain) => Reaction {
            pending: Pending::Waiting,
            signal: false,
            switch: true,
        },
        (Source::Changes, Pending::Waiting | Pending::CameAgain) => Reaction {
            pending: Pending::CameAgain,
            signal: false,
            switch: true,
        },
    }
}

/// Decides what to do when the driver of a connected interrupt has served its
/// device.
const fn acknowledge(source: Source, pending: Pending) -> Reaction {
    match (source, pending) {
        (Source::Missing | Source::Message | Source::Timer, _)
        | (Source::Changes, Pending::Nothing | Pending::Waiting) => Reaction::NONE,
        (Source::StaysActive, _) => Reaction {
            switch: true,
            ..Reaction::NONE
        },
        (Source::Changes, Pending::CameAgain) => Reaction {
            pending: Pending::Waiting,
            signal: true,
            switch: true,
        },
    }
}

/// What the core knows about the sources of interrupts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Devices {
    /// The kernel's table of connections, once boot has made it.
    table: Option<PhysAddr>,
    /// The kind of source of each interrupt.
    sources: [Source; COUNT],
    /// What is pending for each interrupt. It has no meaning without a connection.
    pending: [Pending; COUNT],
    /// When the timer signals, in ticks of the kernel's clock. `None` if nobody has asked
    /// for a signal, or if it has come.
    timer: Option<u64>,
}

impl Devices {
    /// No interrupt has a source yet.
    pub(crate) const NONE: Self = Self {
        table: None,
        sources: [Source::Missing; COUNT],
        pending: [Pending::Nothing; COUNT],
        timer: None,
    };

    /// Returns the table of connections.
    pub(crate) const fn table(&self) -> Option<PhysAddr> {
        self.table
    }

    /// Returns when the timer signals, if somebody has asked for that.
    pub(crate) const fn timer(&self) -> Option<u64> {
        self.timer
    }

    /// Returns the kind of source of an interrupt.
    fn source(&self, interrupt: Interrupt) -> Source {
        let source = self.sources.get(interrupt.index()).copied();
        source.unwrap_or(Source::Missing)
    }

    /// Returns what is pending for an interrupt.
    fn pending(&self, interrupt: Interrupt) -> Pending {
        let pending = self.pending.get(interrupt.index()).copied();
        pending.unwrap_or(Pending::Nothing)
    }

    /// Changes what is pending for an interrupt.
    fn set_pending(&mut self, interrupt: Interrupt, pending: Pending) {
        if let Some(place) = self.pending.get_mut(interrupt.index()) {
            *place = pending;
        }
    }

    /// Returns the slot for the connection of an interrupt.
    fn connection(&self, interrupt: Interrupt) -> Option<SlotAddr> {
        let index = FIRST_CONNECTION.saturating_add(interrupt.get());
        Some(SlotAddr::in_container(self.table?, index))
    }

    /// Reports whether an interrupt uses a line, which can be switched on and off.
    fn has_line(&self, interrupt: Interrupt) -> bool {
        matches!(
            self.source(interrupt),
            Source::StaysActive | Source::Changes
        )
    }
}

/// Checks how many numbers a new range has.
///
/// # Errors
/// `InvalidCount` for 0. A count that is too large is found when the range is
/// compared with its source.
pub(crate) const fn check_range_count(count: u64) -> Result<(), Error> {
    if count == 0 {
        Err(Error::InvalidCount)
    } else {
        Ok(())
    }
}

/// The calls about interrupts and ports, and what the kernel asks when an interrupt
/// comes.
impl Core {
    /// Boot only. Makes the kernel's table for connections at `object`, which takes
    /// [`SizeBits::CONNECTIONS`] bytes. Clears its RAM first. `sources` says for each
    /// interrupt what kind of source it has.
    ///
    /// Until this is called, no interrupt has a source.
    ///
    /// # Panics
    /// If there is a table already, or if `sources` does not say of exactly the
    /// interrupts from 128 to 175 that they are messages, and of 176 that it is the
    /// timer. Also as [`Core::boot_table`].
    pub fn boot_interrupts(&mut self, object: PhysAddr, sources: [Source; Interrupt::COUNT]) {
        assert!(
            self.devices().table.is_none(),
            "there is a table for connections already"
        );
        for (number, source) in (0..INTERRUPTS).zip(sources) {
            let is_right = match source {
                Source::Message => (FIRST_MESSAGE..TIMER).contains(&number),
                Source::Timer => number == TIMER,
                Source::Missing | Source::StaysActive | Source::Changes => number < FIRST_MESSAGE,
            };
            assert!(
                is_right,
                "interrupt {number} cannot have the source {source:?}"
            );
        }
        self.boot_table(object, SizeBits::CONNECTIONS);
        *self.devices_mut() = Devices {
            table: Some(object),
            sources,
            ..Devices::NONE
        };
    }

    /// Boot only. Puts the capabilities for all interrupts, all ports and the places of all
    /// devices into three empty slots. They become the last children of the root (rule 11).
    ///
    /// # Panics
    /// If one of the slots is not empty, or if two are the same.
    pub fn boot_ranges(&mut self, interrupts: SlotAddr, ports: SlotAddr, devices: SlotAddr) {
        let all_interrupts = Cap::Interrupts {
            first: 0,
            count: INTERRUPTS,
        };
        let all_ports = Cap::Ports {
            first: 0,
            count: PORTS,
        };
        let all_devices = Cap::Devices {
            first: 0,
            count: PLACES,
        };
        for (target, cap) in [
            (interrupts, all_interrupts),
            (ports, all_ports),
            (devices, all_devices),
        ] {
            assert!(
                self.cap(target) == Cap::Empty,
                "{target:?} already holds a capability"
            );
            let root = self.root();
            let (mem, _) = self.parts();
            store_cap(mem, target, cap);
            tree::insert_last(mem, root, target);
        }
    }

    /// Puts a capability for `count` interrupts, ports, shares or places from `first` on into
    /// the empty slot `target`. It is a child of the one in `source`, whose range must
    /// include all of them.
    ///
    /// # Errors
    /// In this order: `InvalidCount` if `count` is 0, `EmptySlot` or `WrongKind` if
    /// `source` holds no Interrupts, Ports, Shares or Devices, `OutOfRange`, `SlotInUse`.
    pub fn narrow(
        &mut self,
        source: SlotAddr,
        target: SlotAddr,
        first: u64,
        count: u64,
    ) -> Result<(), Error> {
        check_range_count(count)?;
        let cap = self.cap(source).narrow(Range { first, count })?;
        if self.cap(target) != Cap::Empty {
            return Err(Error::SlotInUse);
        }
        let (mem, _) = self.parts();
        store_cap(mem, target, cap);
        tree::insert(mem, source, None, target);
        Ok(())
    }

    /// Connects an interrupt with a Notification, instead of the one that it had
    /// before. Without a Notification, only ends the connection. What was pending is
    /// forgotten.
    ///
    /// Returns how the kernel must switch the line. A message and the timer need nothing.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `interrupts` does not hold
    /// Interrupts, `OutOfRange` if `number` is not in the range, `InvalidInterrupt`
    /// if it has no source, `EmptySlot` or `WrongKind` if `notification` does not
    /// hold a Notification, `MissingRight` without the Write right.
    ///
    /// # Panics
    /// If `notification` is the slot for the connection, which no program can name.
    pub fn bind(
        &mut self,
        interrupts: SlotAddr,
        number: u64,
        notification: Option<SlotAddr>,
    ) -> Result<Option<DeviceWork>, Error> {
        let interrupt = self.interrupt_in(interrupts, number)?;
        let connection = self.devices().connection(interrupt);
        let target = connection.ok_or(Error::InvalidInterrupt)?;
        if let Some(source) = notification {
            let (_, rights, _) = self.notification(source)?;
            if !rights.write {
                return Err(Error::MissingRight);
            }
            assert!(source != target, "{source:?} would be copied into itself");
        }
        // This can make an object dying, but it empties no other slot. So
        // `notification` still holds its capability afterwards.
        self.delete(target);
        self.devices_mut().set_pending(interrupt, Pending::Nothing);
        let work = match notification {
            Some(source) => {
                self.copy(source, target, Rights::ALL, 0)?;
                DeviceWork::Connect(interrupt)
            }
            None => DeviceWork::Mask(interrupt),
        };
        Ok(self.devices().has_line(interrupt).then_some(work))
    }

    /// Notes that the driver of an interrupt has served its device, so that the
    /// next one can come. If one has come in the meantime, the driver gets its signal
    /// now. Does nothing without a connection, for a message, and for the timer.
    ///
    /// Returns [`DeviceWork::Unmask`] if the kernel must switch the line on again.
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `interrupts` does not hold
    /// Interrupts, `OutOfRange` if `number` is not in the range, `InvalidInterrupt`
    /// if it has no source.
    pub fn acknowledge(
        &mut self,
        interrupts: SlotAddr,
        number: u64,
    ) -> Result<Option<DeviceWork>, Error> {
        let interrupt = self.interrupt_in(interrupts, number)?;
        let Some((object, badge)) = self.connected(interrupt) else {
            return Ok(None);
        };
        let devices = self.devices();
        let reaction = acknowledge(devices.source(interrupt), devices.pending(interrupt));
        let is_switched = self.carry_out(interrupt, reaction, object, badge);
        Ok(is_switched.then_some(DeviceWork::Unmask(interrupt)))
    }

    /// Asks for one signal from the timer, at the earliest after this many billionths of a
    /// second, instead of the one asked for before. 0 only ends that one. More than one
    /// hour counts as one hour.
    ///
    /// The time starts at [`Core::now`], which is when the kernel was entered. It passes
    /// whether or not anybody is connected with the timer.
    ///
    /// Returns this moment in billionths of a second since boot, rounded down.
    ///
    /// # Errors
    /// As [`Core::acknowledge`], but `InvalidInterrupt` if it is not the timer.
    pub fn set_timer(
        &mut self,
        interrupts: SlotAddr,
        number: u64,
        nanoseconds: u64,
    ) -> Result<u64, Error> {
        if self.interrupt_in(interrupts, number)? != Interrupt::TIMER {
            return Err(Error::InvalidInterrupt);
        }
        let (now, per_second) = (self.now(), self.machine().ticks_per_second);
        let end = now.saturating_add(ticks_for(nanoseconds, per_second));
        self.devices_mut().timer = (nanoseconds > 0).then_some(end);
        Ok(clock::nanoseconds(now, per_second))
    }

    /// Signals the Notification of the timer if the time is over that somebody has asked
    /// for. Without a connection, the signal is lost. Each time ends only once.
    pub(crate) fn look_at_timer(&mut self) {
        let Some(end) = self.devices().timer else {
            return;
        };
        if end > self.now() {
            return;
        }
        self.devices_mut().timer = None;
        if let Some((object, badge)) = self.connected(Interrupt::TIMER) {
            self.raise(object, badge);
        }
    }

    /// Checks that a program may read from a port. The kernel then reads, and calls
    /// [`Core::set_port_value`].
    ///
    /// # Errors
    /// In this order: `EmptySlot` or `WrongKind` if `ports` does not hold Ports,
    /// `OutOfRange` if not all ports that the access touches are in the range.
    pub fn port_in(&self, ports: SlotAddr, port: u64, size: PortSize) -> Result<DeviceWork, Error> {
        let port = self.port_in_range(ports, port, size)?;
        Ok(DeviceWork::PortIn { port, size })
    }

    /// Checks that a program may write to a port. Ignores the bits of `value` that do
    /// not fit into `size` bytes.
    ///
    /// # Errors
    /// As [`Core::port_in`].
    pub fn port_out(
        &self,
        ports: SlotAddr,
        port: u64,
        size: PortSize,
        value: u64,
    ) -> Result<DeviceWork, Error> {
        let port = self.port_in_range(ports, port, size)?;
        let value = size.cut(value);
        Ok(DeviceWork::PortOut { port, size, value })
    }

    /// Gives the current Thread the value that the kernel has read for
    /// [`DeviceWork::PortIn`]. Does nothing without one.
    pub fn set_port_value(&mut self, value: u32) {
        let position = self.machine().registers.badge;
        self.save_register(position, u64::from(value));
    }

    /// Handles an interrupt that a device has sent: signals its Notification, unless the
    /// driver has not served the device since the last signal. Needs no current
    /// Thread, and can make one Ready.
    ///
    /// Returns whether the kernel must switch the line off, before it tells the
    /// interrupt controller that the interrupt is over. Never `true` for a message, for
    /// the timer, or for a number without a line.
    #[must_use]
    pub fn interrupt(&mut self, interrupt: Interrupt) -> bool {
        let Some((object, badge)) = self.connected(interrupt) else {
            // Its connection may have ended with a capability, and then nobody has
            // switched the line off yet.
            return self.devices().has_line(interrupt);
        };
        let devices = self.devices();
        let reaction = arrive(devices.source(interrupt), devices.pending(interrupt));
        self.carry_out(interrupt, reaction, object, badge)
    }

    /// Reports whether any interrupt is connected that can still come. If none is, and no
    /// Thread can run, nothing will ever happen again. The timer counts only while a time
    /// is running.
    #[must_use]
    pub fn has_connection(&self) -> bool {
        let mut number = 0;
        while let Ok(interrupt) = Interrupt::new(number) {
            let can_come = interrupt != Interrupt::TIMER || self.devices().timer.is_some();
            if can_come && self.connected(interrupt).is_some() {
                return true;
            }
            number = number.saturating_add(1);
        }
        false
    }

    /// Remembers what is pending now and sends the signal, if there is one. Returns
    /// whether the line must be switched.
    fn carry_out(
        &mut self,
        interrupt: Interrupt,
        reaction: Reaction,
        notification: PhysAddr,
        badge: u64,
    ) -> bool {
        self.devices_mut().set_pending(interrupt, reaction.pending);
        if reaction.signal {
            self.raise(notification, badge);
        }
        reaction.switch
    }

    /// Returns the Notification that an interrupt is connected with, and the badge
    /// of the connection.
    fn connected(&self, interrupt: Interrupt) -> Option<(PhysAddr, u64)> {
        match self.cap(self.devices().connection(interrupt)?) {
            Cap::Notification { object, badge, .. } => Some((object, badge)),
            _ => None,
        }
    }

    /// Returns interrupt `number` if the capability in `slot` includes it and it has
    /// a source.
    ///
    /// # Errors
    /// `EmptySlot`, `WrongKind`, `OutOfRange` or `InvalidInterrupt`.
    pub(crate) fn interrupt_in(&self, slot: SlotAddr, number: u64) -> Result<Interrupt, Error> {
        let range = match self.cap(slot) {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::Interrupts { first, count } => Range { first, count },
            _ => return Err(Error::WrongKind),
        };
        let one = Range {
            first: number,
            count: 1,
        };
        if !range.includes(one) {
            return Err(Error::OutOfRange);
        }
        let interrupt = Interrupt::new(number)?;
        if self.devices().source(interrupt) == Source::Missing {
            return Err(Error::InvalidInterrupt);
        }
        Ok(interrupt)
    }

    /// Returns `port` if the capability in `slot` includes all ports that an access
    /// of this size touches.
    ///
    /// # Errors
    /// `EmptySlot`, `WrongKind` or `OutOfRange`.
    fn port_in_range(&self, slot: SlotAddr, port: u64, size: PortSize) -> Result<u16, Error> {
        let range = match self.cap(slot) {
            Cap::Empty => return Err(Error::EmptySlot),
            Cap::Ports { first, count } => Range { first, count },
            _ => return Err(Error::WrongKind),
        };
        let touched = Range {
            first: port,
            count: size.bytes(),
        };
        if !range.includes(touched) {
            return Err(Error::OutOfRange);
        }
        u16::try_from(port).map_err(|_| Error::OutOfRange)
    }
}

#[cfg(test)]
mod tests {
    use abi::{SlotName, number};

    use super::*;
    use crate::calls::handle;
    use crate::cap::ObjectType;
    use crate::machine::REGISTERS;
    use crate::testing::{
        CONNECTIONS, DEVICES, INTERRUPTS as ALL, MACHINE, Numbers, PORTS as ALL_PORTS, Program,
        sources, steps, with_program,
    };
    use crate::thread::{State, load_state};

    /// A Notification with every right and no badge, and copies of it: with badge 4
    /// and Write, and with Read alone.
    const NOTIFICATION: u64 = 20;
    const BADGED: u64 = 21;
    const WAIT_ONLY: u64 = 22;
    /// An empty slot, and those after it.
    const EMPTY: u64 = 30;

    /// Runs `test` with the objects that the constants above name, and all
    /// interrupts and ports.
    fn with_devices(test: impl FnOnce(Program)) {
        with_program(|mut program| {
            program.add_devices();
            program.retype(ObjectType::Notification, 1, NOTIFICATION);
            for (target, rights, badge) in [(BADGED, 2, 4), (WAIT_ONLY, 1, 0)] {
                let (source, target) = (program.slot(NOTIFICATION), program.slot(target));
                let rights = Rights::from_bits(rights);
                program.core.copy(source, target, rights, badge).unwrap();
            }
            program.check_rules();
            test(program);
        });
    }

    fn interrupt(number: u64) -> Interrupt {
        Interrupt::new(number).unwrap()
    }

    /// Lets the current Thread make a call as the kernel does, and checks the rules.
    /// Returns its result and what the kernel must do.
    fn make(
        program: &mut Program,
        number: u64,
        arguments: &[u64],
    ) -> (Result<(), Error>, Option<DeviceWork>) {
        let format = MACHINE.registers;
        let mut registers = [0x77; REGISTERS];
        registers[format.number] = number;
        for (position, argument) in format.arguments.into_iter().zip(arguments) {
            registers[position] = *argument;
        }
        program.core.save_registers(&registers);
        let work = handle(&mut program.core, &mut steps(100));
        program.check_rules();
        let result = match program.core.registers().unwrap()[format.number] {
            0 => Ok(()),
            error => Err(Error::from_number(error).unwrap()),
        };
        (result, work)
    }

    fn bind(program: &mut Program, number: u64, notification: u64) -> Option<DeviceWork> {
        let (result, work) = make(program, number::BIND, &[ALL, number, notification]);
        assert_eq!(result, Ok(()));
        work
    }

    fn acknowledge(program: &mut Program, number: u64) -> Option<DeviceWork> {
        let (result, work) = make(program, number::ACKNOWLEDGE, &[ALL, number]);
        assert_eq!(result, Ok(()));
        work
    }

    /// Lets an interrupt come, and returns whether its line must be switched off.
    fn come(program: &mut Program, number: u64) -> bool {
        let is_masked = program.core.interrupt(interrupt(number));
        program.check_rules();
        is_masked
    }

    /// Takes the bits that are set in the Notification.
    fn take_bits(program: &mut Program) -> u64 {
        let object = program.object(NOTIFICATION);
        let (mem, _) = program.core.parts();
        let bits = crate::message::load_bits(mem, object);
        crate::message::store_bits(mem, object, 0);
        bits
    }

    #[test]
    fn the_example_in_the_specification() {
        with_devices(|mut program| {
            for arguments in [[ALL_PORTS, EMPTY, 0x40, 4], [ALL, EMPTY + 1, 0, 1]] {
                let narrowed = make(&mut program, number::NARROW, &arguments);
                assert_eq!(narrowed, (Ok(()), None));
            }
            let connected = make(&mut program, number::BIND, &[EMPTY + 1, 0, NOTIFICATION]);
            let connect = DeviceWork::Connect(interrupt(0));
            assert_eq!(connected, (Ok(()), Some(connect)));
            for (port, value) in [(0x43, 0x34), (0x40, 0x9c), (0x40, 0x2e)] {
                let written = make(&mut program, number::PORT_OUT, &[EMPTY, port, 1, value]);
                let work = DeviceWork::PortOut {
                    port: u16::try_from(port).unwrap(),
                    size: PortSize::One,
                    value: u32::try_from(value).unwrap(),
                };
                assert_eq!(written, (Ok(()), Some(work)));
            }
            let driver = program.core.current().unwrap();
            program.core.wait(program.slot(NOTIFICATION)).unwrap();
            // Nobody runs when the timer fires.
            assert_eq!(program.core.schedule(), None);
            assert!(program.core.has_connection());
            assert!(!come(&mut program, 0));
            assert_eq!(program.core.schedule(), Some(driver));
            let registers = program.core.registers().unwrap();
            assert_eq!(registers[MACHINE.registers.badge], 1);
            assert_eq!(registers[MACHINE.registers.number], 0);
            let served = make(&mut program, number::ACKNOWLEDGE, &[EMPTY + 1, 0]);
            assert_eq!(served, (Ok(()), None));
            let past = make(&mut program, number::PORT_OUT, &[EMPTY, 0x44, 1, 0]);
            assert_eq!(past, (Err(Error::OutOfRange), None));
        });
    }

    #[test]
    fn a_line_that_stays_active_is_off_until_it_is_served() {
        with_devices(|mut program| {
            let connect = DeviceWork::Connect(interrupt(16));
            assert_eq!(bind(&mut program, 16, BADGED), Some(connect));
            for _ in 0..2 {
                assert!(come(&mut program, 16));
                assert_eq!(take_bits(&mut program), 4);
                // It cannot come now. If it does, the driver hears nothing new.
                assert!(come(&mut program, 16));
                assert_eq!(take_bits(&mut program), 0);
                let unmask = DeviceWork::Unmask(interrupt(16));
                assert_eq!(acknowledge(&mut program, 16), Some(unmask));
                assert_eq!(take_bits(&mut program), 0);
            }
        });
    }

    #[test]
    fn a_line_that_reports_changes_comes_twice_at_most() {
        with_devices(|mut program| {
            bind(&mut program, 4, BADGED);
            assert!(!come(&mut program, 4));
            assert_eq!(take_bits(&mut program), 4);
            assert_eq!(acknowledge(&mut program, 4), None);
            assert_eq!(take_bits(&mut program), 0);

            assert!(!come(&mut program, 4));
            assert_eq!(take_bits(&mut program), 4);
            for _ in 0..3 {
                assert!(come(&mut program, 4));
                assert_eq!(take_bits(&mut program), 0);
            }
            // The driver hears of the second one now, and must serve it too.
            let unmask = Some(DeviceWork::Unmask(interrupt(4)));
            assert_eq!(acknowledge(&mut program, 4), unmask);
            assert_eq!(take_bits(&mut program), 4);
            assert!(come(&mut program, 4));
            assert_eq!(take_bits(&mut program), 0);
            assert_eq!(acknowledge(&mut program, 4), unmask);
            assert_eq!(take_bits(&mut program), 4);
            assert_eq!(acknowledge(&mut program, 4), None);
            assert_eq!(acknowledge(&mut program, 4), None);
            assert_eq!(take_bits(&mut program), 0);
        });
    }

    #[test]
    fn a_message_always_signals_and_switches_nothing() {
        with_devices(|mut program| {
            assert_eq!(bind(&mut program, 130, BADGED), None);
            for _ in 0..3 {
                assert!(!come(&mut program, 130));
                assert_eq!(take_bits(&mut program), 4);
            }
            assert_eq!(acknowledge(&mut program, 130), None);
            assert_eq!(take_bits(&mut program), 0);
            assert_eq!(bind(&mut program, 130, 0), None);
            assert!(!come(&mut program, 130));
            assert_eq!(take_bits(&mut program), 0);
        });
    }

    #[test]
    fn without_a_connection_lines_are_switched_off() {
        with_devices(|mut program| {
            assert!(!program.core.has_connection());
            for (number, has_line) in [(0, true), (16, true), (2, false), (100, false)] {
                assert_eq!(come(&mut program, number), has_line);
            }
            assert_eq!(acknowledge(&mut program, 16), None);
            for number in [4, 16] {
                bind(&mut program, number, NOTIFICATION);
                assert!(program.core.has_connection());
                let _ = come(&mut program, number);
                let mask = DeviceWork::Mask(interrupt(number));
                assert_eq!(bind(&mut program, number, 0), Some(mask));
                assert!(!program.core.has_connection());
                assert_eq!(acknowledge(&mut program, number), None);
                assert_eq!(take_bits(&mut program), 1);
                assert!(come(&mut program, number));
                assert_eq!(take_bits(&mut program), 0);
            }
        });
    }

    #[test]
    fn a_new_connection_replaces_the_old_one_and_what_was_pending() {
        with_devices(|mut program| {
            program.retype(ObjectType::Notification, 1, EMPTY);
            let other = program.object(EMPTY);
            bind(&mut program, 4, EMPTY);
            assert!(!come(&mut program, 4));
            assert!(come(&mut program, 4));
            assert!(matches!(
                bind(&mut program, 4, BADGED),
                Some(DeviceWork::Connect(_))
            ));
            assert_eq!(acknowledge(&mut program, 4), None);
            assert_eq!(take_bits(&mut program), 0);
            assert!(!come(&mut program, 4));
            assert_eq!(take_bits(&mut program), 4);
            assert_eq!(crate::message::load_bits(program.core.mem(), other), 1);
        });
    }

    /// The time passes in ticks of 10,000 billionths of a second.
    #[test]
    fn the_timer_signals_once_and_not_too_early() {
        with_devices(|mut program| {
            let set = |program: &mut Program, nanoseconds| {
                let (result, work) = make(program, number::SET_TIMER, &[ALL, 176, nanoseconds]);
                assert_eq!((result, work), (Ok(()), None));
            };
            let bits_at = |program: &mut Program, now| {
                program.core.advance(now);
                program.check_rules();
                take_bits(program)
            };
            assert_eq!(bind(&mut program, 176, BADGED), None);
            assert!(!program.core.has_connection());
            set(&mut program, 100_001);
            assert!(program.core.has_connection());
            assert_eq!([10, 11].map(|now| bits_at(&mut program, now)), [0, 4]);
            assert!(!program.core.has_connection());
            assert_eq!(bits_at(&mut program, 500), 0);
            // Replaced, ended, and lost.
            set(&mut program, 100_000);
            set(&mut program, 200_000);
            assert_eq!([519, 520].map(|now| bits_at(&mut program, now)), [0, 4]);
            set(&mut program, 100_000);
            set(&mut program, 0);
            assert_eq!(bits_at(&mut program, 600), 0);
            set(&mut program, 100_000);
            assert_eq!(bind(&mut program, 176, 0), None);
            assert_eq!(bits_at(&mut program, 610), 0);
            assert_eq!(bind(&mut program, 176, BADGED), None);
            // A message with this number comes from a device, and not from the timer.
            assert!(!program.core.interrupt(Interrupt::TIMER));
            assert_eq!(bits_at(&mut program, 700), 0);
        });
    }

    #[test]
    fn a_connection_ends_with_a_revoke_and_not_with_a_delete() {
        with_devices(|mut program| {
            bind(&mut program, 4, BADGED);
            bind(&mut program, 16, NOTIFICATION);
            program.core.delete(program.slot(BADGED));
            program.core.delete(program.slot(ALL));
            program.check_rules();
            assert!(!come(&mut program, 4));
            assert_eq!(take_bits(&mut program), 4);
            let notification = program.slot(NOTIFICATION);
            let run = program.core.revoke(notification, &mut steps(9));
            assert_eq!(run, Ok(crate::ops::Progress::Done));
            assert!(!program.core.has_connection());
            for number in [4, 16] {
                assert!(come(&mut program, number));
            }
            assert_eq!(take_bits(&mut program), 0);
        });
    }

    #[test]
    fn a_connection_keeps_the_notification_alive() {
        with_devices(|mut program| {
            let driver = program.make_thread(40, 50);
            program.core.start(program.slot(40)).unwrap();
            assert_eq!(program.core.schedule(), Some(driver));
            let object = program.object(NOTIFICATION);
            bind(&mut program, 4, BADGED);
            program.core.wait(program.slot(NOTIFICATION)).unwrap();
            for index in [NOTIFICATION, BADGED, WAIT_ONLY] {
                program.core.delete(program.slot(index));
            }
            assert_eq!(program.core.oldest_dying(), None);
            assert!(!come(&mut program, 4));
            assert_eq!(program.core.schedule(), Some(driver));
            let registers = program.core.registers().unwrap();
            assert_eq!(registers[MACHINE.registers.badge], 4);

            // Now somebody waits when the connection, the last capability, goes.
            let wait = crate::message::Wait {
                state: State::AwaitingSignal,
                place: Some(object),
                ..crate::message::Wait::NONE
            };
            let (mem, watched) = program.core.parts();
            crate::message::start_wait(mem, &mut watched.threads, driver, wait);
            assert!(program.core.schedule().is_some());
            bind(&mut program, 4, 0);
            assert!(program.core.oldest_dying().is_some());
            let _ = program.core.sweep(&mut steps(9));
            assert_eq!(load_state(program.core.mem(), driver), State::Ready);
            program.check_rules();
        });
    }

    #[test]
    fn checks_come_in_the_order_of_the_specification() {
        use Error::{
            EmptySlot, InvalidCount, InvalidInterrupt, InvalidSize, InvalidSlot, MissingRight,
            OutOfRange, SlotInUse, WrongKind,
        };
        with_devices(|mut program| {
            // Interrupts 1 to 40, and the ports 0x60 to 0x64.
            let (some, ports) = (EMPTY, EMPTY + 1);
            for arguments in [[ALL, some, 1, 40], [ALL_PORTS, ports, 0x60, 5]] {
                let narrowed = make(&mut program, number::NARROW, &arguments);
                assert_eq!(narrowed, (Ok(()), None));
            }
            // Slot 99 does not exist, and slot 50 is empty.
            for (number, arguments, error) in [
                (number::NARROW, [99, 99, 0, 0], InvalidCount),
                (number::NARROW, [50, 99, 0, 1], InvalidSlot),
                (number::NARROW, [50, 1, 0, 1], EmptySlot),
                (number::NARROW, [NOTIFICATION, 1, 0, 1], WrongKind),
                (number::NARROW, [some, 1, 0, 1], OutOfRange),
                (number::NARROW, [some, 1, 1, 41], OutOfRange),
                (number::NARROW, [some, 1, 40, u64::MAX], OutOfRange),
                (number::NARROW, [ALL, 1, 0, 178], OutOfRange),
                (number::NARROW, [ALL_PORTS, 1, 65_536, 1], OutOfRange),
                (number::NARROW, [some, 1, 1, 40], SlotInUse),
                (number::NARROW, [some, some, 1, 40], SlotInUse),
                (number::BIND, [50, 999, 99, 0], InvalidSlot),
                (number::BIND, [50, 999, 50 << 32, 0], EmptySlot),
                (number::BIND, [50, 999, 50, 0], EmptySlot),
                (number::BIND, [ports, 999, 50, 0], WrongKind),
                (number::BIND, [some, 0, 50, 0], OutOfRange),
                (number::BIND, [some, 41, 50, 0], OutOfRange),
                (number::BIND, [ALL, u64::MAX, 50, 0], OutOfRange),
                (number::BIND, [some, 2, 50, 0], InvalidInterrupt),
                (number::BIND, [some, 24, 0, 0], InvalidInterrupt),
                (number::BIND, [some, 1, 50, 0], EmptySlot),
                (number::BIND, [some, 1, ports, 0], WrongKind),
                (number::BIND, [some, 1, WAIT_ONLY, 0], MissingRight),
                (number::ACKNOWLEDGE, [99, 999, 0, 0], InvalidSlot),
                (number::ACKNOWLEDGE, [50, 999, 0, 0], EmptySlot),
                (number::ACKNOWLEDGE, [ports, 999, 0, 0], WrongKind),
                (number::ACKNOWLEDGE, [some, 41, 0, 0], OutOfRange),
                (number::ACKNOWLEDGE, [some, 2, 0, 0], InvalidInterrupt),
                (number::MESSAGE_OF, [50, 999, DEVICES, 0], EmptySlot),
                (number::MESSAGE_OF, [ports, 999, DEVICES, 0], WrongKind),
                (number::MESSAGE_OF, [some, 128, DEVICES, 0], OutOfRange),
                (number::MESSAGE_OF, [some, 1, DEVICES, 0], InvalidInterrupt),
                (number::MESSAGE_OF, [ALL, 127, DEVICES, 0], InvalidInterrupt),
                (number::MESSAGE_OF, [ALL, 176, DEVICES, 0], InvalidInterrupt),
                (number::SET_TIMER, [99, 999, 1, 0], InvalidSlot),
                (number::SET_TIMER, [50, 999, 1, 0], EmptySlot),
                (number::SET_TIMER, [ports, 999, 1, 0], WrongKind),
                (number::SET_TIMER, [some, 176, 1, 0], OutOfRange),
                (number::SET_TIMER, [ALL, 177, 1, 0], OutOfRange),
                (number::SET_TIMER, [ALL, 175, 1, 0], InvalidInterrupt),
                (number::SET_TIMER, [ALL, 1, 0, 0], InvalidInterrupt),
                (number::PORT_IN, [99, 0, 3, 0], InvalidSize),
                (number::PORT_IN, [99, 0, 0, 0], InvalidSize),
                (number::PORT_IN, [99, 0, 1, 0], InvalidSlot),
                (number::PORT_IN, [50, 0, 1, 0], EmptySlot),
                (number::PORT_IN, [some, 0, 1, 0], WrongKind),
                (number::PORT_IN, [ports, 0x5f, 1, 0], OutOfRange),
                (number::PORT_IN, [ports, 0x64, 2, 0], OutOfRange),
                (number::PORT_IN, [ports, 0x62, 4, 0], OutOfRange),
                (number::PORT_IN, [ALL_PORTS, 65_535, 2, 0], OutOfRange),
                (number::PORT_IN, [ALL_PORTS, u64::MAX, 4, 0], OutOfRange),
                (number::PORT_OUT, [99, 0, 8, 0], InvalidSize),
                (number::PORT_OUT, [50, 0, 1, 0], EmptySlot),
                (number::PORT_OUT, [some, 0, 1, 0], WrongKind),
                (number::PORT_OUT, [ports, 0x65, 1, 0], OutOfRange),
            ] {
                let result = make(&mut program, number, &arguments);
                assert_eq!(result, (Err(error), None), "call {number}: {arguments:?}");
            }
            assert!(!program.core.has_connection());
        });
    }

    #[test]
    fn a_failed_bind_keeps_the_old_connection() {
        with_devices(|mut program| {
            bind(&mut program, 4, BADGED);
            assert!(!come(&mut program, 4));
            let failed = make(&mut program, number::BIND, &[ALL, 4, WAIT_ONLY]);
            assert_eq!(failed, (Err(Error::MissingRight), None));
            assert!(come(&mut program, 4), "one is still pending");
        });
    }

    #[test]
    fn results_come_in_registers() {
        with_devices(|mut program| {
            let format = MACHINE.registers;
            for number in [128, 175] {
                let result = make(
                    &mut program,
                    number::MESSAGE_OF,
                    &[ALL, number, DEVICES, 24],
                );
                assert_eq!(result, (Ok(()), None));
                let mut expected = [0x77; REGISTERS];
                expected[format.number] = 0;
                expected[format.arguments[2]] = DEVICES;
                expected[format.arguments[3]] = 24;
                expected[format.badge] = 0xfee0_3000;
                expected[format.label] = 64 + number;
                assert_eq!(program.core.registers(), Some(expected));
            }
            for (size, bytes) in [(PortSize::One, 1), (PortSize::Two, 2), (PortSize::Four, 4)] {
                let port = 65_536 - bytes;
                let result = make(&mut program, number::PORT_IN, &[ALL_PORTS, port, bytes]);
                let port = u16::try_from(port).unwrap();
                assert_eq!(result, (Ok(()), Some(DeviceWork::PortIn { port, size })));
                program.core.set_port_value(0x89ab_cdef);
                let registers = program.core.registers().unwrap();
                assert_eq!(registers[format.badge], 0x89ab_cdef);
                assert_eq!(registers[format.number], 0);
            }
        });
    }

    #[test]
    fn bits_that_do_not_fit_are_not_written() {
        with_devices(|mut program| {
            for (bytes, expected) in [(1, 0xef), (2, 0xcdef), (4, 0x89ab_cdef)] {
                let value = 0x0123_4567_89ab_cdef;
                let arguments = [ALL_PORTS, 0x80, bytes, value];
                let (result, work) = make(&mut program, number::PORT_OUT, &arguments);
                assert_eq!(result, Ok(()));
                let Some(DeviceWork::PortOut { value, .. }) = work else {
                    panic!("{work:?}");
                };
                assert_eq!(value, expected);
            }
        });
    }

    #[test]
    fn ranges_behave_like_other_capabilities() {
        with_devices(|mut program| {
            let at = |program: &Program, index| program.slot(index);
            for (source, target, first, count) in [
                (ALL, EMPTY, 10, 20),
                (EMPTY, EMPTY + 1, 12, 4),
                (EMPTY, EMPTY + 2, 10, 1),
                (ALL_PORTS, EMPTY + 3, 0x60, 5),
            ] {
                let arguments = [source, target, first, count];
                let narrowed = make(&mut program, number::NARROW, &arguments);
                assert_eq!(narrowed, (Ok(()), None));
            }
            // Its children take the place of the one that is gone, among all.
            program.core.delete(at(&program, EMPTY));
            program.check_rules();
            let next = program.core.first_child(at(&program, ALL));
            assert_eq!(next, Some(at(&program, EMPTY + 2)));

            // A copy, a move, and no badge.
            let copied = make(&mut program, number::COPY, &[EMPTY + 1, EMPTY, 0, 0]);
            assert_eq!(copied, (Ok(()), None));
            let badged = make(&mut program, number::COPY, &[ALL, EMPTY + 9, 7, 1]);
            assert_eq!(badged, (Err(Error::InvalidBadge), None));
            let moved = make(&mut program, number::MOVE, &[ALL, EMPTY + 9]);
            assert_eq!(moved, (Ok(()), None));
            let copy = program.core.cap(at(&program, EMPTY));
            let expected = Cap::Interrupts {
                first: 12,
                count: 4,
            };
            assert_eq!(copy, expected);

            // The ranges below the root stay behind all objects.
            program.core.delete(at(&program, EMPTY + 9));
            program.check_rules();
            let size = SizeBits::new(20).unwrap();
            let device = PhysAddr::new(1 << 40);
            program
                .core
                .boot_untyped(at(&program, 50), device, size, true);
            program.check_rules();
            let ports = at(&program, ALL_PORTS);
            let run = program.core.revoke(ports, &mut steps(9));
            assert_eq!(run, Ok(crate::ops::Progress::Done));
            assert_eq!(program.core.cap(at(&program, EMPTY + 3)), Cap::Empty);
            program.check_rules();
        });
    }

    #[test]
    fn an_interrupt_ends_a_wait_for_a_message() {
        with_devices(|mut program| {
            let format = MACHINE.registers;
            program.retype(ObjectType::Endpoint, 1, EMPTY);
            let driver = program.make_thread(40, 50);
            program.core.start(program.slot(40)).unwrap();
            bind(&mut program, 4, BADGED);
            assert_eq!(program.core.schedule(), Some(driver));
            let mut registers = [7; REGISTERS];
            registers[format.number] = number::RECV;
            registers[format.arguments[0]] = EMPTY;
            registers[format.reply] = 0;
            registers[format.arrived] = WAIT_ONLY;
            program.core.save_registers(&registers);
            assert_eq!(handle(&mut program.core, &mut steps(1)), None);
            assert_eq!(program.core.current(), None);
            program.check_rules();
            assert!(!come(&mut program, 4));
            assert_eq!(program.core.schedule(), Some(driver));
            let registers = program.core.registers().unwrap();
            assert_eq!(registers[format.number], 0);
            assert_eq!(registers[format.badge], 4);
            assert_eq!(registers[format.arrived], abi::arrived::SIGNAL);
            assert_eq!(take_bits(&mut program), 0);
        });
    }

    #[test]
    fn a_range_can_be_sent() {
        with_devices(|mut program| {
            let format = MACHINE.registers;
            program.retype(ObjectType::Endpoint, 1, EMPTY);
            let driver = program.make_thread(40, 50);
            program.core.start(program.slot(40)).unwrap();
            assert_eq!(program.core.schedule(), Some(driver));
            let mut registers = [0; REGISTERS];
            registers[format.target] = EMPTY + 1;
            program.core.save_registers(&registers);
            program.core.recv(program.slot(EMPTY), None, None).unwrap();
            assert!(program.core.schedule().is_some());
            let mut registers = [0; REGISTERS];
            registers[format.capability] = ALL_PORTS;
            program.core.save_registers(&registers);
            let ports = program.core.find(SlotName::from_raw(ALL_PORTS)).unwrap();
            program.core.send(program.slot(EMPTY), Some(ports)).unwrap();
            let arrived = program.core.cap(program.slot(EMPTY + 1));
            assert_eq!(arrived, program.core.cap(ports));
            program.check_rules();
        });
    }

    #[test]
    fn nothing_has_a_source_before_boot_says_so() {
        with_program(|mut program| {
            let [interrupts, ports, devices] =
                [ALL, ALL_PORTS, DEVICES].map(|index| program.slot(index));
            program.core.boot_ranges(interrupts, ports, devices);
            for number in [1, 130] {
                let bound = program.core.bind(interrupts, number, None);
                assert_eq!(bound, Err(Error::InvalidInterrupt));
                assert!(!program.core.interrupt(interrupt(number)));
            }
            assert!(!program.core.has_connection());
            program.check_rules();
        });
    }

    #[test]
    #[should_panic(expected = "a table for connections already")]
    fn boot_makes_only_one_table() {
        with_devices(|mut program| {
            let table = PhysAddr::new(CONNECTIONS + 0x4000);
            program.core.boot_interrupts(table, sources());
        });
    }

    #[test]
    #[should_panic(expected = "interrupt 128 cannot have the source Changes")]
    fn boot_refuses_a_line_for_a_message() {
        with_program(|mut program| {
            let mut sources = sources();
            sources[128] = Source::Changes;
            let table = PhysAddr::new(CONNECTIONS);
            program.core.boot_interrupts(table, sources);
        });
    }

    #[test]
    #[should_panic(expected = "already holds a capability")]
    fn boot_refuses_one_slot_for_two_ranges() {
        with_program(|mut program| {
            let (slot, other) = (program.slot(EMPTY), program.slot(EMPTY + 1));
            program.core.boot_ranges(slot, other, slot);
        });
    }

    #[test]
    #[should_panic(expected = "would be copied into itself")]
    fn a_connection_cannot_be_bound_to_itself() {
        with_devices(|mut program| {
            bind(&mut program, 4, BADGED);
            let own = program.core.devices().connection(interrupt(4));
            let _ = program.core.bind(program.slot(ALL), 4, own);
        });
    }

    /// A line as the interrupt controller sees it.
    #[derive(Clone, Copy)]
    struct Hardware {
        /// Whether it is switched on.
        is_on: bool,
        /// How many interrupts have come since the last `bind` or `acknowledge`.
        came: u32,
    }

    /// Makes random calls about devices while interrupts come, and switches the
    /// lines as the kernel does. The rules must hold after each step, and no line may
    /// come more than twice before the driver has served it.
    fn run_random_calls(seed: u64, calls: u32) {
        with_devices(|mut program| {
            let mut numbers = Numbers(seed);
            let off = Hardware {
                is_on: false,
                came: 0,
            };
            let mut lines = [off; Interrupt::COUNT];
            for _ in 0..calls {
                let number = numbers.one_of(&[1, 4, 16, 17, 130, 176]);
                // Often one that exists.
                let [a, b] = [0; 2].map(|_| numbers.one_of(&[20, 21, 22, 30, 31, 32, 33, 60, 61]));
                let (call, arguments) = match numbers.below(12) {
                    0 | 1 => (number::BIND, [ALL, number, numbers.one_of(&[0, 20, 21, b])]),
                    2 | 3 => (number::ACKNOWLEDGE, [ALL, number, 0]),
                    4 => (number::NARROW, [a, b, numbers.below(20)]),
                    5 => (number::COPY, [a, b, 7]),
                    6 => (number::MOVE, [30 + a % 4, 30 + b % 4, 0]),
                    7 => (number::DELETE, [30 + a % 4, 0, 0]),
                    8 if numbers.below(4) == 0 => (number::REVOKE, [a, 0, 0]),
                    9 => (number::SET_TIMER, [ALL, 176, numbers.below(400_000)]),
                    10 => {
                        let now = program.core.now() + numbers.below(40);
                        program.core.advance(now);
                        program.check_rules();
                        let end = program.core.devices().timer();
                        assert!(end.is_none_or(|end| end > now), "a signal is missing");
                        continue;
                    }
                    _ => {
                        let line = &mut lines[usize::try_from(number).unwrap()];
                        if number >= 128 || line.is_on {
                            line.came += 1;
                            assert!(number >= 128 || line.came <= 2, "{number}");
                            let is_masked = program.core.interrupt(interrupt(number));
                            line.is_on &= !is_masked;
                        }
                        continue;
                    }
                };
                let arguments = [
                    arguments[0],
                    arguments[1],
                    arguments[2],
                    1 + numbers.below(9),
                ];
                // A copy with a badge fails if there is one, so this often has none.
                let arguments = if call == number::COPY {
                    [arguments[0], arguments[1], 7, 0]
                } else {
                    arguments
                };
                let (_, work) = make(&mut program, call, &arguments);
                let (line, is_on) = match work {
                    Some(DeviceWork::Connect(line) | DeviceWork::Unmask(line)) => (line, true),
                    Some(DeviceWork::Mask(line)) => (line, false),
                    _ => {
                        if call == number::ACKNOWLEDGE {
                            lines[usize::try_from(number).unwrap()].came = 0;
                        }
                        continue;
                    }
                };
                // After `acknowledge` of a line that came again, one is pending.
                let is_pending = program.core.devices().pending(line) != Pending::Nothing && is_on;
                lines[line.index()] = Hardware {
                    is_on,
                    came: u32::from(is_pending),
                };
            }
        });
    }

    #[test]
    fn random_calls_keep_the_rules() {
        let (seeds, calls) = if cfg!(miri) { (1, 20) } else { (60, 100) };
        for seed in 1..=seeds {
            run_random_calls(0x1357_9bdf_0246_8ace ^ seed, calls);
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    /// Whatever a device and its driver do, in any order: a line is switched off
    /// exactly while it must be, it comes at most twice for each `acknowledge`, and
    /// nothing is lost. If the device called after the last signal, the driver gets
    /// another one directly after `acknowledge`, or the line is on again and still
    /// active.
    ///
    /// The proof looks at one step from any state that the conditions allow, so it
    /// holds for any number of steps.
    #[kani::proof]
    fn no_call_of_a_device_is_lost() {
        let stays_active = kani::any();
        let source = if stays_active {
            Source::StaysActive
        } else {
            Source::Changes
        };
        let pending = match kani::any::<u8>() {
            0 => Pending::Nothing,
            1 => Pending::Waiting,
            _ => Pending::CameAgain,
        };
        // Whether the line is on, whether the driver has a signal that it has not
        // acknowledged, and whether the device called after that signal.
        let states = |pending: Pending| {
            let must_serve = pending != Pending::Nothing;
            let is_on = match source {
                Source::StaysActive => !must_serve,
                _ => pending != Pending::CameAgain,
            };
            (is_on, must_serve)
        };
        let (is_on, must_serve) = states(pending);
        let called_again: bool = kani::any();
        // TRUST: the starting point of the proof by induction. A line that stays
        // active never comes twice. For the other kind, the core knows of the call.
        kani::assume(if stays_active {
            pending != Pending::CameAgain
        } else {
            called_again == (pending == Pending::CameAgain)
        });

        if kani::any() {
            // The device calls. While the line is off, the core learns nothing.
            if !is_on {
                assert!(must_serve);
                assert!(stays_active || pending == Pending::CameAgain);
                return;
            }
            let after = arrive(source, pending);
            assert!(states(after.pending) == (!after.switch, true));
            assert!(after.signal != must_serve);
            assert!(!stays_active || after.pending == Pending::Waiting);
            assert!((after.pending == Pending::CameAgain) == (must_serve && !stays_active));
        } else {
            let after = acknowledge(source, pending);
            let is_on_after = is_on || after.switch;
            assert!(is_on_after);
            assert!(states(after.pending) == (true, after.signal));
            assert!(stays_active || after.signal == called_again);
            assert!(after.pending != Pending::CameAgain);
        }
    }

    /// Whatever a program asks for, an access touches only ports of the range.
    #[kani::proof]
    fn an_access_stays_in_its_range() {
        let Ok(size) = PortSize::new(kani::any()) else {
            return;
        };
        let range = Range {
            first: kani::any(),
            count: kani::any(),
        };
        let port: u64 = kani::any();
        let touched = Range {
            first: port,
            count: size.bytes(),
        };
        // TRUST: rule 13 of the invariants, which `check_all` tests.
        kani::assume(range.first < PORTS && range.count <= PORTS - range.first);
        if range.includes(touched) {
            let last = port + size.bytes() - 1;
            assert!(port >= range.first && last < range.first + range.count);
            assert!(u16::try_from(last).is_ok());
        }
    }
}
