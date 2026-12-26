//! Interrupts and ports, as `docs/spec/devices.md` describes them, and the states of
//! lines from the table in `docs/design/devices.md`.
//!
//! The kernel's table for connections is a CapTable like others. So nothing here
//! says that a connection ends when somebody revokes its Notification: that follows.

use std::collections::BTreeSet;

use abi::Error;
use kcore::cap::Rights;

use super::{Capability, Held, Kind, Model, SLOT};
use crate::common::device::{PORTS, Work, fitting};
use crate::common::wires::{FIRST_MESSAGE, INTERRUPTS, TIMER, Wire, wire};

/// How many places devices can have.
const PLACES: u64 = 65_536;

/// What the kernel knows about interrupts besides the connections.
#[derive(Clone, Debug, Default)]
pub(super) struct Lines {
    /// The address of the kernel's table, once there is one.
    table: Option<u64>,
    /// The numbers whose driver must still call `acknowledge`.
    waiting: BTreeSet<u64>,
    /// Those of them that came again in the meantime.
    again: BTreeSet<u64>,
    /// The lines that are switched on. This is what the hardware does with the work
    /// that the kernel is asked for. All are off at first.
    on: BTreeSet<u64>,
    /// How many ticks must still pass until the timer signals, if somebody has asked for
    /// that.
    pub(super) timer: Option<u64>,
    /// How many ticks have passed since boot.
    time: u64,
}

/// "how many nanoseconds have passed since boot […], rounded down".
fn nanoseconds(ticks: u64, per_second: u64) -> u64 {
    let product = u128::from(ticks) * 1_000_000_000;
    u64::try_from(product / u128::from(per_second)).unwrap()
}

/// "asks for one signal, at the earliest after this time": the smallest number of ticks
/// that take at least so long. "The longest time is one hour."
fn ticks_for(nanoseconds: u64, per_second: u64) -> u64 {
    let hour = 3_600_000_000_000;
    let product = u128::from(nanoseconds.min(hour)) * u128::from(per_second);
    u64::try_from(product.div_ceil(1_000_000_000)).unwrap()
}

/// Reports whether the numbers `first` to `first + count - 1` all lie in a range.
/// The sum may be too large for 64 bits.
fn lies_in(first: u64, count: u64, range: (u64, u64)) -> bool {
    let end = |first, count| u128::from(first) + u128::from(count);
    first >= range.0 && end(first, count) <= end(range.0, range.1)
}

impl Model {
    /// "The kernel has a CapTable of its own with 256 slots, made at boot".
    pub fn boot_interrupts(&mut self, table: u64) {
        self.boot_table(table, 14);
        self.lines.table = Some(table);
    }

    /// "All of them, in slot 4", "in slot 5" and "in slot 7". They are the last children of
    /// the root.
    ///
    /// AMBIGUOUS: which of them comes first. This takes the order of the slots.
    pub fn boot_ranges(&mut self, interrupts: u64, ports: u64, devices: u64) {
        for (slot, kind, count) in [
            (interrupts, Kind::Interrupts, INTERRUPTS),
            (ports, Kind::Ports, PORTS),
            (devices, Kind::Devices, PLACES),
        ] {
            let last = self.node(self.root).children.len();
            self.insert(slot, Capability::range(kind, 0, count), self.root, last);
        }
    }

    /// Returns the kernel's table, which no program can name.
    pub fn interrupt_table(&self) -> Option<u64> {
        self.lines.table
    }

    /// "Interrupt `n` has slot `n + 2`."
    pub fn connection_slot(&self, number: u64) -> Option<u64> {
        Some(self.lines.table? + (number + 2) * SLOT)
    }

    /// Returns the capability that an interrupt is connected with.
    pub fn connection(&self, number: u64) -> Option<Capability> {
        self.cap(self.connection_slot(number)?)
    }

    /// Reports whether any interrupt is connected. "The timer counts only while a time is
    /// running that somebody has asked for."
    pub fn has_connection(&self) -> bool {
        let is_silent = |number| number == TIMER && self.lines.timer.is_none();
        (0..INTERRUPTS).any(|number| self.connection(number).is_some() && !is_silent(number))
    }

    /// Returns the time since boot in nanoseconds, as `set_timer` returns it.
    pub fn time(&self) -> u64 {
        nanoseconds(self.lines.time, self.rules.ticks_per_second)
    }

    /// Returns how many ticks must still pass until the timer signals.
    pub fn timer(&self) -> Option<u64> {
        self.lines.timer
    }

