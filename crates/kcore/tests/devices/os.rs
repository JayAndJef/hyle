//! The harness: the first program makes calls, the paper IOMMU hears what the kernel tells it,
//! and after every single step all devices try everything.

use std::collections::{BTreeMap, BTreeSet};

use crate::fault::Fault;
use crate::machine::{ADDRESS, X86};
use crate::model::{Model, Target};
use crate::numbers::*;
use crate::paper::{Outcome, Paper, Sent};
use crate::pretend::Pretend;
use crate::real::Real;

/// More steps than any call of these tests needs.
const PLENTY: u32 = 100_000;

/// The places that try to reach something, besides those with an area.
pub const TRIED_PLACES: [u16; 6] = [24, 25, 32, 0x0100, 0xffff, Scene::CONTROLLER];

/// The Pages at which they try it. For each level, two of them differ only there. The others
/// are at the ends of what a DeviceSpace accepts.
pub const TRIED_PAGES: [u64; 14] = [
    0,
    0x1000,
    0x1000_0000,
    0x1000_1000,
    0x1020_0000,
    0x5000_0000,
    0x7f_ffff_f000,
    MESSAGE_START - 0x1000,
    MESSAGE_START,
    MESSAGE_LAST + 1,
    DEVICE_END,
    DEVICE_END + 0x1000_0000,
    1 << 47 | 0x1000_0000,
    1 << 48 | 0x1000_0000,
];

/// Pages where something can be mapped.
pub const GOOD_PAGES: [u64; 9] = [
    0,
    0x1000,
    0x1000_0000,
    0x1000_1000,
    0x1020_0000,
    0x5000_0000,
    0x7f_ffff_f000,
    MESSAGE_START - 0x1000,
    MESSAGE_LAST + 1,
];

/// Values that a device tries to send, besides those that it has been told.
const TRIED_VALUES: [u64; 14] = [
    0, 1, 2, 46, 47, 48, 63, 64, 127, 128, 192, 0x100, 0x120, 0x7ff,
];

/// Where the tables for areas are.
const AREA_TABLES: u64 = 0xa_0000_0000;

/// What a test runs against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Core,
    Pretend,
}

/// A device, an address, and what it reaches there before and after a call.
type Try = (u16, u64, Option<Target>, Option<Target>);

/// A kernel, an IOMMU, and what the specification says about both.
pub struct Os {
    kernel: Box<dyn Kernel>,
    paper: Paper,
    pub model: Model,
    fault: Option<Fault>,
    has_iommu: bool,
    places: Vec<u16>,
    pages: Vec<u64>,
    /// The address and value that `message_of` has returned for each number.
    told: BTreeMap<u64, (u64, u64)>,
    /// What the last message call has returned.
    pub last_message: (u64, u64),
    log: Vec<String>,
}

impl Os {
    pub fn boot(scene: &Scene, subject: Subject, fault: Option<Fault>) -> Self {
        let kernel: Box<dyn Kernel> = match subject {
            Subject::Core => Box::new(Real::new(scene)),
            Subject::Pretend => Box::new(Pretend::new(scene)),
        };
        let tables = (0..64).map(|connection| kernel.message_table(connection));
        let mut paper = Paper::new(kernel.blocked_entry(), tables.collect());
        let mut places = TRIED_PLACES.to_vec();
        let mut pages = TRIED_PAGES.to_vec();
        for (set, area) in (0..).zip(scene.area_sets()) {
            boot_area(&*kernel, &mut paper, set, area);
        }
        for (place, start, count) in &scene.areas {
            let set = scene.area_set((*place, *start, *count));
            paper.boot_device(*place, kernel.area_device(area_table_at(set, 4), set));
            places.push(*place);
            pages.extend([start - 0x1000, *start, start + 0x1000 * count]);
        }
        let mut os = Self {
            kernel,
            paper,
            model: Model::new(scene),
            fault,
            has_iommu: scene.has_iommu,
            places,
            pages,
            told: BTreeMap::new(),
            last_message: (0, 0),
            log: Vec::new(),
        };
        let model = os.model.clone();
        let tries = os.tries(&model);
        os.look(&model, &tries, None, true).unwrap();
        os
    }

    // Calls.

    /// The first program makes a call. Everything is compared with the model, before and after
    /// each step of the IOMMU. Returns the error, or 0.
    #[track_caller]
    pub fn call(&mut self, number: u64, arguments: &[u64]) -> u64 {
        self.call_with(number, arguments, PLENTY)
    }

    /// The same, but each run of the call may take only this many steps.
    #[track_caller]
    pub fn call_with(&mut self, number: u64, arguments: &[u64], steps: u32) -> u64 {
        match self.try_to_call(number, arguments, steps) {
            Ok(error) => error,
            Err(problem) => panic!("{problem}\n\n{}", self.explain()),
        }
    }

