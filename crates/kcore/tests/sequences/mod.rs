//! Random sequences of calls, compared with the model after every call.
//!
//! An [`Op`] is a few random numbers. What they mean depends on the state at that
//! point: they pick from the slots, objects and free RAM that exist. So most
//! calls succeed, and a sequence stays meaningful when proptest shortens it. One
//! in twelve has an argument spoiled on purpose.
//!
//! There are four scenes. [`SMALL`] has 28 KiB of RAM and almost no address space
//! fits in it, so the calls of M2 do most of the work. [`LARGE`] has 256 KiB and a
//! first program, and maps Pages and runs Threads too. In [`TALK`], most operations
//! are about messages and signals. `talking` has those operations. In [`DRIVE`], most are
//! about interrupts and ports. `driving` has those.
//!
//! After every call, the harness marks all entries as used that the processor may
//! still remember. So RAM that the core clears too early does not stay clear, and
//! an entry that is compared without care differs.
//!
//! **Not compared between two runs of an unfinished call:** `used` of an Untyped
//! during a reset and the `position` in a dying container are only checked for
//! sense, as `Os::follow_unfinished` explains. Everything else is compared after
//! every run. The invariants are checked after every run too.

mod driving;
mod talking;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::panic;
use std::sync::Once;

use abi::Error;
use kcore::cap::Rights;
use kcore::machine::{Machine, REGISTERS};
use kcore::ops::Progress;
use proptest::prelude::*;
use proptest::sample::Index;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed, TestCaseError, TestRng, TestRunner};

use crate::common::kernel::{Bug, Manner};
use crate::common::machine::{BootSpace, X86};
use crate::common::model::{Capability, Found, Kind, Place, SLOT, State};
use crate::common::{
    ACKNOWLEDGE, BIND, BootDevices, BootUntyped, CALL, CONNECT_DEVICE, Call, Deed, Layout,
    MESSAGE_OF, MODEL_ONLY, MODELS, NARROW, ODD_WITH_IOMMU, Os, PLENTY, PORT_IN, PORT_OUT, RAM,
    RECV, REPLY, REPLY_RECV, SEND, SET_TIMER, SIGNAL, Subject, WAIT, Watch, X86_WITH_IOMMU,
};

/// Little RAM and small tables, so that sequences run out of both.
const SMALL: Layout = Layout {
    machine: &X86,
    blocks: 7,
    table: RAM + 0x800,
    table_bits: 11,
    untypeds: &[
        BootUntyped {
            slot: 2,
            start: RAM + 0x1000,
            bits: 12,
            device: false,
        },
        BootUntyped {
            slot: 3,
            start: RAM + 0x2000,
            bits: 13,
            device: false,
        },
        BootUntyped {
            slot: 4,
            start: 0xfee0_0000,
            bits: 13,
            device: true,
        },
        BootUntyped {
            slot: 5,
            start: RAM + 0x4000,
            bits: 13,
            device: false,
        },
    ],
    thread: None,
    space: None,
    devices: None,
};

/// Enough RAM for several address spaces: one mapping takes four tables of 8 KiB.
const LARGE: Layout = Layout {
    machine: &ODD_WITH_IOMMU,
    blocks: 66,
    table: RAM + 0x1000,
    table_bits: 12,
    untypeds: &[
        BootUntyped {
            slot: 2,
            start: RAM + 0xc000,
            bits: 14,
            device: false,
        },
        BootUntyped {
            slot: 3,
            start: RAM + 0x1_0000,
            bits: 16,
            device: false,
        },
        BootUntyped {
            slot: 4,
            start: 0xfee0_0000,
            bits: 13,
            device: true,
        },
        BootUntyped {
            slot: 5,
            start: RAM + 0x2_0000,
            bits: 17,
            device: false,
        },
    ],
    thread: Some((6, RAM + 0x800)),
    space: Some(BootSpace {
        slot: 7,
        tables: [RAM + 0x2000, RAM + 0x4000, RAM + 0x6000, RAM + 0x8000],
        pages: &[(0x1000, RAM + 0xa000, 2), (0x3000, RAM + 0xb000, 1)],
    }),
    devices: None,
};

/// Little RAM that is no Page, so that Threads, Endpoints and Replies come and go.
/// The first program has only one Page, and the format is that of x86-64, where the
/// parts of a message share registers with the arguments.
const TALK: Layout = Layout {
    machine: &X86,
    blocks: 24,
    table: RAM + 0x1000,
    table_bits: 11,
    untypeds: &[
        BootUntyped {
            slot: 2,
            start: RAM + 0xc000,
            bits: 13,
            device: false,
        },
        BootUntyped {
            slot: 3,
            start: RAM + 0x1_0000,
            bits: 14,
            device: false,
        },
        BootUntyped {
            slot: 4,
            start: 0xfee0_0000,
            bits: 13,
            device: true,
        },
        BootUntyped {
            slot: 5,
            start: RAM + 0x1_4000,
            bits: 14,
            device: false,
        },
    ],
    thread: Some((6, RAM + 0x800)),
    space: Some(BootSpace {
        slot: 7,
        tables: [RAM + 0x2000, RAM + 0x4000, RAM + 0x6000, RAM + 0x8000],
        pages: &[(0x1000, RAM + 0xa000, 2)],
    }),
    devices: None,
};

/// As [`TALK`], with all interrupts in slot 8, all ports in slot 9 and all places in slot
/// 10.
const DRIVE: Layout = Layout {
    // Its ticks are no whole number of nanoseconds. So it matters how a time is rounded.
    machine: &Machine {
        ticks_per_second: 99_991,
        ..X86
    },
    blocks: 28,
    devices: Some(BootDevices {
        table: RAM + 0x1_8000,
        interrupts: 8,
        ports: 9,
        places: 10,
    }),
    ..TALK
};

/// As [`DRIVE`] on a computer whose IOMMUs the kernel uses, with more RAM for DeviceSpaces.
const CONNECT: Layout = Layout {
    machine: &X86_WITH_IOMMU,
    blocks: 66,
    untypeds: &[
        BootUntyped {
            slot: 2,
            start: RAM + 0xc000,
            bits: 13,
            device: false,
        },
        BootUntyped {
            slot: 3,
            start: RAM + 0x1_0000,
            bits: 14,
            device: false,
        },
        BootUntyped {
            slot: 4,
            start: 0xfee0_0000,
            bits: 13,
            device: true,
        },
        BootUntyped {
            slot: 5,
            start: RAM + 0x2_0000,
            bits: 16,
            device: false,
        },
    ],
    ..DRIVE
};

/// The slot of the first table that names the table itself.
fn own_table(os: &Os) -> u64 {
    os.layout.table + SLOT
}

/// Reports whether the scene has a first program, and so an address space.
fn has_program(os: &Os) -> bool {
    os.layout.space.is_some()
}

/// Reports whether the scene is about messages or devices, for which Threads and small
/// objects matter most.
fn is_talk(layout: &Layout) -> bool {
    layout.blocks == TALK.blocks || is_drive(layout)
}

/// Reports whether the scene is about devices.
fn is_drive(layout: &Layout) -> bool {
    layout.devices.is_some()
}

/// Reports whether devices can be connected in this scene.
fn can_connect(layout: &Layout) -> bool {
    is_drive(layout) && layout.machine.iommu.is_some()
}

/// The addresses that sequences map: two in each table of every level, so that
/// they meet each other, and those that boot has used.
fn addresses() -> Vec<u64> {
    let mut all = Vec::new();
    for four in [0, 255] {
        for three in [0, 5] {
            for two in [0, 510] {
                for one in [1, 2, 511] {
                    all.push(four << 39 | three << 30 | two << 21 | one << 12);
                }
            }
        }
    }
    // The very last one is not allowed.
    all.push(0x7fff_ffff_e000);
    all
}

/// The same for a DeviceSpace, which has fewer. The last one is the first after those for
/// interrupts, in the second half of a table of level 1.
fn device_addresses() -> Vec<u64> {
    let mut all = addresses();
    all.retain(|address| *address < 1 << 39);
    all.push(0xfef0_0000);
    all
}