    /// Returns the time until the kernel must look again. "It comes when the kernel is
    /// entered next, which the timer brings about": also while nobody runs.
    pub(super) fn time_left(&self) -> Option<u64> {
        let turn = self.current().and_then(|thread| self.thread(thread)?.left);
        [turn, self.lines.timer].into_iter().flatten().min()
    }

    /// Lets time pass. "The signal goes to the Notification that is connected when the time
    /// is over. If there is none, no signal comes, also not after a later `bind`."
    pub(super) fn time_passes(&mut self, ticks: u64) {
        self.lines.time += ticks;
        let Some(left) = self.lines.timer else {
            return;
        };
        self.lines.timer = Some(left.saturating_sub(ticks)).filter(|left| *left > 0);
        if self.lines.timer.is_some() {
            return;
        }
        if self.connection(TIMER).is_some() {
            self.happened("the time is over".to_owned());
            self.signal_connection(TIMER);
        } else {
            self.happened("the time is over without a connection".to_owned());
        }
    }

    /// Reports whether a driver has heard of this interrupt and must acknowledge it.
    pub fn is_waiting(&self, number: u64) -> bool {
        self.lines.waiting.contains(&number)
    }

    /// Reports whether hardware can still send this interrupt.
    ///
    /// A line that stays active sends nothing while it is off. An interrupt from
    /// another line can be on its way while the kernel switches the line off.
    pub fn can_come(&self, number: u64) -> bool {
        match wire(number) {
            Wire::Missing => false,
            Wire::StaysActive => !(self.is_waiting(number) && self.connection(number).is_some()),
            // Any device that sends messages can send one with the number of the timer.
            Wire::Changes | Wire::Message | Wire::Timer => true,
        }
    }

    /// Makes one of the calls 22 to 28, or 32, for the current Thread.
    pub(super) fn device_call(&mut self, caller: u64, number: u64) -> Result<Option<Work>, Error> {
        let format = self.rules.format;
        let registers = self.threads[&caller].registers;
        let [first, second, third, fourth, _] = format.arguments.map(|place| registers[place]);
        match number {
            // narrow(source, target, first, count)
            22 => {
                if fourth == 0 {
                    return Err(Error::InvalidCount);
                }
                let source = self.named(caller, first)?;
                let target = self.named(caller, second)?;
                let cap = self.cap(source).ok_or(Error::EmptySlot)?;
                let range = cap.range.ok_or(Error::WrongKind)?;
                if !lies_in(third, fourth, range) {
                    return Err(Error::OutOfRange);
                }
                self.must_be_empty(target)?;
                // "The new one is a child of the source." As for `copy`, it becomes
                // the first one.
                self.insert(
                    target,
                    Capability::range(cap.kind, third, fourth),
                    source,
                    0,
                );
                Ok(None)
            }
            // bind(interrupts, number, notification)
            23 => {
                let slot = self.named(caller, first)?;
                let notification = self.named_or_none(caller, third)?;
                self.usable_interrupt(slot, second)?;
                if let Some(notification) = notification {
                    let (_, rights, _) = self.with_rights(notification, Kind::Notification)?;
                    if !rights.write {
                        return Err(Error::MissingRight);
                    }
                }
                Ok(self.bind(second, notification))
            }
            // acknowledge(interrupts, number)
            24 => {
                let slot = self.named(caller, first)?;
                self.usable_interrupt(slot, second)?;
                Ok(self.acknowledge(second))
            }
            // message_of(interrupts, number, devices, place)
            25 => {
                let slot = self.named(caller, first)?;
                let devices = self.named(caller, third)?;
                let cap = self.cap_of(slot, Kind::Interrupts)?;
                if !lies_in(second, 1, cap.range.unwrap()) {
                    return Err(Error::OutOfRange);
                }
                if !(FIRST_MESSAGE..TIMER).contains(&second) {
                    return Err(Error::InvalidInterrupt);
                }
                let is_limited = self.give_number(second, devices, fourth)?;
                let (address, value) = if is_limited {
                    // docs/design/iommu.md: the value is the position in the device's table.
                    (0xfee0_0000, second - FIRST_MESSAGE)
                } else {
                    (self.rules.message.0, self.rules.message.1 + second)
                };
                self.put(caller, format.badge, address);
                self.put(caller, format.label, value);
                Ok(None)
            }
            // connect_device(devices, place, space)
            32 => {
                let devices = self.named(caller, first)?;
                let space = self.named_or_none(caller, third)?;
                self.connect_device(devices, second, space)?;
                Ok(None)
            }
            // port_in(ports, port, size) and port_out(ports, port, size, value)
            26 | 27 => {
                if ![1, 2, 4].contains(&third) {
                    return Err(Error::InvalidSize);
                }
                let slot = self.named(caller, first)?;
                let cap = self.cap_of(slot, Kind::Ports)?;
                if !lies_in(second, third, cap.range.unwrap()) {
                    return Err(Error::OutOfRange);
                }
                let (port, size) = (second, third);
                Ok(Some(if number == 26 {
                    Work::In { port, size }
                } else {
                    let value = fitting(fourth, size);
                    Work::Out { port, size, value }
                }))
            }
            // set_timer(interrupts, number, nanoseconds)
            28 => {
                let slot = self.named(caller, first)?;
                self.usable_interrupt(slot, second)?;
                if second != TIMER {
                    return Err(Error::InvalidInterrupt);
                }
                let ticks = ticks_for(third, self.rules.ticks_per_second);
                let old = self.lines.timer;
                self.lines.timer = (third > 0).then_some(ticks);
                let does = match (old, third) {
                    (None, 0) => "finds no time to end",
                    (Some(_), 0) => "ends a time",
                    (None, _) => "starts a time",
                    (Some(_), _) => "replaces a time",
                };
                self.happened(format!("set_timer {does}"));
                self.put(caller, format.badge, self.time());
                Ok(None)
            }
            other => panic!("the model does not know call {other}"),
        }
    }

