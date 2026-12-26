//! The harness: it makes every call on a kernel and on the model, and compares
//! the two after each one.

pub mod device;
pub mod kernel;
pub mod machine;
pub mod mem;
pub mod model;
pub mod wires;

use std::collections::BTreeMap;

use abi::Error;
use kcore::addr::PhysAddr;
use kcore::cap::{ObjectType, Rights};
use kcore::iommu::{IommuFormat, MAX_PIECES, MAX_REFUSED};
use kcore::machine::{Machine, REGISTERS, RegisterFormat};
use kcore::ops::{Count, Progress};

use device::Work;
use kernel::{Kernel, Manner, Pretend, Real};
use machine::{BootSpace, ODD, X86};
use mem::Ram;
use model::{
    Capability, Contents, Entry, Found, Held, Kind, Model, Order, PAGE, Picture, Place, SLOT, Step,
    Thread, Told, Tree, Vectors, children_in,
};

/// Where RAM starts. It is not 0, so mixing up a physical address and an offset
/// in the buffer shows.
pub const RAM: u64 = 0x4a_0000;

/// Where the root of the derivation tree is.
pub const ROOT: u64 = RAM;

/// A budget that no call in these tests uses up in one run.
pub const PLENTY: u32 = 100_000;

/// Set this variable to test the model alone, without the core. The test
/// `the_core_is_tested_and_not_only_the_model` then fails, so that nobody takes
/// such a run for a real one.
pub const MODEL_ONLY: &str = "KCORE_TEST_MODEL_ONLY";

/// An Untyped that exists from the start.
#[derive(Clone, Copy, Debug)]
pub struct BootUntyped {
    /// Its slot in the first table.
    pub slot: u64,
    pub start: u64,
    pub bits: u8,
    pub device: bool,
}

/// What exists when a test starts.
#[derive(Clone, Copy)]
pub struct Layout {
    /// The formats that the core is told.
    pub machine: &'static Machine,
    /// The size of RAM in blocks of 4 KiB.
    pub blocks: usize,
    /// The address and size of the first table.
    pub table: u64,
    pub table_bits: u8,
    /// In the order in which they are added.
    pub untypeds: &'static [BootUntyped],
    /// The slot and the address of the first program's Thread. It is Stopped and
    /// its slots are empty.
    pub thread: Option<(u64, u64)>,
    /// The address space of the first program.
    pub space: Option<BootSpace>,
    /// What a program needs for devices.
    pub devices: Option<BootDevices>,
}

/// Where boot puts what is about interrupts and ports.
#[derive(Clone, Copy, Debug)]
pub struct BootDevices {
    /// The kernel's table for connections, 16 KiB at a multiple of that.
    pub table: u64,
    /// The slots for all interrupts, for all ports and for the places of all devices.
    pub interrupts: u64,
    pub ports: u64,
    pub places: u64,
}

/// What a test runs against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Core,
    Model(Manner),
}

/// The stand-ins that must pass every test.
pub const MODELS: [Subject; 2] = [
    Subject::Model(Manner::Plain),
    Subject::Model(Manner::Cautious),
];

/// A long call, with the slots named as a program names them.
#[derive(Clone, Copy, Debug)]
pub enum Call {
    Retype {
        source: Place,
        kind: u64,
        size: u64,
        count: u64,
        target: Place,
    },
    Revoke {
        slot: Place,
    },
}

/// A short call of M3, or something that the kernel does on every entry. `S` is a
/// [`Place`] when a test names a slot, and an address once it is found.
#[derive(Clone, Copy, Debug)]
pub enum Deed<S> {
    MapPage {
        page: S,
        space: S,
        address: u64,
        access: Rights,
        /// Bit 3 of `access`.
        combine: bool,
    },
    MapTable {
        table: S,
        space: S,
        address: u64,
    },
    Unmap {
        slot: S,
    },
    Attach {
        thread: S,
        index: u64,
        source: S,
    },
    SetRegisters {
        thread: S,
        entry: u64,
        stack: u64,
        argument: u64,
    },
    SetPriority {
        thread: S,
        priority: u64,
    },
    BootStart {
        thread: S,
        priority: u64,
    },
    Start {
        thread: S,
    },
    Stop {
        thread: S,
    },
    /// `yield_now`.
    Yield,
    /// The current Thread has used this much time.
    Charge(u64),
    /// `save_registers`.
    Save([u64; REGISTERS]),
}

impl<S: Copy> Deed<S> {
    /// Replaces each slot by what `find` makes of it, in the order in which the
    /// specification lists the arguments.
    pub fn with<T, E>(&self, mut find: impl FnMut(S) -> Result<T, E>) -> Result<Deed<T>, E> {
        Ok(match *self {
            Self::MapPage {
                page,
                space,
                address,
                access,
                combine,
            } => Deed::MapPage {
                page: find(page)?,
                space: find(space)?,
                address,
                access,
                combine,
            },
            Self::MapTable {
                table,
                space,
                address,
            } => Deed::MapTable {
                table: find(table)?,
                space: find(space)?,
                address,
            },
            Self::Unmap { slot } => Deed::Unmap { slot: find(slot)? },
            Self::Attach {
                thread,
                index,
                source,
            } => Deed::Attach {
                thread: find(thread)?,
                index,
                source: find(source)?,
            },
            Self::SetRegisters {
                thread,
                entry,
                stack,
                argument,
            } => Deed::SetRegisters {
                thread: find(thread)?,
                entry,
                stack,
                argument,
            },
            Self::SetPriority { thread, priority } => Deed::SetPriority {
                thread: find(thread)?,
                priority,
            },
            Self::BootStart { thread, priority } => Deed::BootStart {
                thread: find(thread)?,
                priority,
            },
            Self::Start { thread } => Deed::Start {
                thread: find(thread)?,
            },
            Self::Stop { thread } => Deed::Stop {
                thread: find(thread)?,
            },
            Self::Yield => Deed::Yield,
            Self::Charge(used) => Deed::Charge(used),
            Self::Save(registers) => Deed::Save(registers),
        })
    }

    /// Returns the name for the tally.
    fn name(&self) -> &'static str {
        match self {
            Self::MapPage { .. } => "map_page",
            Self::MapTable { .. } => "map_table",
            Self::Unmap { .. } => "unmap",
            Self::Attach { .. } => "attach",
            Self::SetRegisters { .. } => "set_registers",
            Self::SetPriority { .. } => "set_priority",
            Self::BootStart { .. } => "boot_start",
            Self::Start { .. } => "start",
            Self::Stop { .. } => "stop",
            Self::Yield => "yield",
            Self::Charge(_) => "charge",
            Self::Save(_) => "save_registers",
        }
    }
}