/// How many unfinished calls can wait at the same time.
const MOST_WAITING: usize = 4;

/// Which call to make.
#[derive(Clone, Copy, Debug)]
enum What {
    Retype,
    Copy,
    Move,
    Delete,
    Revoke,
    /// Moves an Untyped into a table made from it and revokes it there. Chance
    /// alone almost never does this.
    RevokeFromInside,
    Sweep,
    /// Runs an unfinished call again.
    Resume,
    Write,
    MapPage,
    MapTable,
    /// Adds every PageTable that an address needs, then maps a Page there.
    Build,
    Unmap,
    Attach,
    /// Gives a Thread what it needs and starts it.
    Equip,
    SetRegisters,
    SetPriority,
    Start,
    Stop,
    Yield,
    Fault,
    Charge,
    Save,
    /// The current Thread makes this call, with registers that probably fit.
    Ask(u64),
    /// A client and a server pass a message.
    Meet,
    /// Several Threads wait in one place.
    Gather,
    /// Several Threads wait for the answers of one server.
    ServeMany,
    /// A wait ends early.
    EndWait,
    /// A Thread runs and dies, and a new one takes its place.
    Replace,
    /// The current Thread makes this call about devices.
    Demand(u64),
    Interrupt,
    /// A driver connects an interrupt and serves its device.
    Drive,
    /// Time passes, and the timer may signal.
    PassTime,
    /// Somebody takes away what a connection needs.
    EndConnection,
    /// Somebody takes away the DeviceSpace of a device.
    EndLink,
    /// An Untyped is emptied and used again, although a device could read a Page from it.
    Reuse,
}

/// One call, as random numbers.
#[derive(Clone, Debug)]
struct Op {
    what: What,
    picks: [Index; 7],
    /// The budget of each run.
    steps: u32,
    /// Whether to leave the call unfinished while other calls run.
    interrupted: bool,
    /// Whether to spoil an argument.
    spoiled: bool,
    /// Whether the kernel then chooses who runs, and whether it asks if old
    /// translations must go. The kernel does both after every call. Leaving them
    /// out tests the states in between.
    schedules: bool,
    flushes: bool,
}

/// Makes sequences of at most `length` calls, and at least half as many.
///
/// Only scenes with a first program have the calls of M3 and M4, and only the last
/// two those of M5. In the others they would mostly fail.
fn ops(length: usize, scene: &Layout) -> impl Strategy<Value = Vec<Op>> {
    let old = prop_oneof![
        9 => Just(What::Retype),
        6 => Just(What::Copy),
        4 => Just(What::Move),
        4 => Just(What::Delete),
        3 => Just(What::Revoke),
        1 => Just(What::RevokeFromInside),
        2 => Just(What::Sweep),
        4 => Just(What::Resume),
        1 => Just(What::Write),
    ];
    let new = prop_oneof![
        3 => Just(What::MapPage),
        2 => Just(What::MapTable),
        4 => Just(What::Build),
        3 => Just(What::Unmap),
        2 => Just(What::Attach),
        5 => Just(What::Equip),
        2 => Just(What::SetRegisters),
        3 => Just(What::SetPriority),
        2 => Just(What::Start),
        2 => Just(What::Stop),
        2 => Just(What::Yield),
        1 => Just(What::Fault),
        4 => Just(What::Charge),
        1 => Just(What::Save),
    ];
    let new = if scene.machine.iommu.is_some() {
        prop_oneof![9 => new, 1 => Just(What::Reuse)].boxed()
    } else {
        new.boxed()
    };
    let messages = prop_oneof![
        3 => Just(What::Ask(SEND)),
        3 => Just(What::Ask(CALL)),
        3 => Just(What::Ask(RECV)),
        5 => Just(What::Ask(REPLY)),
        4 => Just(What::Ask(REPLY_RECV)),
        5 => Just(What::Ask(SIGNAL)),
        4 => Just(What::Ask(WAIT)),
        3 => Just(What::Fault),
        11 => Just(What::Meet),
        6 => Just(What::Gather),
        1 => Just(What::ServeMany),
        9 => Just(What::EndWait),
        2 => Just(What::Replace),
    ];
    let devices = prop_oneof![
        5 => Just(What::Demand(NARROW)),
        4 => Just(What::Demand(BIND)),
        5 => Just(What::Demand(ACKNOWLEDGE)),
        2 => Just(What::Demand(MESSAGE_OF)),
        2 => Just(What::Demand(PORT_IN)),
        2 => Just(What::Demand(PORT_OUT)),
        8 => Just(What::Interrupt),
        5 => Just(What::Drive),
        2 => Just(What::Demand(SET_TIMER)),
        5 => Just(What::PassTime),
        3 => Just(What::EndConnection),
    ];
    let links = prop_oneof![
        6 => Just(What::Demand(CONNECT_DEVICE)),
        5 => Just(What::Demand(MESSAGE_OF)),
        2 => Just(What::Demand(NARROW)),
        3 => Just(What::EndLink),
    ];
    let what = if can_connect(scene) {
        prop_oneof![3 => old, 2 => new, 1 => messages, 2 => devices, 9 => links].boxed()
    } else if is_drive(scene) {
        prop_oneof![3 => old, 2 => new, 2 => messages, 9 => devices].boxed()
    } else if is_talk(scene) {
        prop_oneof![3 => old, 2 => new, 9 => messages].boxed()
    } else if scene.space.is_some() {
        prop_oneof![3 => old, 3 => new, 1 => messages].boxed()
    } else {
        old.boxed()
    };
    let steps = prop_oneof![
        4 => Just(1),
        3 => 2..5_u32,
        2 => 5..40_u32,
        2 => Just(1000),
    ];
    let op = (
        what,
        any::<[Index; 7]>(),
        steps,
        any::<bool>(),
        prop::bool::weighted(1.0 / 12.0),
        any::<bool>(),
        any::<bool>(),
    );
    let op = op.prop_map(
        |(what, picks, steps, interrupted, spoiled, schedules, flushes)| Op {
            what,
            picks,
            steps,
            interrupted,
            spoiled,
            schedules,
            flushes,
        },
    );
    prop::collection::vec(op, length / 2..=length)
}

/// Returns one of `from`, or `None` if there is nothing.
fn pick<T: Copy>(from: &[T], index: Index) -> Option<T> {
    (!from.is_empty()).then(|| *index.get(from))
}

/// Returns a number below `below`.
fn number(index: Index, below: u64) -> u64 {
    let below = usize::try_from(below).unwrap();
    u64::try_from(index.index(below)).unwrap()
}

/// Every container that a slot of a live container names, with its slots. A
/// container with several capabilities is in here several times. The kernel's tables for
/// connections are left out, because no program can name them.
fn containers(os: &Os) -> Vec<(Place, Vec<u64>)> {
    let model = os.model();
    let mut found = Vec::new();
    for (via, cap) in model.caps() {
        let first = match cap.kind {
            Kind::CapTable => Place::Table { via, index: 1 },
            Kind::Thread => Place::Thread { via, index: 1 },
            _ => continue,
        };
        let of_the_kernel = [model.interrupt_table(), model.link_table()];
        if model.is_live_slot(via) && !of_the_kernel.contains(&Some(cap.address)) {
            found.push((first, model.slots_of(cap.address)));
        }
    }
    found
}

/// Returns the place with another index.
fn with_index(place: Place, new: u64) -> Place {
    match place {
        Place::Table { via, .. } => Place::Table { via, index: new },
        Place::Thread { via, .. } => Place::Thread { via, index: new },
    }
}

/// Picks a container that has a suitable slot, then such a slot. So small tables
/// get as much attention as the first one.
fn slot_where(
    os: &Os,
    picks: [Index; 2],
    suits: impl Fn(u64, Option<Capability>) -> bool,
) -> Option<Place> {
    let choices: Vec<Vec<Place>> = containers(os)
        .into_iter()
        .map(|(first, slots)| {
            slots
                .into_iter()
                .zip(1..)
                .filter(|(slot, _)| suits(*slot, os.model().cap(*slot)))
                .map(|(_, index)| with_index(first, index))
                .collect()
        })
        .filter(|places: &Vec<Place>| !places.is_empty())
        .collect();
    let choice = (!choices.is_empty()).then(|| picks[0].get(&choices))?;
    pick(choice, picks[1])
}

