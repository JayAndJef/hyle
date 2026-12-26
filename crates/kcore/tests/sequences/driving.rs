//! The steps of random sequences that are about devices: the calls 22 to 28 and 32,
//! interrupts at any moment, the timer, and connections that end.
//!
//! What the kernel remembers of a line does not show in any slot. The comparison sees
//! it in what the next interrupt and the next `acknowledge` do, so
//! [`Run::probe_lines`] tries both at the end of every sequence.

use super::talking::Dice;
use super::{Op, Run};
use crate::common::device::Work;
use crate::common::model::{Capability, Kind};
use crate::common::wires::{INTERRUPTS, TIMER, Wire, wire};
use crate::common::{
    ACKNOWLEDGE, BIND, CONNECT_DEVICE, Call, Deed, Demand, MESSAGE_OF, NARROW, RECV, REFUSED,
    Request, SET_TIMER, WAIT,
};

/// Few numbers, so that the steps meet each other: three lines that report changes,
/// three that stay active, two messages, the timer, and two numbers without a line.
const NUMBERS: [u64; 11] = [0, 1, 4, 5, 9, 20, 130, 175, TIMER, 2, 100];

/// How many of them exist. They come first.
const REAL: usize = 9;

/// Few places, for the same reason, and both ends.
const REAL_PLACES: [u64; 5] = [0, 24, 25, 0x100, 0xffff];

/// Ports of a real computer, and both ends.
const REAL_PORTS: [u64; 7] = [0, 0x40, 0x43, 0x64, 0x3f8, 0xcfc, 0xffff];

impl Run {
    /// Returns the Thread that runs, if necessary after making one.
    pub(super) fn somebody(&mut self, op: &Op) -> Option<u64> {
        if self.os.model().current().is_none() && self.os.schedule().is_none() {
            self.actors(op, 1);
            self.os.schedule();
        }
        self.os.model().current()
    }

    /// Picks a range of this kind, as its name and its numbers. If there is none, the
    /// call fails.
    fn range_of(&self, caller: u64, kind: Kind, dice: &mut Dice) -> (u64, (u64, u64)) {
        let name = self.name_of(caller, dice, |cap| cap.kind == kind);
        let model = self.os.model();
        let slot = name.and_then(|name| model.named(caller, name).ok());
        let range = slot.and_then(|slot| model.cap(slot)?.range);
        (name.unwrap_or(1), range.unwrap_or((0, 1)))
    }

    /// Picks a number in a range, preferring those in `from`.
    fn number_in((first, count): (u64, u64), from: &[u64], dice: &mut Dice) -> u64 {
        let inside = |number: &u64| (first..first + count).contains(number);
        let known: Vec<u64> = from.iter().copied().filter(inside).collect();
        let known = dice.one_of(&known).filter(|_| dice.roll(8) > 0);
        known.unwrap_or_else(|| first + dice.roll(count))
    }

    /// One call of M5 by the current Thread, with arguments that make sense, unless
    /// the operation is spoiled.
    pub(super) fn demand_alone(&mut self, call: u64, op: &Op) {
        let dice = &mut Dice::new(op);
        if self.somebody(op).is_none() {
            return;
        }
        if call == BIND {
            self.need(op, Kind::Notification, |_, cap| {
                cap.rights.is_some_and(|rights| rights.write)
            });
        }
        let can_connect = self.os.layout.machine.iommu.is_some();
        if call == MESSAGE_OF && can_connect && self.os.model().linked().len() < 2 {
            self.demand_alone(CONNECT_DEVICE, op);
        }
        if call == CONNECT_DEVICE {
            self.need(op, Kind::DeviceSpace, |_, _| true);
        }
        // The Thread may have lost its table by that, or have died with an Untyped that was
        // emptied for the new object.
        let Some(caller) = self.somebody(op) else {
            return;
        };
        let is_wrong = op.spoiled || dice.roll(8) == 0;
        let mut arguments = match call {
            NARROW => self.narrow_arguments(caller, dice),
            BIND => self.bind_arguments(caller, dice),
            ACKNOWLEDGE | MESSAGE_OF => {
                let model = self.os.model();
                let mut liked = NUMBERS[..REAL].to_vec();
                if call == ACKNOWLEDGE {
                    let connected = |number: &u64| model.connection(*number).is_some();
                    let connected: Vec<u64> = liked.iter().copied().filter(connected).collect();
                    if !connected.is_empty() && dice.roll(6) > 0 {
                        liked = connected;
                    }
                } else {
                    liked.retain(|number| wire(*number) == Wire::Message);
                }
                let (name, range) = if call == ACKNOWLEDGE {
                    self.range_of(caller, Kind::Interrupts, dice)
                } else {
                    self.range_with(caller, Kind::Interrupts, &liked, dice)
                };
                let number = Self::number_in(range, &liked, dice);
                if call == ACKNOWLEDGE {
                    [name, number, 0, 0]
                } else {
                    let (devices, place) = self.device_place(caller, 12, dice);
                    [name, number, devices, place]
                }
            }
            CONNECT_DEVICE => {
                let (devices, place) = self.device_place(caller, 2, dice);
                let is_space = |cap: Capability| cap.kind == Kind::DeviceSpace;
                let space = self.name_of(caller, dice, is_space).unwrap_or(1);
                [devices, place, if dice.roll(5) == 0 { 0 } else { space }, 0]
            }
            SET_TIMER => {
                let model = self.os.model();
                let has_timer = |cap: Capability| {
                    cap.kind == Kind::Interrupts
                        && cap
                            .range
                            .is_some_and(|(first, count)| first + count > TIMER)
                };
                let name = self.name_of(caller, dice, has_timer).unwrap_or(1);
                [
                    name,
                    TIMER,
                    Self::nanoseconds(model.ticks_per_second(), dice),
                    0,
                ]
            }
            _ => {
                let (name, range) = self.range_of(caller, Kind::Ports, dice);
                let port = Self::number_in(range, &REAL_PORTS, dice);
                // The largest access that fits, or a smaller one.
                let left = range.0 + range.1 - port;
                let sizes: Vec<u64> = [1, 2, 4].into_iter().filter(|s| *s <= left).collect();
                [name, port, dice.one_of(&sizes).unwrap(), dice.roll(1 << 40)]
            }
        };
        if is_wrong {
            self.spoil_arguments(caller, call, &mut arguments, dice);
        }
        self.demand(call, arguments, dice);
    }