/// What a program puts into its registers to pass a message or a signal.
///
/// Slots are named as a program names them: `table << 32 | index`, or 0 for none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// The number of the call.
    pub number: u64,
    /// The slot of the Endpoint or Notification, or of the Reply for `reply`.
    pub first: u64,
    pub label: u64,
    pub words: [u64; 4],
    /// The slot of a capability to send.
    pub capability: u64,
    /// The slot for a capability that arrives.
    pub target: u64,
    /// The slot of the Reply for `recv` and `reply_recv`.
    pub reply: u64,
    /// The slot of the Notification for `recv` and `reply_recv`. The other calls find
    /// rubbish in its register.
    pub notification: u64,
}

pub const SEND: u64 = 15;
pub const CALL: u64 = 16;
pub const RECV: u64 = 17;
pub const REPLY: u64 = 18;
pub const REPLY_RECV: u64 = 19;
pub const SIGNAL: u64 = 20;
pub const WAIT: u64 = 21;
pub const NARROW: u64 = 22;
pub const BIND: u64 = 23;
pub const ACKNOWLEDGE: u64 = 24;
pub const MESSAGE_OF: u64 = 25;
pub const PORT_IN: u64 = 26;
pub const PORT_OUT: u64 = 27;
pub const SET_TIMER: u64 = 28;
pub const CONNECT_DEVICE: u64 = 32;

/// One of the calls 22 to 28, or 32, which are about devices and never wait. Slots are
/// named as a program names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Demand {
    pub number: u64,
    /// The arguments. Those that the call does not have are ignored.
    pub arguments: [u64; 4],
}

impl Demand {
    /// Returns all registers. The others hold rubbish that differs in each.
    fn registers(&self, format: &RegisterFormat) -> [u64; REGISTERS] {
        let mut registers = Request::new(self.number, 0).registers(format);
        // On x86-64 these are shared with parts of a message, which come first there.
        for place in [
            format.label,
            format.capability,
            format.target,
            format.reply,
            format.arrived,
        ] {
            registers[place] = 0xbad0_0000_0000_0000 | self.number;
        }
        for (place, argument) in format.arguments.into_iter().zip(self.arguments) {
            registers[place] = argument;
        }
        registers[format.number] = self.number;
        registers
    }

    /// Returns the name for the tally.
    fn name(&self) -> &'static str {
        match self.number {
            NARROW => "narrow",
            BIND => "bind",
            ACKNOWLEDGE => "acknowledge",
            MESSAGE_OF => "message_of",
            CONNECT_DEVICE => "connect_device",
            PORT_IN => "port_in",
            PORT_OUT => "port_out",
            SET_TIMER => "set_timer",
            other => panic!("{other} is no call about devices"),
        }
    }
}

impl Request {
    /// A call without anything but its first argument.
    pub fn new(number: u64, first: u64) -> Self {
        Self {
            number,
            first,
            ..Self::default()
        }
    }

    /// Returns all registers. Those that the call does not use hold rubbish that is
    /// different in each of them, so a test sees when one changes.
    pub fn registers(&self, format: &RegisterFormat) -> [u64; REGISTERS] {
        let mut registers = [0; REGISTERS];
        for (value, index) in registers.iter_mut().zip(1..) {
            *value = 0xbad0_0000_0000_0000 | index << 32 | self.number << 8 | self.first;
        }
        for (place, word) in format.words.into_iter().zip(self.words) {
            registers[place] = word;
        }
        registers[format.label] = self.label;
        registers[format.capability] = self.capability;
        registers[format.target] = self.target;
        registers[format.reply] = self.reply;
        if matches!(self.number, RECV | REPLY_RECV) {
            registers[format.arrived] = self.notification;
        }
        registers[format.arguments[0]] = self.first;
        registers[format.number] = self.number;
        registers
    }

    /// Returns the name for the tally.
    fn name(&self) -> &'static str {
        match self.number {
            SEND => "send",
            CALL => "call",
            RECV => "recv",
            REPLY => "reply",
            REPLY_RECV => "reply_recv",
            SIGNAL => "signal",
            WAIT => "wait",
            other => panic!("{other} is no call that passes messages"),
        }
    }
}

/// The outcome of a call whose Thread waits, for the tally.
#[derive(Debug)]
struct Waits;

/// How closely the harness watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Watch {
    /// Compare the whole state with the model after every call.
    Closely,
    /// Make the calls and nothing else, so that a test checks only what it
    /// states itself. This is for Miri, where one comparison of all slots takes
    /// about a second, and which looks for undefined behaviour in the core.
    Loosely,
}

/// A kernel and the model beside it.
pub struct Os {
    /// What it was booted with.
    pub layout: &'static Layout,
    kernel: Box<dyn Kernel>,
    /// Not kept up to date when watching loosely.
    model: Model,
    watch: Watch,
    /// The state of the kernel after the last call, when watching closely.
    seen: Picture,
    /// Every call so far, for the message of a failure.
    log: Vec<String>,
    /// How often each result came up.
    pub tally: BTreeMap<String, u32>,
    /// What the last program to run found in its vector registers, and the mark that it
    /// left there. Every run leaves another one.
    pub found: Option<Vectors>,
    pub mark: u64,
}

impl Os {
    /// Boots with the given layout.
    pub fn boot(layout: &'static Layout, subject: Subject, watch: Watch) -> Self {
        let mut kernel: Box<dyn Kernel> = match subject {
            Subject::Core => Box::new(Real::new(RAM, layout.blocks, ROOT, *layout.machine)),
            Subject::Model(manner) => Box::new(Pretend::new(ROOT, layout.machine, manner)),
        };
        let mut model = Model::new(ROOT, layout.machine);
        let slot = kernel.boot_table(layout.table, layout.table_bits);
        assert_eq!(slot, model.boot_table(layout.table, layout.table_bits));
        let mut os = Self {
            layout,
            kernel,
            model,
            watch,
            seen: Picture::default(),
            log: Vec::new(),
            tally: BTreeMap::new(),
            found: None,
            mark: 0xdead_0000_0000_0000,
        };
        os.look();
        os.compare();
        for new in layout.untypeds {
            let target = layout.table + new.slot * SLOT;
            os.kernel
                .boot_untyped(target, new.start, new.bits, new.device);
            if os.closely() {
                os.model
                    .boot_untyped(target, new.start, new.bits, new.device);
                os.look();
                os.compare();
            }
        }
        if let Some((slot, object)) = layout.thread {
            let target = layout.table + slot * SLOT;
            os.kernel.boot_thread(target, object);
            if os.closely() {
                os.model.boot_thread(target, object);
            }
        }
        if let Some(space) = &layout.space {
            let target = layout.table + space.slot * SLOT;
            os.kernel.boot_space(target, space);
            if os.closely() {
                os.model.boot_space(target, space);
            }
        }
        if let Some(devices) = layout.devices {
            let [interrupts, ports, places] = [devices.interrupts, devices.ports, devices.places]
                .map(|slot| layout.table + slot * SLOT);
            // The design: "`insert_at_boot` puts objects before the first range." So the
            // table comes last here, although a kernel would make it first.
            os.kernel.boot_ranges(interrupts, ports, places);
            os.kernel.boot_interrupts(devices.table);
            if os.closely() {
                os.model.boot_ranges(interrupts, ports, places);
                os.model.boot_interrupts(devices.table);
            }
        }
        // The design does not say what the flag is after boot. The kernel asks for
        // it before the first program runs.
        os.kernel.take_flush();
        os.look();
        os.compare();
        os
    }