/// Picks a full slot, preferring those that `better` accepts.
///
/// It never picks the first table's own capability, because a sequence without
/// that table is over. Unless `any` is set, it does not pick the first Untypeds
/// either, because without those a sequence soon has nothing to work on.
fn full_slot(
    os: &Os,
    picks: [Index; 2],
    any: bool,
    better: impl Fn(u64, Capability) -> bool,
) -> Option<Place> {
    let own = own_table(os);
    // Boot has filled slot 1, one for each Untyped, two for a program, and three for
    // devices.
    let others = os.layout.untypeds.len()
        + if has_program(os) { 2 } else { 0 }
        + if is_drive(os.layout) { 3 } else { 0 };
    let spared = if any {
        own..=own
    } else {
        own..=own + u64::try_from(others).unwrap() * SLOT
    };
    let usable = |slot: u64, cap: Option<Capability>| cap.filter(|_| !spared.contains(&slot));
    slot_where(os, picks, |slot, cap| {
        usable(slot, cap).is_some_and(|cap| better(slot, cap))
    })
    .or_else(|| slot_where(os, picks, |slot, cap| usable(slot, cap).is_some()))
}

fn empty_slot(os: &Os, picks: [Index; 2]) -> Option<Place> {
    slot_where(os, picks, |_, cap| cap.is_none())
}

/// Returns a place that is probably wrong in some way.
fn spoil(place: Place, os: &Os, how: Index, picks: [Index; 2]) -> Place {
    match number(how, 6) {
        0 => with_index(place, 0),
        1 => with_index(place, 1000),
        2 => with_index(place, u64::MAX),
        3 => empty_slot(os, picks).unwrap_or(place),
        4 => slot_where(os, picks, |_, cap| cap.is_some()).unwrap_or(place),
        // Goes through a slot that may be empty or hold anything.
        _ => {
            let index = number(picks[1], 5);
            let slots = own_table(os)..os.layout.table + (1 << os.layout.table_bits);
            let via = slots.start + SLOT * number(picks[0], (slots.end - slots.start) / SLOT);
            match place {
                Place::Table { .. } => Place::Table { via, index },
                Place::Thread { .. } => Place::Thread { via, index },
            }
        }
    }
}

/// Runs a sequence of operations.
struct Run {
    os: Os,
    /// Calls that returned `Unfinished`.
    waiting: Vec<Call>,
}

impl Run {
    fn new(scene: &'static Layout, subject: Subject) -> Self {
        let mut run = Self {
            os: Os::boot(scene, subject, Watch::Closely),
            waiting: Vec::new(),
        };
        if has_program(&run.os) {
            run.clear_all_ram();
        }
        run
    }

    /// Resets each Untyped once. A large one takes many runs of a small budget,
    /// and the small scene tests those.
    fn clear_all_ram(&mut self) {
        for index in [2, 3, 5] {
            let call = Call::Retype {
                source: self.own(index),
                kind: Kind::Reply.number(),
                size: 0,
                count: 1,
                target: self.own(20),
            };
            assert_eq!(self.os.finish(&call, PLENTY), Ok(()));
            assert_eq!(self.os.delete(self.own(20)), Ok(()));
        }
    }

    /// Makes the call that `op` stands for.
    fn apply(&mut self, op: &Op) {
        let [a, b, c, d, e, f, g] = op.picks;
        let fallback = self.own(1);
        let spoil_first = op.spoiled && number(g, 2) == 0;
        let spoil_second = op.spoiled && !spoil_first;
        // Without objects, there is little for the other calls to work on.
        let made = self
            .os
            .model()
            .caps()
            .filter(|(_, cap)| cap.kind != Kind::Untyped)
            .count();
        let what = match op.what {
            What::Copy | What::Move | What::Delete | What::Revoke if made < 4 => What::Retype,
            what => what,
        };
        if let Some(kind) = self.missing(what, op) {
            self.retype(op, Some(kind));
        }
        match what {
            What::Retype => self.retype(op, None),
            What::Copy => {
                let containers_first = number(e, 2) == 0;
                let source = full_slot(&self.os, [a, b], false, |_, cap| match cap.kind {
                    Kind::Untyped | Kind::PageTable => false,
                    Kind::CapTable | Kind::Thread => true,
                    _ => !containers_first,
                });
                let mut source = source.unwrap_or(fallback);
                let mut target = empty_slot(&self.os, [c, d]).unwrap_or(fallback);
                let cap = self.os.model().find(source).ok();
                let cap = cap.and_then(|slot| self.os.model().cap(slot));
                let can_badge = cap.is_some_and(|cap| cap.kind.has_badge() && cap.badge == 0);
                let badge = match number(f, 4) {
                    choice @ 1..=2 if can_badge => choice,
                    3 if op.spoiled => u64::MAX,
                    _ => 0,
                };
                let rights = match number(f, 5) {
                    0 => Rights {
                        read: true,
                        ..Rights::NONE
                    },
                    1 => Rights {
                        write: false,
                        ..Rights::ALL
                    },
                    _ => Rights::ALL,
                };
                if spoil_first {
                    source = spoil(source, &self.os, e, [a, b]);
                } else if spoil_second {
                    target = spoil(target, &self.os, e, [c, d]);
                }
                let _ = self.os.copy(source, target, rights, badge);
            }
            What::Move => {
                let parents = number(e, 2) == 0;
                let source = full_slot(&self.os, [a, b], number(f, 3) == 0, |slot, _| {
                    !parents || self.os.model().child_count(slot) > 0
                });
                let mut source = source.unwrap_or(fallback);
                let mut target = empty_slot(&self.os, [c, d]).unwrap_or(fallback);
                if spoil_first {
                    source = spoil(source, &self.os, e, [a, b]);
                } else if spoil_second {
                    target = spoil(target, &self.os, e, [c, d]);
                }
                let _ = self.os.move_cap(source, target);
            }
            What::Delete => {
                let kind = number(e, 3);
                let slot = full_slot(
                    &self.os,
                    [a, b],
                    number(f, 20) == 0,
                    |slot, cap| match kind {
                        0 => matches!(cap.kind, Kind::CapTable | Kind::Thread),
                        1 => self.os.model().child_count(slot) > 0,
                        _ => true,
                    },
                );
                let mut slot = slot.unwrap_or(fallback);
                if op.spoiled {
                    slot = spoil(slot, &self.os, e, [c, d]);
                }
                let _ = self.os.delete(slot);
            }
            What::Revoke => {
                let small = number(e, 3) != 0;
                let slot = full_slot(&self.os, [a, b], number(f, 3) == 0, |slot, _| {
                    let children = self.os.model().child_count(slot);
                    children > 0 && (!small || children < 3)
                });
                let mut slot = slot.unwrap_or(fallback);
                if op.spoiled {
                    slot = spoil(slot, &self.os, e, [c, d]);
                }
                self.start(Call::Revoke { slot }, op);
            }
            What::RevokeFromInside => {
                if let Some((source, target)) = self.trap([a, b]) {
                    let _ = self.os.move_cap(source, target);
                    self.start(Call::Revoke { slot: target }, op);
                }
            }
            What::Sweep => {
                // A longer sweep would leave the other calls nothing to empty.
                let _ = self.os.sweep(op.steps.min(5));
            }
            What::Resume => {
                if !self.waiting.is_empty() {
                    // "whoever repeats an unfinished call must call `take_flush`
                    // in between"
                    self.os.take_flush();
                    let call = self.waiting.remove(a.index(self.waiting.len()));
                    self.start(call, op);
                }
            }
            What::Write => {
                let page = |_, cap: Option<Capability>| {
                    cap.is_some_and(|cap| cap.kind == Kind::Page && !cap.device)
                };
                if let Some(slot) = slot_where(&self.os, [a, b], page) {
                    let byte = u8::try_from(1 + number(c, 255)).unwrap();
                    let _ = self.os.write_page(slot, 0, &[byte; 4096]);
                }
            }
            What::Build => self.build(op),
            What::Fault => self.cause_fault(op),
            What::Ask(call) => self.ask_alone(call, op),
            What::Meet => self.meet(op),
            What::Gather => self.gather(op),
            What::ServeMany => self.serve_many(op),
            What::EndWait => self.end_something(op),
            What::Replace => self.replace_thread(op),
            What::Demand(call) => self.demand_alone(call, op),
            What::Interrupt => self.cause_interrupt(op),
            What::Drive => self.drive(op),
            What::PassTime => self.pass_time(op),
            What::EndConnection => self.end_connection(op),
            What::EndLink => self.end_link(op),
            What::Reuse => self.reuse(op),
            What::Equip => self.equip(op),
            _ => {
                let deed = self.deed(what, op);
                let deed = if op.spoiled {
                    self.spoil_deed(deed, op)
                } else {
                    deed
                };
                let _ = self.os.act(&deed);
            }
        }
        if op.schedules {
            self.os.schedule();
        }
        if op.flushes {
            self.os.take_flush();
        }
    }