    /// "`interrupts` holds Interrupts, `number` is in its range, it is a message or the
    /// computer has a line with this number".
    fn usable_interrupt(&self, slot: u64, number: u64) -> Result<(), Error> {
        let cap = self.cap_of(slot, Kind::Interrupts)?;
        if !lies_in(number, 1, cap.range.unwrap()) {
            return Err(Error::OutOfRange);
        }
        if wire(number) == Wire::Missing {
            return Err(Error::InvalidInterrupt);
        }
        Ok(())
    }

    /// "`bind` deletes what is there and copies the capability for the Notification
    /// into it".
    fn bind(&mut self, number: u64, notification: Option<u64>) -> Option<Work> {
        let slot = self.connection_slot(number).unwrap();
        let had = self.cap(slot).is_some();
        self.delete(slot);
        // AMBIGUOUS: the text does not say what a new connection does with an
        // interrupt that the old driver has not acknowledged. "Set up a line for a new
        // connection and switch it on": so it starts as if nothing had come.
        self.lines.waiting.remove(&number);
        self.lines.again.remove(&number);
        let is_line = wire(number).is_line();
        if let Some(source) = notification {
            let what = if had { "replaces" } else { "makes" };
            self.happened(format!("bind {what} a connection"));
            self.copy(source, slot, Rights::ALL, 0).unwrap();
            self.lines.on.insert(number);
            // AMBIGUOUS: `Connect` is for a line, and a message has none.
            is_line.then_some(Work::Connect(number))
        } else {
            let what = if had { "ends a" } else { "finds no" };
            self.happened(format!("bind {what} connection"));
            self.lines.on.remove(&number);
            // AMBIGUOUS: this also asks for it if there was no connection. After a
            // `revoke`, the line is still on.
            is_line.then_some(Work::Mask(number))
        }
    }

    /// The column "`acknowledge`" of the table.
    fn acknowledge(&mut self, number: u64) -> Option<Work> {
        if self.connection(number).is_none() {
            self.happened("acknowledge without a connection".to_owned());
            return None;
        }
        let was_waiting = self.lines.waiting.remove(&number);
        let came_again = self.lines.again.remove(&number);
        let state = match (was_waiting, came_again) {
            (_, true) => "that came again",
            (true, _) => "that waits",
            _ => "that has not come",
        };
        self.happened(format!("acknowledge {:?} {state}", wire(number)));
        match wire(number) {
            // AMBIGUOUS: "Clear waiting, unmask" also if it is not waiting. That does
            // no harm, because the line is on already.
            Wire::StaysActive => {
                self.lines.on.insert(number);
                Some(Work::Unmask(number))
            }
            Wire::Changes if came_again => {
                self.lines.waiting.insert(number);
                self.lines.on.insert(number);
                self.signal_connection(number);
                Some(Work::Unmask(number))
            }
            _ => None,
        }
    }