    /// Returns the model, to choose the next call from.
    pub fn model(&self) -> &Model {
        &self.model
    }

    /// Reports whether the harness compares with the model. A test asks this where the
    /// specification leaves open what happens, and the model does one of the two.
    pub fn is_compared(&self) -> bool {
        self.closely()
    }

    /// Reports whether to compare with the model.
    fn closely(&self) -> bool {
        self.watch == Watch::Closely
    }

    /// Records the state of the kernel, for the next comparison.
    fn look(&mut self) {
        if self.closely() {
            self.seen = self.kernel.picture();
            self.kernel.mark_entries_as_used();
        }
    }

    // Short calls.

    /// Finds a slot. If `place` goes through a slot that is gone, the caller has
    /// lost its table and the core cannot be asked.
    pub fn find(&mut self, place: Place) -> Result<u64, Error> {
        if !self.closely() {
            return self.kernel.find(place);
        }
        let expected = self.model.find(place);
        if self.model.is_live_slot(place.via()) {
            let actual = self.kernel.find(place);
            self.same(&format!("finding {place:x?}"), &actual, &expected);
        }
        expected
    }

    pub fn copy(
        &mut self,
        source: Place,
        target: Place,
        rights: Rights,
        badge: u64,
    ) -> Result<(), Error> {
        self.log(format!(
            "copy({source:x?}, {target:x?}, {rights:?}, {badge})"
        ));
        let found = self.find(source).and_then(|s| Ok((s, self.find(target)?)));
        let result = found.and_then(|(source, target)| {
            let actual = self.kernel.copy(source, target, rights, badge);
            self.look();
            if self.closely() {
                let expected = self.model.copy(source, target, rights, badge);
                self.same("copy", &actual, &expected);
            }
            actual
        });
        self.settle("copy", &result);
        result
    }

    pub fn move_cap(&mut self, source: Place, target: Place) -> Result<(), Error> {
        self.log(format!("move({source:x?}, {target:x?})"));
        let found = self.find(source).and_then(|s| Ok((s, self.find(target)?)));
        let result = found.and_then(|(source, target)| {
            let actual = self.kernel.move_cap(source, target);
            self.look();
            if self.closely() {
                let expected = self.model.move_cap(source, target);
                self.same("move", &actual, &expected);
            }
            actual
        });
        self.settle("move", &result);
        result
    }

    pub fn delete(&mut self, slot: Place) -> Result<(), Error> {
        self.log(format!("delete({slot:x?})"));
        let result = self.find(slot).map(|slot| {
            self.kernel.delete(slot);
            self.look();
            if self.closely() {
                self.model.delete(slot);
            }
        });
        self.settle("delete", &result);
        result
    }

    /// Makes a short call of M3.
    pub fn act(&mut self, deed: &Deed<Place>) -> Result<(), Error> {
        self.log(format!("{deed:x?}"));
        let numbers = Model::numbers(deed);
        let found = deed.with(|slot| self.find(slot));
        let result = match (numbers, found) {
            // Wrong numbers come before slots that are not found.
            (Err(error), Err(_)) | (Ok(()), Err(error)) => Err(error),
            (_, Ok(found)) => {
                let actual = self.kernel.act(&found);
                self.look();
                if self.closely() {
                    let expected = self.model.act(&found);
                    self.same(deed.name(), &actual, &expected);
                }
                actual
            }
        };
        self.settle(deed.name(), &result);
        result
    }

    /// Makes a call of M4 as the current Thread, through its registers and `handle`.
    /// Returns the result, or `None` if the Thread waits now.
    pub fn ask(&mut self, request: &Request) -> Option<Result<(), Error>> {
        self.log(format!("{:x?} asks {request:x?}", self.kernel.current()));
        let caller = self.kernel.current();
        let format = &self.layout.machine.registers;
        let registers = request.registers(format);
        let work = self.kernel.enter(&registers);
        self.same("the work for the kernel", &work, &None);
        self.look();
        if self.closely() {
            self.model.act(&Deed::Save(registers)).unwrap();
            self.model.handle();
        }
        let result = self.kernel.current().filter(|now| Some(*now) == caller);
        let result = result.map(|caller| {
            let number = self.kernel.thread(caller).registers[format.number];
            Error::from_number(number).map_or(Ok(()), Err)
        });
        match &result {
            Some(result) => self.settle(request.name(), result),
            None => self.settle(request.name(), &Ok(Waits)),
        }
        result
    }

    /// Makes a call of M5 as the current Thread, through its registers and `handle`.
    /// Returns the result and what is left to do for the `kernel` crate.
    pub fn demand(&mut self, demand: &Demand) -> (Result<(), Error>, Option<Work>) {
        if matches!(demand.number, CONNECT_DEVICE | MESSAGE_OF) {
            // "The kernel must do all of it before the next call". Only these two notice it.
            self.take_flush();
        }
        let caller = self.kernel.current();
        self.log(format!("{caller:x?} demands {demand:x?}"));
        let caller = caller.unwrap_or_else(|| self.fail("nobody can make this call"));
        let format = &self.layout.machine.registers;
        let registers = demand.registers(format);
        let work = self.kernel.enter(&registers);
        self.look();
        if self.closely() {
            self.model.act(&Deed::Save(registers)).unwrap();
            let expected = self.model.handle();
            self.same("the work for the kernel", &work, &expected);
        }
        if self.kernel.current() != Some(caller) {
            self.fail("the caller does not run any more");
        }
        let number = self.kernel.thread(caller).registers[format.number];
        let result = Error::from_number(number).map_or(Ok(()), Err);
        if result.is_err() && work.is_some() {
            self.fail("a call that failed left work");
        }
        self.settle(demand.name(), &result);
        (result, work)
    }

    /// An interrupt comes. Returns whether its line must be masked.
    pub fn interrupt(&mut self, number: u64) -> bool {
        self.log(format!("interrupt {number}"));
        let is_masked = self.kernel.interrupt(number);
        self.look();
        if self.closely() {
            let expected = self.model.interrupt(number);
            self.same("whether to mask the line", &is_masked, &expected);
        }
        self.settle("interrupt", &Ok(is_masked));
        is_masked
    }