    /// Names slot `index` of the first table.
    fn own(&self, index: u64) -> Place {
        let via = own_table(&self.os);
        Place::Table { via, index }
    }

    /// Picks a slot of a CapTable with a capability of this kind that `suits`. No
    /// call can name a slot of a Thread.
    fn find_of(
        &self,
        kind: Kind,
        picks: [Index; 2],
        suits: impl Fn(u64, Capability) -> bool,
    ) -> Option<Place> {
        let in_table = |slot: u64| {
            let tables = self.os.model().caps();
            { tables }.any(|(_, table)| {
                table.kind == Kind::CapTable && (table.address..table.end()).contains(&slot)
            })
        };
        slot_where(&self.os, picks, |slot, cap| {
            cap.is_some_and(|cap| cap.kind == kind && suits(slot, cap)) && in_table(slot)
        })
    }

    /// As [`Run::find_of`], but falls back to any capability of this kind.
    fn slot_of(
        &self,
        kind: Kind,
        picks: [Index; 2],
        better: impl Fn(u64, Capability) -> bool,
    ) -> Place {
        self.find_of(kind, picks, better)
            .or_else(|| self.find_of(kind, picks, |_, _| true))
            .unwrap_or(self.own(1))
    }

    /// Returns the address of the object that `place` names, or 0.
    fn object(&self, place: Place) -> u64 {
        let model = self.os.model();
        let slot = model.find(place).ok();
        slot.and_then(|slot| model.cap(slot))
            .map_or(0, |cap| cap.address)
    }

    /// Picks an address where nothing is mapped, preferring those with `missing` PageTables on the way.
    fn address(&self, space: Place, missing: impl Fn(usize) -> bool, index: Index) -> u64 {
        let all = if self.is_for_device(space) {
            device_addresses()
        } else {
            addresses()
        };
        let space = self.object(space);
        let good: Vec<u64> = all
            .iter()
            .copied()
            .filter(|address| !self.os.model().is_used(space, *address))
            .filter(|address| missing(self.os.model().missing_tables(space, *address)))
            .collect();
        pick(&good, index).unwrap_or(*index.get(&all))
    }

    /// Reports whether `place` names a DeviceSpace.
    fn is_for_device(&self, place: Place) -> bool {
        let model = self.os.model();
        let slot = model.find(place).ok();
        let cap = slot.and_then(|slot| model.cap(slot));
        cap.is_some_and(|cap| cap.kind == Kind::DeviceSpace)
    }

    /// Picks an AddressSpace or a DeviceSpace.
    fn space(&self, picks: [Index; 2]) -> Place {
        let device = (number(picks[0], 5) < 2)
            .then(|| self.find_of(Kind::DeviceSpace, picks, |_, _| true))
            .flatten();
        device.unwrap_or_else(|| self.slot_of(Kind::AddressSpace, picks, |_, _| true))
    }

    /// Finds a Page that can be mapped in this space.
    fn page_for(&self, space: Place, picks: [Index; 2]) -> Option<Place> {
        let for_device = self.is_for_device(space);
        self.find_of(Kind::Page, picks, |_, cap| {
            let readable = cap.rights.is_some_and(|rights| rights.read);
            cap.mapped.is_none() && readable && !(for_device && cap.device)
        })
    }

    /// Chooses the arguments of a short call of M3 so that it probably succeeds.
    fn deed(&self, what: What, op: &Op) -> Deed<Place> {
        let [a, b, c, d, e, f, g] = op.picks;
        let model = self.os.model();
        let state = |cap: Capability| model.thread(cap.address).map(|thread| thread.state);
        let any_thread = || self.slot_of(Kind::Thread, [a, b], |_, _| true);
        let stopped = || {
            self.slot_of(Kind::Thread, [a, b], |_, c| {
                state(c) == Some(State::Stopped)
            })
        };
        let space = self.space([c, d]);
        // Mostly what a device can have.
        let is_modest = self.is_for_device(space) && number(b, 5) > 0;
        match what {
            What::MapPage => Deed::MapPage {
                page: self
                    .page_for(space, [a, b])
                    .filter(|_| number(d, 8) > 0)
                    .or_else(|| self.free_page([a, b]))
                    .unwrap_or_else(|| self.slot_of(Kind::Page, [a, b], |_, _| true)),
                space,
                address: self.address(space, |missing| missing == 0, e),
                access: Rights {
                    read: true,
                    write: number(f, 3) == 0,
                    extra: number(g, 3) == 0 && !is_modest,
                },
                combine: number(g, 4) == 1 && !is_modest,
            },
            What::MapTable => Deed::MapTable {
                // Sometimes one that still holds something.
                table: self
                    .empty_table([a, b])
                    .filter(|_| number(f, 4) > 0)
                    .or_else(|| {
                        self.find_of(Kind::PageTable, [a, b], |_, cap| cap.mapped.is_none())
                    })
                    .unwrap_or_else(|| self.slot_of(Kind::PageTable, [a, b], |_, _| true)),
                space,
                // Sometimes one that needs no PageTable.
                address: self.address(space, |missing| missing > 0 || number(g, 4) == 0, e),
            },
            What::Unmap => {
                let kind = [Kind::Page, Kind::PageTable][usize::from(number(c, 2) == 0)];
                let filled = number(d, 2) == 0;
                Deed::Unmap {
                    slot: self.slot_of(kind, [a, b], |_, cap| {
                        cap.mapped.is_some() || (filled && !model.is_empty_table(cap.address))
                    }),
                }
            }
            What::Attach => {
                let index = 1 + number(e, 3);
                let kinds = [Kind::CapTable, Kind::AddressSpace, Kind::Endpoint];
                Deed::Attach {
                    thread: any_thread(),
                    index,
                    // Sometimes one that must not be used.
                    source: self.slot_of(*e.get(&kinds), [c, d], |_, cap| {
                        let is_weak = cap.rights.is_some_and(|rights| !rights.write);
                        is_weak == (number(f, 3) == 0)
                    }),
                }
            }
            What::SetRegisters => Deed::SetRegisters {
                thread: stopped(),
                entry: number(c, 1 << 20),
                stack: u64::MAX - number(d, 100),
                argument: number(e, 1 << 40),
            },
            What::SetPriority => Deed::SetPriority {
                thread: any_thread(),
                priority: [0, 1, 1, 2, 63][usize::try_from(number(c, 5)).unwrap()],
            },
            What::Start => Deed::Start {
                thread: self.slot_of(Kind::Thread, [a, b], |_, cap| {
                    let full = |index| model.cap(cap.address + index * SLOT).is_some();
                    state(cap) == Some(State::Stopped) && full(1) && full(2)
                }),
            },
            What::Stop => Deed::Stop {
                thread: self.slot_of(Kind::Thread, [a, b], |_, c| {
                    state(c) != Some(State::Stopped)
                }),
            },
            What::Yield => Deed::Yield,
            What::Save => Deed::Save([u64::MAX - number(a, 1000); REGISTERS]),
            _ => {
                let current = model.current().and_then(|thread| model.thread(thread));
                let left = current.and_then(|thread| thread.left).unwrap_or(1);
                let used = [
                    0,
                    1,
                    left.saturating_sub(1),
                    left,
                    left + 1,
                    number(b, self.os.layout.machine.turn),
                    u64::MAX,
                ];
                Deed::Charge(*a.get(&used))
            }
        }
    }