    /// The same, but returns what is wrong.
    pub fn try_to_call(
        &mut self,
        number: u64,
        arguments: &[u64],
        steps: u32,
    ) -> Result<u64, String> {
        self.log.push(format!("{} {arguments:x?}", name_of(number)));
        let before = self.model.clone();
        let expected = self.model.call(number, arguments).err().unwrap_or(0);
        // "The device can be blocked for a moment meanwhile."
        let place = arguments
            .get(1)
            .and_then(|place| u16::try_from(*place).ok());
        let replaced = place.filter(|_| number == CONNECT_DEVICE);
        for _ in 0..10_000 {
            let answer = self.kernel.call(number, arguments, steps);
            let Some(answer) = answer else {
                self.finish_round(&before, replaced, false)?;
                continue;
            };
            self.log.push(format!("    {answer:x?}"));
            if answer.error != expected {
                return Err(format!(
                    "the error is {}, and should be {expected}",
                    answer.error
                ));
            }
            if number == MESSAGE_OF && expected == 0 {
                self.last_message = answer.message;
                if self.has_iommu {
                    self.told.insert(arguments[1], answer.message);
                } else if answer.message != (X86.message_address, vector_of(arguments[1])) {
                    return Err("without an IOMMU, a message must name its vector".into());
                }
            }
            self.finish_round(&before, replaced, true)?;
            self.look_at_entries()?;
            return Ok(answer.error);
        }
        Err("the call never ends".into())
    }

    /// The kernel empties all dying objects.
    #[track_caller]
    pub fn sweep(&mut self) {
        if let Err(problem) = self.try_to_sweep() {
            panic!("{problem}\n\n{}", self.explain());
        }
    }

    pub fn try_to_sweep(&mut self) -> Result<(), String> {
        self.log.push("sweep".into());
        let before = self.model.clone();
        self.model.sweep();
        for _ in 0..10_000 {
            let is_done = self.kernel.sweep();
            self.finish_round(&before, None, is_done)?;
            if is_done {
                return Ok(());
            }
        }
        Err("the dying objects never end".into())
    }

    /// Makes a call that must succeed.
    #[track_caller]
    pub fn does(&mut self, number: u64, arguments: &[u64]) {
        let error = self.call(number, arguments);
        assert_eq!(error, 0, "{} {arguments:x?}", name_of(number));
    }

    /// Makes one object of a type with a fixed size, in an Untyped or in [`POOL`].
    #[track_caller]
    pub fn makes(&mut self, kind: u64, slot: u64) {
        self.does(RETYPE, &[POOL, kind, 0, 1, slot]);
    }

    /// Maps PageTables from these slots on, until none is missing. Returns how many.
    #[track_caller]
    pub fn maps_tables(&mut self, space: u64, address: u64, first: u64) -> u64 {
        for used in 0..3 {
            self.makes(PAGE_TABLE, first + used);
            if self.call(MAP_TABLE, &[first + used, space, address]) != 0 {
                return used;
            }
        }
        3
    }

    // The IOMMU.

    /// The kernel tells the IOMMU what has changed, step by step.
    fn finish_round(
        &mut self,
        before: &Model,
        replaced: Option<u16>,
        is_done: bool,
    ) -> Result<(), String> {
        let steps = self.kernel.round();
        if !self.has_iommu {
            return match steps[..] {
                [] => Ok(()),
                _ => Err("there is no IOMMU that could carry out a step".into()),
            };
        }
        let steps = match self.fault {
            Some(fault) => fault.change(steps),
            None => steps,
        };
        let tries = self.tries(before);
        self.look(before, &tries, replaced, false)?;
        for step in steps {
            self.log.push(format!("    {step:x?}"));
            self.paper.step(&step);
            if let Some(problem) = self.paper.problem() {
                return Err(problem.into());
            }
            self.look(before, &tries, replaced, false)?;
        }
        if is_done {
            self.look(before, &tries, replaced, true)
        } else {
            self.look_for_one_answer(&tries)
        }
    }

    /// Each capability that is mapped has an entry with the address of its object, whoever
    /// reads it.
    fn look_at_entries(&self) -> Result<(), String> {
        for (spot, target) in self.model.mappings() {
            let word = self.kernel.word(spot.table + 8 * spot.index);
            if word.map(|word| word & ADDRESS) != Some(target) {
                return Err(format!("{word:x?} should lead to {target:#x}: {spot:x?}"));
            }
        }
        Ok(())
    }

    /// Returns everything that the devices try, with what the model says about it.
    fn tries(&self, before: &Model) -> Vec<Try> {
        let addresses = |place: &u16| {
            let place = *place;
            // Somewhere in the Page.
            let offset = 8 * u64::from(place % 512);
            self.pages.iter().map(move |page| (place, page + offset))
        };
        { self.places.iter().flat_map(addresses) }
            .map(|(place, address)| {
                let then = before.target(place, address);
                (place, address, then, self.model.target(place, address))
            })
            .collect()
    }