    /// Hands over what the kernel has read from a port for the current Thread.
    pub fn set_port_value(&mut self, value: u32) {
        self.log(format!("set_port_value({value:#x})"));
        self.kernel.set_port_value(value);
        self.look();
        if self.closely() {
            self.model.set_port_value(value);
        }
        self.settle("set_port_value", &Ok(()));
    }

    /// Reports whether any interrupt is connected.
    pub fn has_connection(&self) -> bool {
        self.kernel.has_connection()
    }

    /// The current Thread causes a fault. Returns whether anybody is told.
    pub fn fault(&mut self, words: [u64; 4]) -> bool {
        self.log(format!("{:x?} faults: {words:x?}", self.kernel.current()));
        let told = self.kernel.fault(words);
        self.look();
        if self.closely() {
            let expected = self.model.fault(words);
            self.same("whether anybody is told", &told, &expected);
        }
        self.settle("fault", &Ok(told));
        told
    }

    /// Lets the kernel choose who runs now, and lets that program use its vector
    /// registers.
    pub fn schedule(&mut self) -> Option<u64> {
        self.log("schedule()".to_owned());
        let actual = self.kernel.schedule();
        self.mark += 1;
        self.found = self.kernel.use_vectors(self.mark);
        self.look();
        if self.closely() {
            let before = self.model.current();
            let expected = self.model.schedule();
            self.same("schedule", &actual, &expected);
            let expected_vectors = self.model.use_vectors(self.mark);
            self.same("the vector registers", &self.found, &expected_vectors);
            if let Some(Vectors { is_large, contents }) = self.found {
                let size = if is_large { "large" } else { "small" };
                let what = match contents {
                    Contents::First => "its first vector registers",
                    _ => "its own vector registers",
                };
                self.count(format!("a {size} Thread finds {what}"));
            }
            if before.is_some() && before != expected {
                self.count("a Thread was displaced".to_owned());
            }
            if self.seen.queues.values().any(|queue| queue.len() > 1) {
                self.count("two Threads wait in one queue".to_owned());
            }
            if actual.is_some() && self.seen.top.is_none() {
                self.count("the current Thread lost its address space".to_owned());
            }
        }
        if matches!(self.found, Some(found) if found.contents == Contents::Rubbish) {
            self.fail("the vector registers belong to nobody");
        }
        self.settle("schedule", &Ok(actual.is_some()));
        actual
    }

    /// Asks whether old translations must go, as the kernel does before it returns
    /// to a program. Then the processor has forgotten them.
    ///
    /// The design says when the flag is set: "whenever it clears an entry, or
    /// finishes an AddressSpace". So this also fails if it is set without need.
    pub fn take_flush(&mut self) -> bool {
        self.log("take_flush()".to_owned());
        let actual = self.kernel.take_flush();
        self.look();
        if self.closely() {
            let expected = self.model.take_flush();
            self.same("take_flush", &actual, &expected);
            let expected = self.model.told().clone();
            self.same("what the IOMMUs know", &self.kernel.told(), &expected);
        }
        self.settle("take_flush", &Ok(actual));
        actual
    }

    /// Returns what the IOMMUs were told until the last [`Os::take_flush`].
    pub fn told(&self) -> Told {
        self.kernel.told()
    }

    // Long calls.

    /// Runs a long call once, with a budget of `steps`, and compares.
    pub fn run(&mut self, call: &Call, steps: u32) -> Result<Progress, Error> {
        self.log(format!("{call:x?} with {steps} steps"));
        let name = match call {
            Call::Retype { .. } => "retype",
            Call::Revoke { .. } => "revoke",
        };
        let result = self
            .look_up(call)
            .and_then(|found| self.run_found(&found, steps));
        self.settle(name, &result);
        result
    }

    /// Repeats a long call until it ends, as the kernel would: it makes the
    /// processor forget old translations and looks up all slots again before each
    /// run.
    pub fn finish(&mut self, call: &Call, steps: u32) -> Result<(), Error> {
        for _ in 0..100_000 {
            if self.run(call, steps)? == Progress::Done {
                return Ok(());
            }
            self.take_flush();
        }
        self.fail("the call never ends")
    }

    /// Runs `sweep` once.
    pub fn sweep(&mut self, steps: u32) -> Progress {
        self.log(format!("sweep with {steps} steps"));
        let result = self.run_found(&Found::Sweep, steps);
        self.settle("sweep", &result);
        result.unwrap()
    }

    /// Finds the slots of a long call. The numbers are decoded first.
    fn look_up(&mut self, call: &Call) -> Result<Found, Error> {
        match *call {
            Call::Revoke { slot } => Ok(Found::Revoke {
                slot: self.find(slot)?,
            }),
            Call::Retype {
                source,
                kind,
                size,
                count,
                target,
            } => {
                let numbers = (kind, size);
                let expected = Model::decode(kind, size, count);
                let actual = ObjectType::new(kind, size)
                    .and_then(|decoded| Count::new(count).map(|_| decoded.size().bits()));
                self.same("decoding", &actual, &expected.map(|(_, bits)| bits));
                let (kind, bits) = expected?;
                let source = self.find(source)?;
                let (table, first) = (target.via(), target.index());
                assert_eq!(target.container(), Kind::CapTable, "retype fills tables");
                let target = if self.closely() {
                    let expected = self.model.find_run(table, first, count);
                    if self.model.is_live_slot(table) {
                        let actual = self.kernel.find_run(table, first, count);
                        self.same("finding the targets", &actual, &expected.map(drop));
                    }
                    expected?
                } else {
                    self.kernel.find_run(table, first, count)?;
                    self.kernel.find(target)?
                };
                let order = Order {
                    numbers,
                    kind,
                    bits,
                    count,
                    table,
                    first,
                    target,
                };
                Ok(Found::Retype { source, order })
            }
        }
    }

    /// Runs a call whose slots are found, and lets the model catch up.
    fn run_found(&mut self, call: &Found, steps: u32) -> Result<Progress, Error> {
        let (result, left) = self.kernel.run(call, steps);
        if !self.closely() {
            return result;
        }
        self.look();
        if left > steps {
            self.fail("the budget grew");
        }
        match result {
            Err(error) => self.follow_error(call, error, steps - left),
            Ok(Progress::Done) => self.follow_done(call, steps - left, left),
            Ok(Progress::Unfinished) => self.follow_unfinished(call, steps - left, left),
        }
        let next = self.model.next_container(&Found::Sweep);
        self.same("the next dying object", &self.kernel.oldest_dying(), &next);
        result
    }