    /// Makes one argument of a call wrong, if it has any.
    fn spoil_deed(&self, deed: Deed<Place>, op: &Op) -> Deed<Place> {
        let [a, b, c, d, ..] = op.picks;
        // A wrong slot. The second one half of the time, if there are two.
        let skipped = number(d, 2);
        let mut seen = 0;
        let mut wrong = |slot| {
            seen += 1;
            if seen - 1 == skipped {
                Ok::<_, Error>(spoil(slot, &self.os, a, [b, c]))
            } else {
                Ok(slot)
            }
        };
        if number(b, 2) == 0 {
            let spoiled = deed.with(&mut wrong).unwrap();
            // `attach` stops the kernel if it is asked to copy a slot of a Thread
            // into itself. No call can name such a slot, so that is a kernel bug.
            let in_thread = |source: &Place| matches!(source, Place::Thread { .. });
            let is_impossible =
                matches!(&spoiled, Deed::Attach { source, .. } if in_thread(source));
            return if is_impossible { deed } else { spoiled };
        }
        let far = [
            0x7fff_ffff_f000,
            1 << 47,
            u64::MAX - 4095,
            // Only a DeviceSpace refuses these.
            1 << 39,
            0xfee0_0000,
            0xfeef_f000,
        ];
        let far = far[usize::try_from(number(c, 6)).unwrap()];
        match deed {
            Deed::MapPage {
                page,
                space,
                address,
                access,
                combine,
            } => Deed::MapPage {
                page,
                space,
                address: if skipped == 0 { address + 8 } else { far },
                access,
                combine,
            },
            Deed::MapTable { table, space, .. } => Deed::MapTable {
                table,
                space,
                address: far,
            },
            Deed::Attach { thread, source, .. } => Deed::Attach {
                thread,
                index: 4 * skipped,
                source,
            },
            Deed::SetRegisters {
                thread,
                stack,
                argument,
                ..
            } => Deed::SetRegisters {
                thread,
                entry: far,
                stack,
                argument,
            },
            Deed::SetPriority { thread, .. } => Deed::SetPriority {
                thread,
                priority: 64 + skipped,
            },
            other => other.with(&mut wrong).unwrap(),
        }
    }

    /// Makes an address usable, one PageTable after another, and maps a Page.
    fn build(&mut self, op: &Op) {
        let [a, b, c, d, e, f, _] = op.picks;
        let space = self.space([c, d]);
        let address = self.address(space, |_| true, e);
        while self.os.model().missing_tables(self.object(space), address) > 0 {
            if self.empty_table([a, b]).is_none() {
                self.retype(op, Some(Kind::PageTable));
            }
            let Some(table) = self.empty_table([a, b]) else {
                return;
            };
            let deed = Deed::MapTable {
                table,
                space,
                address,
            };
            if self.os.act(&deed).is_err() {
                return;
            }
        }
        let Some(page) = self.page_for(space, [a, b]) else {
            return;
        };
        let access = Rights {
            read: true,
            ..Rights::NONE
        };
        let map = |extra, combine| Deed::MapPage {
            page,
            space,
            address,
            access: Rights { extra, ..access },
            combine,
        };
        if self.is_for_device(space) && number(f, 3) == 0 {
            // More than a device can have, where everything else is right.
            let extra = number(f, 2) == 0;
            let _ = self.os.act(&map(extra, !extra));
        }
        let _ = self.os.act(&map(false, false));
    }

    /// Gives a Thread a table, an address space and a priority, and starts it.
    fn equip(&mut self, op: &Op) {
        let [a, b, c, d, e, f, _] = op.picks;
        let Deed::Start { thread } = self.deed(What::Start, op) else {
            return;
        };
        for (index, kind) in [(1, Kind::CapTable), (2, Kind::AddressSpace)] {
            let source = self.slot_of(kind, [c, d], |_, _| true);
            let _ = self.os.act(&Deed::Attach {
                thread,
                index,
                source,
            });
        }
        let priority = number(e, 3);
        let _ = self.os.act(&if number(f, 3) == 0 {
            Deed::BootStart { thread, priority }
        } else {
            Deed::Start { thread }
        });
        // Sometimes a second one, so that Threads meet in a queue.
        let other = self.slot_of(Kind::Thread, [b, a], |_, _| true);
        let _ = self.os.act(&Deed::SetPriority {
            thread: other,
            priority,
        });
    }

    /// Finds an Untyped and an empty slot of a table that was made from it.
    fn trap(&self, picks: [Index; 2]) -> Option<(Place, Place)> {
        let model = self.os.model();
        let mut traps = Vec::new();
        for (table, slots) in containers(&self.os) {
            let parent = model.parent(table.via());
            let untyped = |slot, cap: Option<Capability>| {
                Some(slot) == parent && cap.is_some_and(|cap| cap.kind == Kind::Untyped)
            };
            let source = slot_where(&self.os, [picks[1]; 2], untyped);
            let empty = slots.iter().position(|slot| model.cap(*slot).is_none());
            if let (Some(source), Some(empty)) = (source, empty) {
                let index = u64::try_from(empty).unwrap() + 1;
                traps.push((source, with_index(table, index)));
            }
        }
        pick(&traps, picks[0])
    }

    /// Returns a kind of object that a call needs and that does not exist in a
    /// state in which it could be used.
    fn missing(&self, what: What, op: &Op) -> Option<Kind> {
        let all = [op.picks[0], op.picks[1]];
        let page = self.free_page(all);
        let table = self.empty_table(all);
        let space = self.find_of(Kind::AddressSpace, all, |_, _| true);
        let thread = self.find_of(Kind::Thread, all, |_, cap| {
            let thread = self.os.model().thread(cap.address);
            thread.is_some_and(|thread| thread.state == State::Stopped)
        });
        match what {
            What::MapPage | What::MapTable | What::Build | What::Equip if space.is_none() => {
                Some(Kind::AddressSpace)
            }
            What::MapTable if table.is_none() => Some(Kind::PageTable),
            What::MapPage | What::Build if page.is_none() => Some(Kind::Page),
            What::Equip if thread.is_none() => Some(Kind::Thread),
            _ => None,
        }
    }

    /// Finds a Page that `map_page` accepts.
    fn free_page(&self, picks: [Index; 2]) -> Option<Place> {
        self.find_of(Kind::Page, picks, |_, cap| {
            let readable = cap.rights.is_some_and(|rights| rights.read);
            cap.mapped.is_none() && readable
        })
    }

    /// Finds a PageTable that `map_table` accepts.
    fn empty_table(&self, picks: [Index; 2]) -> Option<Place> {
        self.find_of(Kind::PageTable, picks, |_, cap| {
            cap.mapped.is_none() && self.os.model().is_empty_table(cap.address)
        })
    }