    /// Picks a place and a name for Devices that include it. One time in `others`, it need not
    /// be a place that is connected.
    fn device_place(&self, caller: u64, others: u64, dice: &mut Dice) -> (u64, u64) {
        let linked = self.os.model().linked();
        let mut liked: Vec<u64> = linked.into_iter().map(u64::from).collect();
        if liked.is_empty() || dice.roll(others) == 0 {
            liked = REAL_PLACES.to_vec();
        }
        let (name, range) = self.range_with(caller, Kind::Devices, &liked, dice);
        // `number_in` sometimes takes any number of the range. No such place is connected.
        let (first, count) = range;
        liked.retain(|place| (first..first + count).contains(place));
        let place = dice.one_of(&liked);
        (name, place.unwrap_or_else(|| first + dice.roll(count)))
    }

    /// As [`Run::range_of`], but prefers ranges with one of these numbers.
    fn range_with(
        &self,
        caller: u64,
        kind: Kind,
        liked: &[u64],
        dice: &mut Dice,
    ) -> (u64, (u64, u64)) {
        let suits = |cap: Capability| {
            let (first, count) = cap.range.unwrap_or((0, 0));
            cap.kind == kind && liked.iter().any(|n| (first..first + count).contains(n))
        };
        let Some(name) = self.name_of(caller, dice, suits) else {
            return self.range_of(caller, kind, dice);
        };
        let model = self.os.model();
        let slot = model.named(caller, name).unwrap();
        (name, model.cap(slot).unwrap().range.unwrap())
    }

    /// Makes a call, and carries out what it leaves to the kernel.
    fn demand(&mut self, number: u64, arguments: [u64; 4], dice: &mut Dice) {
        let (_, work) = self.os.demand(&Demand { number, arguments });
        if let Some(Work::In { size, .. }) = work {
            let value = dice.roll(1 << (8 * size).min(40));
            self.os.set_port_value(u32::try_from(value).unwrap());
        }
    }

    /// Picks a time for the timer: mostly less than a turn, sometimes exactly a number of
    /// ticks or a little more, and sometimes none or very long.
    fn nanoseconds(per_second: u64, dice: &mut Dice) -> u64 {
        let tick = 1_000_000_000_u64.div_ceil(per_second);
        let some = dice.roll(120) * tick;
        let choices = [0, 1, some, some + 1, some + 1, tick * 40_000, u64::MAX];
        dice.one_of(&choices).unwrap()
    }

    /// Time passes, mostly about as much as is missing until the timer signals.
    pub(super) fn pass_time(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        if self.os.model().timer().is_none() || dice.roll(8) == 0 {
            self.demand_alone(SET_TIMER, op);
        }
        let left = self.os.model().timer().unwrap_or(1);
        let ticks = dice.one_of(&[1, left - 1, left, left, left, left + 1]);
        let _ = self.os.act(&Deed::Charge(ticks.unwrap()));
        if dice.roll(3) == 0 {
            // It must not come a second time.
            let _ = self.os.act(&Deed::Charge(dice.roll(3)));
        }
    }