    /// Follows a run that failed. A retype fails without doing anything in that
    /// run, except that it may finish an Endpoint first. A revoke can delete its own
    /// capability first.
    fn follow_error(&mut self, call: &Found, error: Error, spent: u32) {
        let mut cost = 0;
        loop {
            match self.step(call) {
                Step::Failed(expected) => {
                    return self.same("the error", &error, &expected);
                }
                Step::Emptied | Step::Finished | Step::Cancelled | Step::Dissolved
                    if matches!(call, Found::Revoke { .. }) && cost < spent =>
                {
                    self.pay(&mut cost, spent, true);
                }
                // See `follow_done`.
                Step::Cancelled | Step::Dissolved if cost < spent => {
                    self.pay(&mut cost, spent, true);
                }
                other => self.fail(&format!("got {error:?}, but the next step is {other:?}")),
            }
        }
    }

    /// Follows a run that finished the call. A retype that is done did no other
    /// work in that run. Only `sweep` works on after finishing a container.
    fn follow_done(&mut self, call: &Found, spent: u32, left: u32) {
        let mut cost = 0;
        loop {
            match (self.step(call), call) {
                (Step::Done, Found::Retype { .. }) if spent > 0 => {
                    self.fail("making objects must cost no steps");
                }
                (Step::Done, _) if cost == spent => return,
                (Step::Done, _) => {
                    self.fail(&format!("the run took {spent} steps for work of {cost}"));
                }
                // The kernel never clears device memory, so this is no work.
                (Step::Reset { device: true, .. }, _) => {}
                // The design does not say whether a run ends when it has finished an
                // Endpoint. It held no slots, so nothing the run needs can be gone.
                (Step::Emptied | Step::Cancelled | Step::Dissolved, Found::Revoke { .. })
                | (
                    Step::Emptied | Step::Finished | Step::Cancelled | Step::Dissolved,
                    Found::Sweep,
                ) if cost < spent => {
                    self.pay(&mut cost, spent, left == 0);
                }
                (other, _) => self.fail(&format!("got Done, but the next step is {other:?}")),
            }
        }
    }

    /// Follows a run that stopped halfway.
    ///
    /// The model takes as many steps as the kernel did, and then the states must
    /// agree. One detail is taken from the kernel and only checked for sense: `used`
    /// during a reset, because a step may clear fewer than 4,096 bytes.
    fn follow_unfinished(&mut self, call: &Found, spent: u32, left: u32) {
        let mut cost = 0;
        let mut finished = false;
        let mut dissolved = false;
        loop {
            // A run ends early only when it finished a container, and `sweep`
            // does not even then. After an Endpoint or Notification, it may go on.
            let ends = left == 0 || ((finished || dissolved) && *call != Found::Sweep);
            if ends && spent > 0 && cost == spent && self.model.picture() == self.seen {
                return;
            }
            if finished && *call != Found::Sweep {
                self.fail("the run went on after it finished a container");
            }
            if cost == spent && spent > 0 {
                self.fail(&format!("{spent} steps do not lead to this state"));
            }
            let pending = self.model.needs_flush();
            match self.step(call) {
                Step::Emptied | Step::Cancelled => self.pay(&mut cost, spent, left == 0),
                Step::Dissolved => {
                    self.pay(&mut cost, spent, left == 0);
                    dissolved = true;
                }
                Step::Finished => {
                    self.pay(&mut cost, spent, left == 0);
                    finished = true;
                }
                // Before `take_flush`, no run clears RAM, whatever its budget.
                Step::Waits if self.model.picture() == self.seen => return,
                Step::Reset {
                    source,
                    before,
                    device,
                } => {
                    let cap = self.seen.slots.get(&source).and_then(|held| held.cap());
                    let used = cap.map_or(before, |cap| cap.used);
                    let sensible = if device {
                        // Whether this waits for `take_flush` is left open.
                        used == 0 || (pending && used == before)
                    } else {
                        used < before
                            && before - used <= PAGE * u64::from(spent)
                            && (left == 0 || used == 0)
                    };
                    if !sensible {
                        self.fail(&format!(
                            "{spent} steps lowered `used` from {before:#x} to {used:#x}"
                        ));
                    }
                    return self.model.set_used(source, used);
                }
                other => self.fail(&format!("got Unfinished, but the next step is {other:?}")),
            }
        }
    }

    /// Adds what the last step of the model costs. A step that finished a table uses
    /// up 32 more steps, "or what is left".
    fn pay(&self, cost: &mut u32, spent: u32, used_up: bool) {
        *cost += 1;
        if self.model.emptied().is_some() {
            *cost += 32;
            if used_up {
                *cost = (*cost).min(spent);
            }
        }
        if *cost > spent {
            self.fail(&format!("{spent} steps cannot do this, which costs {cost}"));
        }
    }

    /// Lets the model take a step.
    fn step(&mut self, call: &Found) -> Step {
        let step = self.model.step(call);
        let call = match call {
            Found::Retype { .. } => "retype",
            Found::Revoke { .. } => "revoke",
            Found::Sweep => "sweep",
        };
        let did = match step {
            Step::Emptied => "emptied a slot",
            Step::Finished => "finished a container",
            Step::Cancelled => "ended a wait",
            Step::Dissolved => "finished an Endpoint or Notification",
            Step::Reset { .. } => "reset",
            Step::Waits => "waits for take_flush",
            Step::Done | Step::Failed(_) => return step,
        };
        self.count(format!("step of {call}: {did}"));
        if self.model.emptied().is_some_and(|entries| entries > 0)
            && matches!(step, Step::Emptied | Step::Finished)
        {
            self.count(format!("step of {call}: emptied a table"));
        }
        step
    }

    // Pages.

    pub fn read_page(&mut self, page: Place, offset: u64, bytes: &mut [u8]) -> Result<(), Error> {
        let slot = self.find(page)?;
        if !self.closely() {
            return self.kernel.read_page(slot, offset, bytes);
        }
        let mut expected = bytes.to_vec();
        let expected_result = self.model.read_page(slot, offset, &mut expected);
        let result = self.kernel.read_page(slot, offset, bytes);
        self.same("reading a Page", &result, &expected_result);
        if result.is_ok() && bytes != expected {
            self.fail(&format!("the Page in {slot:#x} has the wrong contents"));
        }
        result
    }

    pub fn write_page(&mut self, page: Place, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        self.log(format!(
            "write_page({page:x?}, {offset}, {} bytes)",
            bytes.len()
        ));
        let slot = self.find(page)?;
        let result = self.kernel.write_page(slot, offset, bytes);
        self.look();
        if self.closely() {
            let expected = self.model.write_page(slot, offset, bytes);
            self.same("writing a Page", &result, &expected);
        }
        self.settle("write", &result);
        result
    }