    /// An interrupt has come: the first column of the table. Returns whether its line
    /// must be masked.
    pub fn interrupt(&mut self, number: u64) -> bool {
        let wire = wire(number);
        if wire == Wire::Timer {
            // "each `set_timer` brings at most one signal", whatever a device sends.
            self.happened("a device sends the number of the timer".to_owned());
            return false;
        }
        let is_masked = if self.connection(number).is_none() {
            self.happened(format!("{wire:?} comes without a connection"));
            // "Without a connection, a line is switched off, and a message is ignored."
            wire.is_line()
        } else if wire == Wire::Changes && self.is_waiting(number) {
            self.happened("Changes comes again".to_owned());
            self.lines.again.insert(number);
            true
        } else {
            self.happened(format!("{wire:?} comes"));
            if wire.is_line() {
                self.lines.waiting.insert(number);
            }
            self.signal_connection(number);
            wire == Wire::StaysActive
        };
        if is_masked {
            self.lines.on.remove(&number);
        }
        is_masked
    }

    /// "the kernel sets the bits of the badge there, as `signal` does."
    fn signal_connection(&mut self, number: u64) {
        let cap = self.connection(number).unwrap();
        let does = if self.receiver_of(cap.address).is_some() {
            "ends a recv"
        } else if self.waiting_at(cap.address).is_empty() {
            "sets bits"
        } else {
            "wakes a Thread"
        };
        self.happened(format!("interrupt {does}"));
        self.signal(cap.address, if cap.badge == 0 { 1 } else { cap.badge });
    }

    /// Notes for the tally that a connection has ended by itself.
    pub(super) fn notice_lost_connection(&mut self, slot: u64) {
        let table = self.lines.table;
        let last = |table: u64| table + (INTERRUPTS + 1) * SLOT;
        if table.is_some_and(|table| slot > table && slot <= last(table)) {
            self.happened("a connection ends".to_owned());
        }
    }

    /// "`port_in` [returns] the value that it has read", in `rdi`.
    pub fn set_port_value(&mut self, value: u32) {
        if let Some(caller) = self.current() {
            self.put(caller, self.rules.format.badge, value.into());
        }
    }

    pub(super) fn forget_second_interrupt(&mut self, number: u64) {
        self.lines.again.remove(&number);
    }

    /// Checks rule 25, the rules 10, 11 and 13 for ranges, and that every line is on
    /// exactly while somebody can hear of it.
    pub(super) fn check_devices(&self) -> Result<(), String> {
        let broken = |rule: u8, slot: u64| Err(format!("rule {rule} is broken at {slot:#x}"));
        for (slot, node) in &self.nodes {
            let mut seen_range = false;
            for child in &node.children {
                let range = |slot| self.cap(slot).and_then(|cap| cap.range);
                let kind = |slot| self.cap(slot).map(|cap| cap.kind);
                let Some((first, count)) = range(*child) else {
                    if seen_range {
                        return broken(11, *child);
                    }
                    continue;
                };
                seen_range = true;
                let limit = match kind(*child).unwrap() {
                    Kind::Interrupts => INTERRUPTS,
                    Kind::Devices => PLACES,
                    _ => PORTS,
                };
                if count == 0 || !lies_in(first, count, (0, limit)) {
                    return broken(13, *child);
                }
                let is_below = |outer| kind(*slot) == kind(*child) && lies_in(first, count, outer);
                if node.held != Held::Root && !range(*slot).is_some_and(is_below) {
                    return broken(10, *child);
                }
            }
        }
        let Some(table) = self.lines.table else {
            return Ok(());
        };
        for index in 1..256 {
            let slot = table + index * SLOT;
            let is_right = match self.cap(slot) {
                None => index != 1,
                Some(cap) if index == 1 => cap.kind == Kind::CapTable && cap.address == table,
                Some(cap) => cap.kind == Kind::Notification && cap.rights.unwrap().write,
            };
            if !is_right {
                return broken(25, slot);
            }
        }
        let names = self.caps().filter(|(_, cap)| cap.kind == Kind::CapTable);
        if names.filter(|(_, cap)| cap.address == table).count() != 1 {
            return broken(25, table);
        }
        for number in (0..INTERRUPTS).filter(|number| self.connection(*number).is_some()) {
            let silent = match wire(number) {
                Wire::StaysActive => self.is_waiting(number),
                Wire::Changes => self.lines.again.contains(&number),
                Wire::Missing | Wire::Message | Wire::Timer => false,
            };
            let on = self.lines.on.contains(&number);
            if on == silent || (silent && !self.is_waiting(number)) {
                return Err(format!("nobody can hear of interrupt {number} any more"));
            }
        }
        Ok(())
    }
}