    /// Makes a retype call that fits in what is free, unless it is spoiled. Makes
    /// objects of the kind `wanted` if there is one.
    fn retype(&mut self, op: &Op, wanted: Option<Kind>) {
        let [a, b, c, d, e, f, g] = op.picks;
        let model = self.os.model();
        // A retype without children resets, so the whole Untyped is free. If the
        // first child is dying, this sometimes asks for more than is free, so
        // that the call has to empty the child.
        let greedy = number(g, 2) == 0;
        let dying = |slot: u64| model.next_container(&Found::Revoke { slot }).is_some();
        let room = |slot: u64, cap: Capability| {
            if model.child_count(slot) == 0 || (greedy && dying(slot)) {
                cap.size()
            } else {
                cap.size() - cap.used
            }
        };
        let blocked = greedy.then(|| {
            slot_where(&self.os, [a, b], |slot, cap| {
                cap.is_some_and(|cap| cap.kind == Kind::Untyped) && dying(slot)
            })
        });
        let least = wanted.map_or(1, |kind| 1 << kind.fixed_bits().unwrap());
        let source = blocked.flatten().or_else(|| {
            full_slot(&self.os, [a, b], true, |slot, cap| {
                cap.kind == Kind::Untyped
                    && room(slot, cap) >= least
                    && !(wanted.is_some() && cap.device)
            })
        });
        let mut source = source.unwrap_or(self.own(2));
        let slot = model.find(source).ok();
        let cap = slot.and_then(|slot| Some((slot, model.cap(slot)?)));
        let (room, device) = cap.map_or((0, false), |(slot, cap)| (room(slot, cap), cap.device));
        let must_empty = blocked.flatten().is_some();
        let free = cap.map_or(0, |(_, cap)| cap.size() - cap.used);

        // Containers and Untypeds come up more often than the rest.
        let mut kinds = vec![(Kind::Page, 12), (Kind::Untyped, 6 + number(d, 7))];
        if !device {
            let table = (Kind::CapTable, 7 + number(d, 3));
            kinds.extend([table, table, table, table, kinds[1], (Kind::Page, 12)]);
            kinds.extend([(Kind::Thread, 11), (Kind::Thread, 12)]);
            kinds.extend([(Kind::Endpoint, 6), (Kind::Endpoint, 6)]);
            kinds.extend([(Kind::Notification, 6), (Kind::Reply, 6)]);
            kinds.extend([(Kind::PageTable, 13), (Kind::AddressSpace, 13)]);
            kinds.push((Kind::DeviceSpace, 13));
            if is_talk(self.os.layout) {
                kinds.retain(|(_, bits)| *bits != 13);
                kinds.extend([(Kind::Endpoint, 6), (Kind::Reply, 6), (Kind::Thread, 11)]);
                if can_connect(self.os.layout) {
                    kinds.extend([(Kind::DeviceSpace, 13), (Kind::PageTable, 13)]);
                }
            } else if has_program(&self.os) {
                kinds.extend([(Kind::PageTable, 13); 5]);
                kinds.extend([(Kind::Page, 12), (Kind::Thread, 11), (Kind::Thread, 12)]);
            }
        }
        if let Some(kind) = wanted {
            kinds = vec![(kind, u64::from(kind.fixed_bits().unwrap()))];
            if kind == Kind::Thread {
                kinds.push((kind, 12));
            }
        }
        let fitting: Vec<_> = kinds.into_iter().filter(|k| 1 << k.1 <= room).collect();
        let large: Vec<_> = fitting
            .iter()
            .copied()
            .filter(|k| 1 << k.1 > free)
            .collect();
        let fitting = if must_empty && !large.is_empty() {
            large
        } else {
            fitting
        };
        let (kind, bits) = pick(&fitting, c).unwrap_or((Kind::Untyped, 6));
        let most = (room >> bits).clamp(1, 4);
        let mut count = 1 + number(e, most);

        // A place followed by enough empty slots.
        let mut starts = Vec::new();
        for (first, slots) in containers(&self.os) {
            let width = usize::try_from(count).unwrap();
            let runs = slots.windows(width).zip(1..).filter(|(run, _)| {
                first.container() == Kind::CapTable && run.iter().all(|s| model.cap(*s).is_none())
            });
            // The first few are enough. More would favour the largest table.
            starts.extend(runs.take(3).map(|(_, index)| with_index(first, index)));
        }
        let mut target = pick(&starts, f).unwrap_or(self.own(1));

        let mut size = match kind.fixed_bits() {
            // 0 means the same.
            Some(11) if bits == 11 => [0, 11][usize::from(number(d, 2) == 0)],
            Some(fixed) if u64::from(fixed) == bits => 0,
            _ => bits,
        };
        let mut kind = kind.number();
        if op.spoiled {
            match number(g, 6) {
                0 => kind = number(c, 12),
                1 => size = number(d, 50),
                2 => count = number(e, 300),
                3 => source = spoil(source, &self.os, a, [d, e]),
                _ => target = spoil(target, &self.os, a, [d, e]),
            }
            if target.container() != Kind::CapTable {
                target = Place::Table {
                    via: target.via(),
                    index: target.index(),
                };
            }
        }
        let call = Call::Retype {
            source,
            kind,
            size,
            count,
            target,
        };
        self.start(call, op);
    }

    /// Revokes an Untyped with something that is mapped for a device, and makes a Page from it.
    /// The IOMMUs must forget the old one first. Chance alone rarely does this in time.
    fn reuse(&mut self, op: &Op) {
        let [a, b, c, ..] = op.picks;
        let model = self.os.model();
        let mapped = slot_where(&self.os, [a, b], |slot, _| model.is_read_by_a_device(slot));
        let Some(mut slot) = mapped.and_then(|place| model.find(place).ok()) else {
            return;
        };
        while model.cap(slot).is_some_and(|cap| cap.kind != Kind::Untyped) {
            slot = model.parent(slot).unwrap();
        }
        let Some(source) = self.place_of_slot(slot) else {
            return;
        };
        if self.os.run(&Call::Revoke { slot: source }, 1000) != Ok(Progress::Done) {
            return;
        }
        let empty = empty_slot(&self.os, [c, a]);
        let Some(target) = empty.filter(|place| place.container() == Kind::CapTable) else {
            return;
        };
        let call = Call::Retype {
            source,
            kind: Kind::Page.number(),
            size: 0,
            count: 1,
            target,
        };
        self.start(call, op);
    }

    /// Runs a long call. An unfinished one either waits while other calls run,
    /// or is repeated at once.
    fn start(&mut self, call: Call, op: &Op) {
        match self.os.run(&call, op.steps) {
            Ok(Progress::Unfinished) if op.interrupted && self.waiting.len() < MOST_WAITING => {
                self.waiting.push(call);
            }
            Ok(Progress::Unfinished) => {
                self.os.take_flush();
                let _ = self.os.finish(&call, op.steps);
            }
            Ok(Progress::Done) | Err(_) => {}
        }
    }

    /// Finishes everything that is unfinished, then takes back all RAM.
    fn end(mut self) -> Os {
        for call in std::mem::take(&mut self.waiting) {
            self.os.take_flush();
            let _ = self.os.finish(&call, 3);
        }
        if is_drive(self.os.layout) {
            self.probe_lines();
        }
        while self.os.sweep(7) == Progress::Unfinished {}
        assert_eq!(self.os.dying(), []);
        self.os.compare_pages();

        for index in 2..=5 {
            let slot = self.own(index);
            if self.os.model().find(slot).is_ok() {
                let _ = self.os.finish(&Call::Revoke { slot }, 50);
            }
        }
        self.os
    }
}

/// Runs one whole sequence and returns the kernel at its end.
fn run(ops: &[Op], scene: &'static Layout, subject: Subject) -> Os {
    let mut run = Run::new(scene, subject);
    for op in ops {
        run.apply(op);
    }
    run.end()
}

thread_local! {
    /// Whether panics on this thread are expected and need no message.
    static QUIET: Cell<bool> = const { Cell::new(false) };
}

/// Runs a sequence and turns a panic into an error. The message is printed once,
/// for the shortest sequence, and not for each attempt to shorten it.
fn attempt(ops: &[Op], scene: &'static Layout, subject: Subject) -> Result<Os, String> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let usual = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !QUIET.get() {
                usual(info);
            }
        }));
    });
    QUIET.set(true);
    let result = panic::catch_unwind(|| run(ops, scene, subject));
    QUIET.set(false);
    result.map_err(|problem| {
        let text = problem.downcast_ref::<String>().cloned();
        text.or_else(|| problem.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_else(|| "a panic without a message".to_owned())
    })
}

/// How many sequences to run. `KCORE_CASES` overrides it.
fn cases(usual: u32) -> u32 {
    std::env::var("KCORE_CASES").map_or(usual, |cases| cases.parse().unwrap())
}

/// Where the random numbers start. `KCORE_SEED` repeats an earlier run.
fn seed() -> u64 {
    std::env::var("KCORE_SEED").map_or_else(
        |_| RandomState::new().build_hasher().finish(),
        |seed| seed.parse().unwrap(),
    )
}

fn config(cases: u32) -> Config {
    Config {
        cases,
        failure_persistence: None,
        max_shrink_iters: 3000,
        max_shrink_time: 20_000,
        ..Config::default()
    }
}