    /// Compares the contents of every Page in ordinary RAM.
    pub fn compare_pages(&mut self) {
        let pages: Vec<(u64, Capability)> = self
            .model
            .caps()
            .filter(|(_, cap)| cap.kind == Kind::Page && !cap.device)
            .filter(|(slot, _)| self.model.is_live_slot(*slot))
            .collect();
        for (slot, _) in pages {
            let (mut actual, mut expected) = ([0; 4096], [0; 4096]);
            self.model.read_page(slot, 0, &mut expected).unwrap();
            self.kernel.read_page(slot, 0, &mut actual).unwrap();
            if actual != expected {
                self.fail(&format!("the Page in {slot:#x} has the wrong contents"));
            }
        }
    }

    // Reading the state of the kernel, for the directed tests.

    /// Returns what the kernel has in the slot at `address`, which must belong to
    /// a live or dying container.
    pub fn held(&mut self, address: u64) -> Held {
        self.kernel.held(address)
    }

    /// Returns the capability that the kernel has in the slot at `address`.
    pub fn cap(&mut self, address: u64) -> Capability {
        self.held(address)
            .cap()
            .unwrap_or_else(|| panic!("{address:#x} holds no capability"))
    }

    /// Returns the children of a slot in the kernel's tree, in order.
    pub fn children(&mut self, address: u64) -> Vec<u64> {
        children_in(&self.kernel.tree(), address)
    }

    /// Returns the kernel's tree.
    pub fn tree(&mut self) -> Tree {
        self.kernel.tree()
    }

    /// Returns the headers of the kernel's dying objects, by address.
    pub fn dying(&mut self) -> Vec<u64> {
        let tree = self.kernel.tree();
        let dying = tree
            .iter()
            .filter(|(_, _, held)| matches!(held, Held::Dying { .. }));
        let mut headers: Vec<u64> = dying.map(|(_, header, _)| *header).collect();
        headers.sort_unstable();
        headers
    }

    /// Returns the header of the dying object that `sweep` takes next.
    pub fn oldest_dying(&self) -> Option<u64> {
        self.kernel.oldest_dying()
    }

    /// Returns an entry of a table, or `None` if it is empty.
    pub fn entry(&self, table: u64, index: u64) -> Option<Entry> {
        self.kernel.entry(table, index)
    }

    /// Returns the live Thread at an address.
    pub fn thread(&self, address: u64) -> Thread {
        self.kernel.thread(address)
    }

    /// Returns the Ready Threads with this priority, the next one first.
    pub fn queue(&mut self, priority: u64) -> Vec<u64> {
        self.kernel.queues().remove(&priority).unwrap_or_default()
    }

    /// Returns the Threads that wait at an Endpoint or Notification, the one that is
    /// served next first.
    pub fn waiting_at(&mut self, object: u64) -> Vec<u64> {
        self.kernel.waiting_at(object)
    }

    /// Returns the callers of the live Endpoint at this address, the one that came
    /// first first.
    pub fn callers_of(&mut self, endpoint: u64) -> Vec<u64> {
        self.kernel.callers_of(endpoint)
    }

    /// Returns the bits that are set in the Notification at this address.
    pub fn bits(&self, notification: u64) -> u64 {
        self.kernel.bits(notification)
    }

    /// Returns the Thread that the Reply at this address names.
    pub fn user_of(&self, reply: u64) -> Option<u64> {
        self.kernel.user_of(reply)
    }

    /// Returns the Thread that runs.
    pub fn current(&self) -> Option<u64> {
        self.kernel.current()
    }

    /// Returns the top table of the Thread that runs.
    pub fn top_table(&self) -> Option<u64> {
        self.kernel.top_table()
    }

    /// Checks the invariants of the kernel.
    pub fn check_all(&self) -> Result<(), String> {
        self.kernel.check()
    }

    /// Returns the RAM of the core, or `None` if this runs on the model.
    pub fn ram(&self) -> Option<&Ram> {
        self.kernel.ram()
    }

    /// Returns the whole state of the kernel.
    pub fn picture(&mut self) -> Picture {
        self.kernel.picture()
    }

    // Comparing.

    /// Ends a call: compares the states and checks the invariants.
    fn settle<T: std::fmt::Debug>(&mut self, name: &str, result: &Result<T, Error>) {
        let outcome = match result {
            Ok(value) => format!("{name}: {value:?}"),
            Err(error) => format!("{name}: {error:?}"),
        };
        self.log(format!("    {outcome}"));
        self.count(outcome);
        for event in self.model.take_events() {
            self.log(format!("    ({event})"));
            self.count(event);
        }
        self.compare();
    }

    /// Compares the last picture with the model and checks the invariants.
    fn compare(&mut self) {
        if !self.closely() {
            return;
        }
        if self.seen != self.model.picture() {
            self.fail("the states differ");
        }
        let connected = self.kernel.has_connection();
        self.same("has_connection", &connected, &self.model.has_connection());
        if let Err(broken) = self.kernel.check() {
            self.fail(&broken);
        }
    }

    fn same<T: PartialEq + std::fmt::Debug>(&self, what: &str, actual: &T, expected: &T) {
        if actual != expected {
            self.fail(&format!(
                "{what}: got {actual:x?}, but the specification says {expected:x?}"
            ));
        }
    }

    /// Notes that something came up, for the tally.
    pub fn count(&mut self, what: String) {
        *self.tally.entry(what).or_insert(0) += 1;
    }

    fn log(&mut self, line: String) {
        self.log.push(line);
    }

    /// Stops the test, with everything needed to understand the failure.
    fn fail(&self, problem: &str) -> ! {
        let expected = self.model.picture();
        let slots: Vec<String> = expected
            .slots
            .iter()
            .filter(|(slot, held)| self.seen.slots.get(slot) != Some(held))
            .map(|(slot, held)| {
                let actual = self.seen.slots.get(slot);
                format!("\n  {slot:#x}: got {actual:?}, expected {held:?}")
            })
            .collect();
        let tables: Vec<String> = expected
            .tables
            .iter()
            .filter(|(table, entries)| self.seen.tables.get(table) != Some(entries))
            .map(|(table, _)| format!("\n  table {table:#x}"))
            .collect();
        panic!(
            "{problem}\n\ncalls:\n{}\n\ngot:\n{}\n\nexpected:\n{expected}\n\nwhat differs:{}{}",
            self.log.join("\n"),
            self.seen,
            slots.concat(),
            tables.concat(),
        )
    }
}

// The layout and the names for the directed tests.

/// Where the first table is. Its slots 1 to 127 are the program's own.
pub const TABLE: u64 = 0x4a_4000;

/// An 8 KiB Untyped at 0x4a2000, as in the examples of the specification.
pub const SMALL: u64 = 90;

/// A 32 KiB Untyped at 0x4a8000.
pub const LARGE: u64 = 91;