    fn narrow_arguments(&self, caller: u64, dice: &mut Dice) -> [u64; 4] {
        let kinds = [
            Kind::Interrupts,
            Kind::Interrupts,
            Kind::Ports,
            Kind::Devices,
        ];
        let kind = dice.one_of(&kinds);
        let (name, range) = self.range_of(caller, kind.unwrap(), dice);
        let end = range.0 + range.1;
        let first = match dice.roll(3) {
            0 => range.0,
            1 => range.0 + dice.roll(range.1.min(6)),
            _ => Self::number_in(range, &NUMBERS, dice),
        };
        // Half of them take everything to the end, so that there is something left to
        // narrow.
        let count = match dice.roll(4) {
            0 | 1 => end - first,
            2 => 1,
            _ => 1 + dice.roll(end - first),
        };
        let target = self.empty_name(caller, dice).unwrap_or(1);
        [name, target, first, count]
    }

    fn bind_arguments(&mut self, caller: u64, dice: &mut Dice) -> [u64; 4] {
        let (name, range) = self.range_of(caller, Kind::Interrupts, dice);
        let number = Self::number_in(range, &NUMBERS[..REAL], dice);
        if dice.roll(6) == 0 {
            return [name, number, 0, 0];
        }
        let bell = self.name_of(caller, dice, |cap| {
            cap.kind == Kind::Notification && cap.rights.is_some_and(|rights| rights.write)
        });
        let bell = bell.unwrap_or(1);
        let is_plain = |cap: Capability| cap.kind == Kind::Notification && cap.badge == 0;
        let slot = self.os.model().named(caller, bell).ok();
        let cap = slot.and_then(|slot| self.os.model().cap(slot));
        let bell = if cap.is_some_and(is_plain) {
            self.with_badge(caller, bell, dice)
        } else {
            bell
        };
        [name, number, bell, 0]
    }

    /// Makes one argument wrong, or one that is right somewhere else.
    fn spoil_arguments(&mut self, caller: u64, call: u64, all: &mut [u64; 4], dice: &mut Dice) {
        if dice.roll(3) == 0 {
            all[0] = self.wrong_name(caller, dice);
            return;
        }
        let far = dice.one_of(&[INTERRUPTS, 65_536, u64::MAX, u64::MAX - 1, 1 << 32]);
        let far = far.unwrap();
        match call {
            NARROW => match dice.roll(5) {
                0 => all[3] = 0,
                1 => all[1] = self.wrong_name(caller, dice),
                2 => all[1] = self.name_of(caller, dice, |_| true).unwrap_or(1),
                // Sums that do not fit into 64 bits.
                3 => (all[2], all[3]) = (far, 1 + dice.roll(3)),
                _ => all[3] = far,
            },
            BIND => match dice.roll(5) {
                0 => all[1] = far,
                1 => all[1] = dice.one_of(&NUMBERS[REAL..]).unwrap(),
                2 => all[2] = self.wrong_name(caller, dice),
                3 if all[2] != 0 => all[2] = self.weak_copy(caller, all[2], dice),
                _ => {
                    let others = |cap: Capability| cap.kind != Kind::Notification;
                    all[2] = self.name_of(caller, dice, others).unwrap_or(1);
                }
            },
            CONNECT_DEVICE => match dice.roll(4) {
                0 => all[1] = far,
                1 => all[1] = REFUSED.map(u64::from)[usize::from(dice.roll(2) == 0)],
                2 => all[2] = self.wrong_name(caller, dice),
                _ => all[2] = self.name_of(caller, dice, |_| true).unwrap_or(1),
            },
            MESSAGE_OF if dice.roll(2) == 0 => match dice.roll(3) {
                0 => all[2] = self.wrong_name(caller, dice),
                1 => all[3] = far,
                _ => all[3] = dice.one_of(&REAL_PLACES).unwrap(),
            },
            ACKNOWLEDGE | MESSAGE_OF | SET_TIMER => {
                let near = dice.one_of(&NUMBERS).unwrap();
                all[1] = if dice.roll(2) == 0 { far } else { near };
            }
            _ if dice.roll(2) == 0 => all[2] = dice.one_of(&[0, 3, 5, 8, u64::MAX]).unwrap(),
            _ => (all[1], all[2]) = (far - 1, 4),
        }
    }