/// Runs random sequences on the core and on the model. See the top of this file
/// for what is compared.
fn compare_with_the_model(scene: &'static Layout, usual: u32, length: usize) {
    let seed = seed();
    let config = Config {
        rng_seed: RngSeed::Fixed(seed),
        ..config(cases(usual))
    };
    let ops = ops(length, scene);
    let result = TestRunner::new(config).run(&ops, |ops| {
        attempt(&ops, scene, Subject::Core)
            .map(drop)
            .map_err(TestCaseError::fail)
    });
    if let Err(failure) = result {
        panic!("with KCORE_SEED={seed}: {failure}");
    }
}

#[test]
fn the_core_behaves_like_the_model() {
    let (usual, length) = if cfg!(miri) { (1, 12) } else { (150, 60) };
    compare_with_the_model(&SMALL, usual, length);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "one comparison reads all entries of all tables, which takes Miri minutes"
)]
fn the_core_behaves_like_the_model_with_threads_and_address_spaces() {
    compare_with_the_model(&LARGE, 150, 80);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "one comparison reads all entries of all tables, which takes Miri minutes"
)]
fn the_core_behaves_like_the_model_with_messages() {
    compare_with_the_model(&TALK, 150, 80);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "one comparison reads all entries of all tables, which takes Miri minutes"
)]
fn the_core_behaves_like_the_model_with_devices() {
    compare_with_the_model(&DRIVE, 150, 80);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "one comparison reads all entries of all tables, which takes Miri minutes"
)]
fn the_core_behaves_like_the_model_with_an_iommu() {
    compare_with_the_model(&CONNECT, 150, 80);
}

/// Runs sequences on the model alone and counts what happened, because a
/// generator that only causes errors tests nothing. Fails if the model breaks an
/// invariant.
fn count_on_the_model(scene: &'static Layout, least: u32, length: usize) -> BTreeMap<String, u32> {
    let mut tally = BTreeMap::new();
    let rng = TestRng::deterministic_rng(RngAlgorithm::ChaCha);
    // Fewer would not reach every case.
    let sequences = cases(least).max(least);
    let mut runner = TestRunner::new_with_rng(config(sequences), rng);
    let ops = ops(length, scene);
    for number in 0..sequences {
        let ops = ops.new_tree(&mut runner).unwrap().current();
        let subject = MODELS[usize::from(number % 3 == 0)];
        match attempt(&ops, scene, subject) {
            Ok(os) => {
                for (what, times) in os.tally {
                    *tally.entry(what).or_insert(0) += times;
                }
            }
            Err(problem) => panic!("{problem}"),
        }
    }
    println!("{tally:#?}");
    tally
}

/// Fails unless each of these calls succeeds more than `times` as often as it
/// fails.
fn mostly_succeed(tally: &BTreeMap<String, u32>, times: u32, calls: &[&str]) {
    for call in calls {
        let count = |good: bool| -> u32 {
            let ours = tally
                .iter()
                .filter(|(what, _)| what.split(':').next() == Some(call));
            let ends = ["()", "Done", "Waits"];
            ours.filter(|(what, _)| ends.iter().any(|end| what.ends_with(end)) == good)
                .filter(|(what, _)| !what.ends_with("Unfinished"))
                .map(|(_, count)| count)
                .sum()
        };
        let (good, bad) = (count(true), count(false));
        assert!(good > times * bad, "{call}: {good} succeed and {bad} fail");
    }
}

/// Fails unless each of these errors and events came up.
fn all_seen(tally: &BTreeMap<String, u32>, errors: &[(&str, Error)], events: &[&str]) {
    let errors = errors.iter().map(|(call, e)| format!("{call}: {e:?}"));
    let wanted = errors.chain(events.iter().map(|what| (*what).to_owned()));
    let missing: Vec<String> = wanted.filter(|what| !tally.contains_key(what)).collect();
    assert_eq!(missing, [""; 0], "never seen");
}

/// The model keeps the rules in `invariants.md` in random sequences, and they
/// reach every case.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM, so Miri finds nothing")]
fn the_model_keeps_the_invariants_and_the_sequences_reach_every_case() {
    let tally = count_on_the_model(&SMALL, 150, 60);
    mostly_succeed(&tally, 2, &["retype", "copy", "move", "delete", "revoke"]);
    let errors = [
        ("retype", Error::InvalidSlot),
        ("retype", Error::EmptySlot),
        ("retype", Error::WrongKind),
        ("retype", Error::SlotInUse),
        ("retype", Error::InvalidType),
        ("retype", Error::InvalidSize),
        ("retype", Error::InvalidCount),
        ("retype", Error::NotEnoughRam),
        ("copy", Error::CannotCopy),
        ("copy", Error::SlotInUse),
        ("move", Error::EmptySlot),
        ("move", Error::SlotInUse),
        ("delete", Error::InvalidSlot),
        ("revoke", Error::EmptySlot),
    ];
    let events = [
        "retype: Unfinished",
        "revoke: Unfinished",
        "sweep: Unfinished",
        "step of retype: reset",
        "step of retype: emptied a slot",
        "step of retype: finished a container",
        "step of revoke: finished a container",
        "step of sweep: finished a container",
    ];
    all_seen(&tally, &errors, &events);
}

/// The same for the calls of M3.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM, so Miri finds nothing")]
fn the_sequences_with_threads_and_address_spaces_reach_every_case() {
    let tally = count_on_the_model(&LARGE, 500, 80);
    let calls = [
        "retype",
        "copy",
        "move",
        "delete",
        "revoke",
        "map_page",
        "map_table",
        "unmap",
        "attach",
        "set_registers",
        "set_priority",
        "boot_start",
        "start",
        "stop",
    ];
    // Threads and mapped Pages are fewer than slots, so more calls miss.
    mostly_succeed(&tally, 1, &calls);
    let errors = [
        ("copy", Error::CannotCopy),
        ("map_page", Error::InvalidAddress),
        ("map_page", Error::InvalidAccess),
        ("map_page", Error::AlreadyMapped),
        ("map_page", Error::AddressInUse),
        ("map_page", Error::NoPageTable),
        ("map_table", Error::InvalidAddress),
        ("map_table", Error::AlreadyMapped),
        ("map_table", Error::TableNotEmpty),
        ("map_table", Error::AddressInUse),
        ("unmap", Error::WrongKind),
        ("attach", Error::InvalidSlot),
        ("attach", Error::WrongKind),
        ("set_registers", Error::InvalidAddress),
        ("set_registers", Error::NotStopped),
        ("set_priority", Error::InvalidPriority),
        ("start", Error::NotConfigured),
    ];
    let events = [
        "schedule: true",
        "schedule: false",
        "take_flush: true",
        "take_flush: false",
        "step of retype: waits for take_flush",
        "step of revoke: emptied a table",
        "step of sweep: emptied a table",
        "a Thread was displaced",
        "two Threads wait in one queue",
        "the current Thread lost its address space",
        "a small Thread finds its first vector registers",
        "a small Thread finds its own vector registers",
        "a large Thread finds its first vector registers",
        "a large Thread finds its own vector registers",
        "a Thread runs in the place of a dead one",
        "a Page is mapped for a device",
        "a PageTable is mapped for a device",
    ];
    all_seen(&tally, &errors, &events);
}