/// A 16 KiB Untyped of device memory, outside of RAM.
pub const DEVICE: u64 = 92;

/// The largest possible Untyped, 128 TiB of device memory.
pub const HUGE: u64 = 93;

/// The start of each of them.
pub const SMALL_START: u64 = 0x4a_2000;
pub const LARGE_START: u64 = 0x4a_8000;
pub const DEVICE_START: u64 = 0xfee0_0000;
pub const HUGE_START: u64 = 1 << 47;

/// What the directed tests start with. The Untypeds are not added in address
/// order, so that the tree has to sort them.
const LAYOUT: Layout = Layout {
    machine: &X86,
    blocks: 16,
    table: TABLE,
    table_bits: 13,
    untypeds: &[
        BootUntyped {
            slot: DEVICE,
            start: DEVICE_START,
            bits: 14,
            device: true,
        },
        BootUntyped {
            slot: SMALL,
            start: SMALL_START,
            bits: 13,
            device: false,
        },
        BootUntyped {
            slot: HUGE,
            start: HUGE_START,
            bits: 47,
            device: true,
        },
        BootUntyped {
            slot: LARGE,
            start: LARGE_START,
            bits: 15,
            device: false,
        },
    ],
    thread: None,
    space: None,
    devices: None,
};

/// The first program's Thread, in slot 2.
pub const THREAD: u64 = 2;
pub const THREAD_START: u64 = 0x4a_0800;

/// Its AddressSpace, in slot 3.
pub const SPACE: u64 = 3;

/// The tables of that AddressSpace, from level 4 down to level 1.
pub const BOOT_TABLES: [u64; 4] = [0x4b_0000, 0x4b_2000, 0x4b_4000, 0x4b_6000];

/// A 128 KiB Untyped at 0x4c0000: enough for 16 tables.
pub const ROOMY: u64 = 94;
pub const ROOMY_START: u64 = 0x4c_0000;

/// What the tests of threads and address spaces start with: as `LAYOUT`, but with
/// a first program, more RAM, and a format of tables that no processor has.
const SPACES: Layout = Layout {
    machine: &ODD,
    blocks: 64,
    table: TABLE,
    table_bits: 13,
    untypeds: &[
        BootUntyped {
            slot: ROOMY,
            start: ROOMY_START,
            bits: 17,
            device: false,
        },
        BootUntyped {
            slot: SMALL,
            start: SMALL_START,
            bits: 13,
            device: false,
        },
        BootUntyped {
            slot: DEVICE,
            start: DEVICE_START,
            bits: 14,
            device: true,
        },
        BootUntyped {
            slot: LARGE,
            start: LARGE_START,
            bits: 15,
            device: false,
        },
    ],
    thread: Some((THREAD, THREAD_START)),
    space: Some(BootSpace {
        slot: SPACE,
        tables: BOOT_TABLES,
        pages: &[
            // Code, which can be read and executed, and data.
            (0x1000, 0x4b_8000, 2),
            (0x2000, 0x4b_9000, 1),
        ],
    }),
    devices: None,
};

/// The same with the formats of x86-64.
const SPACES_X86: Layout = Layout {
    machine: &X86,
    ..SPACES
};

/// Where the kernel's table for connected devices is: 256 KiB after the start of RAM.
pub const LINKS: u64 = RAM + 0x4_0000;

/// Places that nobody can connect: one of an IOMMU, and one of an interrupt controller.
pub const REFUSED: [u16; 2] = [0x02, 0xa0];

/// What the core knows about IOMMUs.
const IOMMU: IommuFormat = IommuFormat {
    table: PhysAddr::new(LINKS),
    refused: {
        let mut refused = [None; MAX_REFUSED];
        refused[0] = Some(REFUSED[0]);
        refused[9] = Some(REFUSED[1]);
        refused
    },
    ram: [None; MAX_PIECES],
    kind: kcore::iommu::Kind::Amd,
};

/// As [`ODD`] and [`X86`], on a computer whose IOMMUs the kernel uses.
pub const ODD_WITH_IOMMU: Machine = Machine {
    iommu: Some(IOMMU),
    ..ODD
};
pub const X86_WITH_IOMMU: Machine = Machine {
    iommu: Some(IOMMU),
    ..X86
};

/// As `SPACES`, on such a computer.
const SPACES_WITH_IOMMU: Layout = Layout {
    machine: &ODD_WITH_IOMMU,
    blocks: 66,
    ..SPACES
};

/// Where the kernel's table for connections is.
pub const CONNECTIONS: u64 = 0x4b_c000;

/// All interrupts in slot 4 and all ports in slot 5, as `abi.md` says.
pub const INTERRUPTS: u64 = 4;
pub const PORTS: u64 = 5;

/// The places of all devices, in slot 7.
pub const PLACES: u64 = 7;

const BOOT_DEVICES: BootDevices = BootDevices {
    table: CONNECTIONS,
    interrupts: INTERRUPTS,
    ports: PORTS,
    places: PLACES,
};

/// As `SPACES`, for a test that needs interrupts and ports. The last 32 KiB of RAM
/// belong to nobody.
const DEVICES: Layout = Layout {
    blocks: 72,
    devices: Some(BOOT_DEVICES),
    ..SPACES
};

/// The same with the formats of x86-64.
const DEVICES_X86: Layout = Layout {
    machine: &X86,
    ..DEVICES
};

/// As `DEVICES_X86`, on a computer whose IOMMUs the kernel uses.
const DEVICES_WITH_IOMMU: Layout = Layout {
    machine: &X86_WITH_IOMMU,
    ..DEVICES
};

/// Runs a directed test against the model, then against the core.
///
/// The runs on the model show that the test and the model read the specification
/// the same way: the test states results by hand, and the model computes them. All
/// are also watched loosely, because that is how Miri runs the tests.
pub fn check(test: impl Fn(&mut Os)) {
    check_in(&LAYOUT, test);
}

/// As [`check`], for a test that needs Threads or address spaces.
pub fn check_spaces(test: impl Fn(&mut Os)) {
    check_in(&SPACES, test);
}

/// As [`check_spaces`], on a computer whose IOMMUs the kernel uses.
pub fn check_with_iommu(test: impl Fn(&mut Os)) {
    check_in(&SPACES_WITH_IOMMU, test);
}

/// As [`check_spaces`], for a test that passes messages. It runs once with each
/// format, because on x86-64 the parts of a message share registers with the
/// arguments, and in the made-up one they do not.
pub fn check_messages(test: impl Fn(&mut Os)) {
    check_in(&SPACES, &test);
    if !cfg!(miri) {
        check_in(&SPACES_X86, &test);
    }
}