    /// All devices try everything. Each result must be right before the call or after it, and
    /// if the call is over, only what is right after it.
    fn look(
        &mut self,
        before: &Model,
        tries: &[Try],
        replaced: Option<u16>,
        is_over: bool,
    ) -> Result<(), String> {
        // Miri looks at the memory that the core uses, and is too slow for the rest.
        if !self.has_iommu || cfg!(miri) {
            return Ok(());
        }
        for (place, address, then, now) in tries {
            let blocked = if replaced == Some(*place) { None } else { *now };
            let allowed = if is_over {
                [*now; 3]
            } else {
                [*now, *then, blocked]
            };
            self.look_at(*place, *address, &allowed)?;
        }
        for place in self.places.clone() {
            self.look_at_messages(before, replaced, place, is_over)?;
        }
        if is_over {
            self.look_at_begun()?;
        }
        Ok(())
    }

    fn look_at(
        &mut self,
        place: u16,
        address: u64,
        allowed: &[Option<Target>],
    ) -> Result<(), String> {
        for is_write in [false, true] {
            for outcome in self.access(place, address, is_write) {
                let is_right = |target: &Option<Target>| match target {
                    Some(target) if target.can_write || !is_write => {
                        outcome == Outcome::Reaches(target.at)
                    }
                    _ => outcome == Outcome::Blocked,
                };
                if !allowed.iter().any(is_right) {
                    let verb = if is_write { "writes to" } else { "reads" };
                    return Err(format!(
                        "device {place:#x} {verb} {address:#x}: {outcome:x?}, but only this is allowed: {allowed:x?}"
                    ));
                }
            }
        }
        Ok(())
    }

    /// After a part of a long call, the page does not say what is done already. But the IOMMU
    /// must have understood it: each access has one result.
    fn look_for_one_answer(&mut self, tries: &[Try]) -> Result<(), String> {
        for (place, address, ..) in tries {
            let outcomes = self.access(*place, *address, false);
            if outcomes.len() != 1 {
                return Err(format!(
                    "device {place:#x} reads {address:#x}: any of {outcomes:x?}"
                ));
            }
        }
        Ok(())
    }

    /// "Nothing that it has begun with it is still on its way to RAM."
    fn look_at_begun(&mut self) -> Result<(), String> {
        for access in self.paper.begun() {
            let target = self.model.target(access.place, access.address);
            let is_right = target.is_some_and(|target| {
                target.at == access.reaches && (target.can_write || !access.is_write)
            });
            if !is_right {
                return Err(format!("this can still be on its way: {access:x?}"));
            }
        }
        Ok(())
    }

    fn look_at_messages(
        &mut self,
        before: &Model,
        replaced: Option<u16>,
        place: u16,
        is_over: bool,
    ) -> Result<(), String> {
        let ram = Self::ram(&*self.kernel, self.fault);
        // Those that it has been told.
        for (number, (address, value)) in &self.told {
            let now = self.model.owner(*number) == Some(place);
            let then = before.owner(*number) == Some(place);
            let sent = self.paper.message(&ram, place, *address, *value);
            let works = Sent::Interrupt {
                vector: vector_of(*number),
                processor: PROCESSOR,
            };
            let may_work = now || (then && !is_over);
            let may_fail = !now || (!is_over && (!then || replaced == Some(place)));
            let is_right = |sent: &Sent| match sent {
                Sent::Blocked => may_fail,
                sent => may_work && *sent == works,
            };
            if !sent.iter().all(is_right) {
                return Err(format!(
                    "device {place:#x} sends number {number}: {sent:x?}. Now it owns it: {now}, before: {then}"
                ));
            }
        }
        // Whatever it sends, only its own numbers may arrive.
        let owned = |sent: &Sent| match sent {
            Sent::Blocked => true,
            Sent::Interrupt { vector, processor } => {
                let number = vector.wrapping_sub(vector_of(0));
                let is_owner = |model: &Model| model.owner(number) == Some(place);
                *processor == PROCESSOR && (is_owner(&self.model) || !is_over && is_owner(before))
            }
            // The page names one exception, the interrupt that calls the firmware.
            Sent::Firmware | Sent::BlockedInSilence | Sent::Unchecked | Sent::Broken(_) => false,
        };
        for value in TRIED_VALUES {
            // Bit 2 names a group of processors instead of one.
            for address in [MESSAGE_START, X86.message_address, MESSAGE_START | 0b100] {
                let sent = self.paper.message(&ram, place, address, value);
                if !sent.iter().all(owned) {
                    return Err(format!(
                        "device {place:#x} writes {value:#x} to {address:#x}: {sent:x?}"
                    ));
                }
            }
        }
        // INIT, NMI, and one for an old interrupt controller.
        for value in [0x300, 0x400, 0x500, 0x600, 0x700] {
            let sent = self.paper.message(&ram, place, MESSAGE_START, value);
            if sent != BTreeSet::from([Sent::Blocked]) {
                return Err(format!("device {place:#x} sends {value:#x}: {sent:x?}"));
            }
        }
        Ok(())
    }