/// The same for the calls of M4, faults, and every way a wait can end.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM, so Miri finds nothing")]
fn the_sequences_with_messages_reach_every_case() {
    let tally = count_on_the_model(&TALK, 400, 80);
    let calls = [
        "send",
        "call",
        "recv",
        "reply",
        "reply_recv",
        "signal",
        "wait",
    ];
    mostly_succeed(&tally, 1, &calls);
    let slots = [Error::InvalidSlot, Error::EmptySlot, Error::WrongKind];
    let mut errors = Vec::new();
    for call in calls {
        errors.extend(slots.map(|error| (call, error)));
    }
    errors.extend([
        ("send", Error::MissingRight),
        ("send", Error::CannotCopy),
        ("call", Error::MissingRight),
        ("call", Error::CannotCopy),
        ("call", Error::NoReply),
        ("recv", Error::MissingRight),
        ("recv", Error::ReplyInUse),
        ("reply", Error::CannotCopy),
        ("reply", Error::NoCaller),
        ("reply_recv", Error::MissingRight),
        ("reply_recv", Error::CannotCopy),
        ("reply_recv", Error::ReplyInUse),
        ("signal", Error::MissingRight),
        ("wait", Error::MissingRight),
        ("recv", Error::NotificationInUse),
        ("reply_recv", Error::NotificationInUse),
        ("wait", Error::NotificationInUse),
        ("attach", Error::MissingRight),
    ]);
    all_seen(&tally, &errors, &[]);

    // Every pairing.
    let mut events = Vec::new();
    for first in ["sender", "receiver"] {
        for reply in ["a", "no"] {
            for (kind, capability) in [
                ("send", "a capability"),
                ("send", "no capability"),
                ("call", "a capability"),
                ("call", "no capability"),
                ("fault", "no capability"),
            ] {
                events.push(format!(
                    "{kind}: {first} first, {reply} Reply, {capability}"
                ));
            }
        }
    }
    // Every way in which a wait ends early.
    for state in [
        "Sending",
        "Calling",
        "Faulting",
        "Receiving",
        "AwaitingAnswer",
        "AwaitingFaultAnswer",
        "AwaitingSignal",
    ] {
        events.push(format!("{state}: its object dies"));
    }
    for state in ["Receiving", "AwaitingAnswer", "AwaitingFaultAnswer"] {
        events.push(format!("{state}: its Reply dies"));
    }
    for state in [
        "Sending",
        "Calling",
        "Faulting",
        "Receiving",
        "AwaitingAnswer",
        "AwaitingFaultAnswer",
        "AwaitingSignal",
    ] {
        events.push(format!("{state}: is stopped"));
        events.push(format!("{state}: dies"));
    }
    let others = [
        "answer to a call: a capability",
        "answer to a call: no capability",
        "answer to a call: no slot for the capability",
        "answer to a fault: goes on",
        "answer to a fault: stops",
        "answer after the Endpoint has died",
        "an Endpoint dies with two callers and a queue",
        "reply_recv without a caller",
        "signal wakes a Thread",
        "signal sets bits",
        "wait finds bits",
        "a receiver uses a Notification",
        "a message frees a Notification",
        "signal ends a recv",
        "recv finds bits before a message",
        "recv finds bits without a message",
        "Receiving: its Notification dies",
        "woken with nothing left",
        "woken with some of its turn left",
        "fault: true",
        "fault: false",
        "step of revoke: ended a wait",
        "step of revoke: finished an Endpoint or Notification",
        "step of retype: ended a wait",
        "step of retype: finished an Endpoint or Notification",
        "step of sweep: ended a wait",
        "step of sweep: finished an Endpoint or Notification",
    ];
    events.extend(others.map(str::to_owned));
    // What became of a capability whose slots changed while a Thread waited.
    for lost in [
        "its slot is gone",
        "it cannot be copied any more",
        "a wrong slot for the capability",
        "a full slot for the capability",
        "no slot for the capability",
    ] {
        let mut seen = tally.keys();
        assert!(seen.any(|what| what.ends_with(lost)), "never seen: {lost}");
    }
    let events: Vec<&str> = events.iter().map(String::as_str).collect();
    all_seen(&tally, &[], &events);
}

/// The same for the calls of M5, every row of the table of line states, and every way
/// in which a connection ends.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM, so Miri finds nothing")]
fn the_sequences_with_devices_reach_every_case() {
    let tally = count_on_the_model(&DRIVE, 400, 80);
    let interrupts = ["bind", "acknowledge", "message_of", "set_timer"];
    let ports = ["port_in", "port_out"];
    mostly_succeed(&tally, 1, &["narrow"]);
    mostly_succeed(&tally, 1, &interrupts);
    mostly_succeed(&tally, 1, &ports);
    let mut errors = vec![
        ("narrow", Error::InvalidCount),
        ("narrow", Error::SlotInUse),
        ("bind", Error::MissingRight),
        ("port_in", Error::InvalidSize),
        ("port_out", Error::InvalidSize),
        ("copy", Error::InvalidBadge),
        ("map_page", Error::NoPageTable),
    ];
    errors.extend(interrupts.map(|call| (call, Error::InvalidInterrupt)));
    for call in ["narrow"].into_iter().chain(interrupts).chain(ports) {
        errors.extend(
            [
                Error::InvalidSlot,
                Error::EmptySlot,
                Error::WrongKind,
                Error::OutOfRange,
            ]
            .map(|error| (call, error)),
        );
    }
    let events = [
        // The rows of the table: an interrupt comes.
        "StaysActive comes",
        "Changes comes",
        "Changes comes again",
        "Message comes",
        "StaysActive comes without a connection",
        "Changes comes without a connection",
        "Message comes without a connection",
        // And `acknowledge`.
        "acknowledge StaysActive that waits",
        "acknowledge StaysActive that has not come",
        "acknowledge Changes that waits",
        "acknowledge Changes that came again",
        "acknowledge Changes that has not come",
        "acknowledge Message that has not come",
        "acknowledge without a connection",
        // The timer.
        "acknowledge Timer that has not come",
        "a device sends the number of the timer",
        "set_timer starts a time",
        "set_timer replaces a time",
        "set_timer ends a time",
        "set_timer finds no time to end",
        "the time is over",
        "the time is over without a connection",
        // Connections.
        "bind makes a connection",
        "bind replaces a connection",
        "bind ends a connection",
        "bind finds no connection",
        "a connection ends",
        "interrupt wakes a Thread",
        "interrupt sets bits",
        "interrupt ends a recv",
        "a device Page is mapped",
        "a range arrives with a message",
    ];
    all_seen(&tally, &errors, &events);
}

/// The same for connected devices and the numbers that they get.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM, so Miri finds nothing")]
fn the_sequences_with_an_iommu_reach_every_case() {
    let tally = count_on_the_model(&CONNECT, 400, 80);
    mostly_succeed(&tally, 1, &["connect_device", "message_of"]);
    let mut errors = vec![
        ("connect_device", Error::InvalidDevice),
        ("message_of", Error::NotConnected),
        ("message_of", Error::InvalidInterrupt),
    ];
    for call in ["connect_device", "message_of"] {
        errors.extend(
            [
                Error::InvalidSlot,
                Error::EmptySlot,
                Error::WrongKind,
                Error::OutOfRange,
            ]
            .map(|error| (call, error)),
        );
    }
    let events = [
        "connect_device makes a connection",
        "connect_device replaces a DeviceSpace",
        "connect_device ends a connection",
        "connect_device finds no connection",
        "message_of gives a number",
        "message_of gives a number again",
        "message_of takes a number away",
        "a device loses its DeviceSpace",
        "a device loses a number",
        "a Page is mapped for a device",
    ];
    all_seen(&tally, &errors, &events);
}

/// Every planted mistake is found, so the comparison and the sequences are
/// strong enough to see such a mistake in the core.
#[test]
#[cfg_attr(miri, ignore = "it touches no RAM, so Miri finds nothing")]
fn the_sequences_find_planted_bugs() {
    for bug in Bug::ALL {
        let scene = match bug.milestone() {
            2 => &SMALL,
            3 | 11 => &LARGE,
            4 | 7 => &TALK,
            12 => &CONNECT,
            _ => &DRIVE,
        };
        let rng = TestRng::deterministic_rng(RngAlgorithm::ChaCha);
        let mut runner = TestRunner::new_with_rng(config(1), rng);
        let ops = ops(80, scene);
        let found = (1..=150).find(|_| {
            let ops = ops.new_tree(&mut runner).unwrap().current();
            attempt(&ops, scene, Subject::Model(Manner::Buggy(bug))).is_err()
        });
        println!("{bug:?}: found by sequence {found:?}");
        assert!(found.is_some(), "no sequence noticed {bug:?}");
    }
}

/// Fails when the variable that skips the core is set, so that such a run never
/// passes as a whole.
#[test]
fn the_core_is_tested_and_not_only_the_model() {
    assert!(std::env::var_os(MODEL_ONLY).is_none());
}