/// As [`check_messages`], for a test that needs interrupts and ports.
pub fn check_devices(test: impl Fn(&mut Os)) {
    check_in(&DEVICES, &test);
    if !cfg!(miri) {
        check_devices_x86(test);
    }
}

/// As [`check_devices`], only with the registers of x86-64.
pub fn check_devices_x86(test: impl Fn(&mut Os)) {
    check_in(&DEVICES_X86, test);
}

/// As [`check_devices_x86`], on a computer whose IOMMUs the kernel uses.
pub fn check_devices_with_iommu(test: impl Fn(&mut Os)) {
    check_in(&DEVICES_WITH_IOMMU, test);
}

/// As [`on_core`], for a test that needs interrupts and ports.
pub fn on_core_with_devices(test: impl Fn(&mut Os)) {
    if std::env::var_os(MODEL_ONLY).is_none() {
        test(&mut Os::boot(&DEVICES, Subject::Core, Watch::Loosely));
    }
}

/// Runs a test only on the core, and does not compare anything. This is for tests
/// that break the RAM of the core on purpose.
pub fn on_core(test: impl Fn(&mut Os)) {
    if std::env::var_os(MODEL_ONLY).is_none() {
        test(&mut Os::boot(&SPACES, Subject::Core, Watch::Loosely));
    }
}

fn check_in(layout: &'static Layout, test: impl Fn(&mut Os)) {
    let model_only = std::env::var_os(MODEL_ONLY).is_some();
    let subjects: &[Subject] = match (cfg!(miri), model_only) {
        (true, false) => &[Subject::Core],
        (_, true) => &MODELS,
        (false, false) => &[MODELS[0], MODELS[1], Subject::Core],
    };
    for subject in subjects {
        if !cfg!(miri) {
            let mut os = Os::boot(layout, *subject, Watch::Closely);
            test(&mut os);
            os.compare_pages();
        }
        test(&mut Os::boot(layout, *subject, Watch::Loosely));
    }
}

/// Shortens the list of cases in a test for Miri, which is several hundred times
/// slower.
pub fn some<T>(cases: impl IntoIterator<Item = T>) -> impl Iterator<Item = T> {
    let most = if cfg!(miri) { 2 } else { usize::MAX };
    cases.into_iter().take(most)
}

/// Returns the address of the program's own slot `index`.
pub fn at(index: u64) -> u64 {
    TABLE + index * SLOT
}

/// Names the program's own slot `index`: `0:index` in the specification.
pub fn own(index: u64) -> Place {
    Place::Table { via: at(1), index }
}

/// Names slot `index` of the table in the program's slot `table`: `table:index`
/// in the specification.
pub fn inside(table: u64, index: u64) -> Place {
    Place::Table {
        via: at(table),
        index,
    }
}

/// Names slot `index` of the Thread in the program's slot `thread`.
pub fn of_thread(thread: u64, index: u64) -> Place {
    Place::Thread {
        via: at(thread),
        index,
    }
}

/// A retype call with the arguments in the order of the specification.
pub fn retype(source: Place, kind: Kind, size: u64, count: u64, target: Place) -> Call {
    Call::Retype {
        source,
        kind: kind.number(),
        size,
        count,
        target,
    }
}

/// A revoke call.
pub fn revoke(slot: Place) -> Call {
    Call::Revoke { slot }
}

impl Os {
    /// Runs `retype` to its end.
    pub fn retype(
        &mut self,
        source: Place,
        kind: Kind,
        size: u64,
        count: u64,
        target: Place,
    ) -> Result<(), Error> {
        self.finish(&retype(source, kind, size, count, target), PLENTY)
    }

    /// Runs `revoke` to its end.
    pub fn revoke(&mut self, slot: Place) -> Result<(), Error> {
        self.finish(&revoke(slot), PLENTY)
    }

    /// Reports whether the program's own slot `index` is empty.
    pub fn is_empty(&mut self, index: u64) -> bool {
        self.held(at(index)) == Held::Empty
    }
}

/// The short calls of M3. Each number is a slot of the program's own table.
impl Os {
    pub fn map_page(
        &mut self,
        page: u64,
        space: u64,
        address: u64,
        access: Rights,
    ) -> Result<(), Error> {
        self.act(&Deed::MapPage {
            page: own(page),
            space: own(space),
            address,
            access,
            combine: false,
        })
    }

    /// `map_page` with the bit for Combine.
    pub fn map_combining(
        &mut self,
        page: u64,
        space: u64,
        address: u64,
        access: Rights,
    ) -> Result<(), Error> {
        self.act(&Deed::MapPage {
            page: own(page),
            space: own(space),
            address,
            access,
            combine: true,
        })
    }

    pub fn map_table(&mut self, table: u64, space: u64, address: u64) -> Result<(), Error> {
        self.act(&Deed::MapTable {
            table: own(table),
            space: own(space),
            address,
        })
    }

    pub fn unmap(&mut self, slot: u64) -> Result<(), Error> {
        self.act(&Deed::Unmap { slot: own(slot) })
    }

    pub fn attach(&mut self, thread: u64, index: u64, source: u64) -> Result<(), Error> {
        self.act(&Deed::Attach {
            thread: own(thread),
            index,
            source: own(source),
        })
    }

    pub fn set_registers(
        &mut self,
        thread: u64,
        entry: u64,
        stack: u64,
        argument: u64,
    ) -> Result<(), Error> {
        self.act(&Deed::SetRegisters {
            thread: own(thread),
            entry,
            stack,
            argument,
        })
    }

    pub fn set_priority(&mut self, thread: u64, priority: u64) -> Result<(), Error> {
        self.act(&Deed::SetPriority {
            thread: own(thread),
            priority,
        })
    }

    pub fn boot_start(&mut self, thread: u64, priority: u64) -> Result<(), Error> {
        self.act(&Deed::BootStart {
            thread: own(thread),
            priority,
        })
    }

    pub fn start(&mut self, thread: u64) -> Result<(), Error> {
        self.act(&Deed::Start {
            thread: own(thread),
        })
    }

    pub fn stop(&mut self, thread: u64) -> Result<(), Error> {
        self.act(&Deed::Stop {
            thread: own(thread),
        })
    }

    pub fn yield_now(&mut self) {
        assert_eq!(self.act(&Deed::Yield), Ok(()));
    }

    /// Ends the current Thread's run with a fault that nobody is told about.
    pub fn fault_untold(&mut self) {
        assert!(!self.fault([14, 0x5000, 4, 0x1000]), "somebody was told");
    }

    pub fn charge(&mut self, used: u64) {
        assert_eq!(self.act(&Deed::Charge(used)), Ok(()));
    }

    pub fn save_registers(&mut self, registers: [u64; REGISTERS]) {
        assert_eq!(self.act(&Deed::Save(registers)), Ok(()));
    }
}