    fn ram(kernel: &dyn Kernel, fault: Option<Fault>) -> impl Fn(u64) -> Option<u64> {
        move |at| {
            let word = kernel.word(at)?;
            Some(fault.map_or(word, |fault| fault.read(word)))
        }
    }

    /// Returns all that can come of an access now.
    pub fn access(&mut self, place: u16, address: u64, is_write: bool) -> BTreeSet<Outcome> {
        let ram = Self::ram(&*self.kernel, self.fault);
        self.paper.access(&ram, place, address, is_write)
    }

    /// Returns all that can come of a message now.
    pub fn message(&mut self, place: u16, (address, value): (u64, u64)) -> BTreeSet<Sent> {
        let ram = Self::ram(&*self.kernel, self.fault);
        self.paper.message(&ram, place, address, value)
    }

    // What a test states by hand.

    /// Checks that a device reaches a Page, or one byte in it, and whether it can write there.
    #[track_caller]
    pub fn reaches(&mut self, place: u16, address: u64, at: u64, can_write: bool) {
        let reached = BTreeSet::from([Outcome::Reaches(at)]);
        assert_eq!(self.access(place, address, false), reached);
        let blocked = BTreeSet::from([Outcome::Blocked]);
        let expected = if can_write { reached } else { blocked };
        assert_eq!(self.access(place, address, true), expected);
    }

    /// Checks that a device reaches nothing at an address, and that this is reported.
    #[track_caller]
    pub fn is_blocked(&mut self, place: u16, address: u64) {
        let blocked = BTreeSet::from([Outcome::Blocked]);
        assert_eq!(self.access(place, address, false), blocked);
        assert_eq!(self.access(place, address, true), blocked);
    }

    /// Checks whether a device can send a number, with what `message_of` returned last for it.
    #[track_caller]
    pub fn can_send(&mut self, place: u16, number: u64, can_send: bool) {
        let expected = if can_send {
            Sent::Interrupt {
                vector: vector_of(number),
                processor: PROCESSOR,
            }
        } else {
            Sent::Blocked
        };
        let sent = self.message(place, self.told[&number]);
        assert_eq!(sent, BTreeSet::from([expected]));
    }

    /// Returns the last calls and steps.
    fn explain(&self) -> String {
        self.log[self.log.len().saturating_sub(80)..].join("\n")
    }
}

/// Returns where a set of areas has its table of a level.
fn area_table_at(set: u8, level: u64) -> u64 {
    AREA_TABLES + 0x1_0000 * u64::from(set) + 0x1000 * level
}

/// Builds the tables for an area as boot would: each address leads to itself.
fn boot_area(kernel: &dyn Kernel, paper: &mut Paper, set: u8, (start, count): (u64, u64)) {
    let table = |level: u64| area_table_at(set, level);
    for page in (start..start + 4096 * count).step_by(4096) {
        let entry = |level: u64| 8 * (page >> (12 + 9 * (level - 1)) & 511);
        for level in [4, 3, 2] {
            let below = kernel.area_table(table(level - 1), level - 1);
            paper.boot_ram(table(level) + entry(level), below);
        }
        paper.boot_ram(table(1) + entry(1), kernel.area_page(page));
    }
    // Entries that are empty.
    for word in 0..512 * 4 {
        paper.boot_ram_if_new(table(1) + 8 * word);
    }
}

fn name_of(number: u64) -> String {
    match number {
        RETYPE => "retype",
        COPY => "copy",
        MOVE => "move",
        DELETE => "delete",
        REVOKE => "revoke",
        MAP_PAGE => "map_page",
        MAP_TABLE => "map_table",
        UNMAP => "unmap",
        NARROW => "narrow",
        MESSAGE_OF => "message_of",
        CONNECT_DEVICE => "connect_device",
        _ => return format!("call {number}"),
    }
    .into()
}

/// Runs a test on the stand-in, which shows that the test and the model read the pages in the
/// same way, and then on the core. Miri runs only the core.
pub fn check_on(scene: &Scene, test: impl Fn(&mut Os)) {
    if !cfg!(miri) {
        test(&mut Os::boot(scene, Subject::Pretend, None));
    }
    test(&mut Os::boot(scene, Subject::Core, None));
}

/// The same, on a computer with an IOMMU.
pub fn check(test: impl Fn(&mut Os)) {
    check_on(&Scene::with_iommu(), test);
}