    /// An interrupt comes, mostly one that is connected.
    pub(super) fn cause_interrupt(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        let model = self.os.model();
        let mut choices: Vec<u64> = NUMBERS.into_iter().filter(|n| model.can_come(*n)).collect();
        let connected = |number: &u64| model.connection(*number).is_some();
        let better: Vec<u64> = choices.iter().copied().filter(connected).collect();
        if !better.is_empty() && dice.roll(5) > 0 {
            choices = better;
        }
        if let Some(number) = dice.one_of(&choices) {
            for _ in 0..=dice.roll(2) {
                if self.os.model().can_come(number) {
                    self.os.interrupt(number);
                }
            }
        }
    }

    /// A driver connects an interrupt, hears of it, and acknowledges it.
    pub(super) fn drive(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        self.need(op, Kind::Notification, |_, cap| {
            cap.rights.is_some_and(|rights| rights.write)
        });
        let Some(caller) = self.somebody(op) else {
            return;
        };
        let [name, number, bell, _] = self.bind_arguments(caller, dice);
        self.demand(BIND, [name, number, bell, 0], dice);
        if number == TIMER {
            let nanoseconds = 1 + Self::nanoseconds(self.os.model().ticks_per_second(), dice) / 2;
            self.demand(SET_TIMER, [name, number, nanoseconds, 0], dice);
        }
        for _ in 0..=dice.roll(3) {
            if self.os.model().can_come(number) {
                self.os.interrupt(number);
            }
        }
        if bell != 0 && dice.roll(2) == 0 {
            let mut request = Request::new(WAIT, bell);
            if dice.roll(2) == 0 {
                // It waits for messages too.
                self.need(op, Kind::Endpoint, |_, _| true);
                let endpoint = self.name_of(caller, dice, |cap| cap.kind == Kind::Endpoint);
                request = Request {
                    notification: bell,
                    ..Request::new(RECV, endpoint.unwrap_or(1))
                };
            }
            // Making the Endpoint may have ended the Thread.
            if self.os.model().current() == Some(caller) {
                let _ = self.os.ask(&request);
            }
        }
        if number == TIMER {
            // Also while nobody runs.
            let left = self.os.model().timer().unwrap_or(1);
            let _ = self.os.act(&Deed::Charge(left));
        }
        if self.os.model().can_come(number) && dice.roll(2) == 0 {
            self.os.interrupt(number);
        }
        // Whoever runs now may have another table, and then the call fails.
        if self.somebody(op).is_some() {
            for _ in 0..dice.roll(3) {
                self.demand(ACKNOWLEDGE, [name, number, 0, 0], dice);
            }
        }
    }

    /// Takes away a capability that a connection was made from, by `revoke` or by
    /// `delete`. Then the interrupt comes once more.
    pub(super) fn end_connection(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        let model = self.os.model();
        let connected: Vec<u64> = (0..INTERRUPTS)
            .filter(|number| model.connection(*number).is_some())
            .collect();
        let Some(number) = dice.one_of(&connected) else {
            return;
        };
        let above = model.parent(model.connection_slot(number).unwrap());
        if let Some(slot) = above.and_then(|slot| self.place_of_slot(slot)) {
            if dice.roll(3) > 0 {
                let _ = self.os.finish(&Call::Revoke { slot }, op.steps);
            } else {
                let _ = self.os.delete(slot);
            }
        }
        if self.os.model().can_come(number) {
            self.os.interrupt(number);
        }
    }

    /// Takes away the capability that a connection of a device was made from, or one above.
    pub(super) fn end_link(&mut self, op: &Op) {
        let dice = &mut Dice::new(op);
        let model = self.os.model();
        let Some(place) = dice.one_of(&model.linked()) else {
            return;
        };
        let above = model.parent(model.link_of(place).unwrap());
        if let Some(slot) = above.and_then(|slot| self.place_of_slot(slot)) {
            if dice.roll(3) > 0 {
                let _ = self.os.finish(&Call::Revoke { slot }, op.steps);
            } else {
                let _ = self.os.delete(slot);
            }
        }
    }

    /// Finds out in which state every line is, because the picture does not show it:
    /// acknowledges each interrupt and lets it come again.
    pub(super) fn probe_lines(&mut self) {
        let Some(caller) = self.os.schedule() else {
            return;
        };
        let model = self.os.model();
        let is_whole = |cap: Capability| cap.range == Some((0, INTERRUPTS));
        let Some((name, _)) = self
            .names(caller)
            .into_iter()
            .find(|(_, slot)| model.cap(*slot).is_some_and(is_whole))
        else {
            return;
        };
        let dice = &mut Dice(0);
        for number in NUMBERS {
            if wire(number) == Wire::Changes {
                self.os.interrupt(number);
            }
            for _ in 0..2 {
                self.demand(ACKNOWLEDGE, [name, number, 0, 0], dice);
            }
            if self.os.model().can_come(number) {
                self.os.interrupt(number);
            }
        }
    }
}
