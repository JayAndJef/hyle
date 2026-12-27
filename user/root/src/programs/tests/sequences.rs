//! Random sequences of requests, faults, ends and steps from many programs. After each one,
//! the process server must have done what the model allows, and no more.
//!
//! Endings take several steps, and all other things happen in between: requests of programs
//! that are still to be stopped, new endings, and requests of others. After each of them,
//! every program that waits for nothing also asks how much memory it has.

use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

use proptest::prelude::*;
use protocol::memory::{ARCHIVE_START, Access, CHOICE_START, PAGE_SIZE, STACK_START};
use protocol::programs::{DEVICE_COST, Permission, Request};
use protocol::{Badge, Message, Name, TypedRequest};

use super::model::{Model, Rest};
use super::subject::{Arrived, Computer, Subject};
use super::{EXIT, LISTEN, World, allow, begin, computer, connect, connect_later, create};
use super::{
    allow_inspect, device_is_off, give_device_at, give_share, library, number, offer, set_name,
};
use super::{stop, unwatch, wait, watch};
use protocol::programs::ObjectKind;

/// One step: what happens, and random numbers that choose the details.
#[derive(Clone, Debug)]
pub(super) struct Step {
    what: What,
    who: u8,
    dice: [u8; 4],
}

#[derive(Clone, Copy, Debug)]
enum What {
    /// `create`, up to three times `allow`, and `begin`. Every fourth program is marked.
    Spawn,
    /// `create` alone, with random arguments.
    Create,
    Allow,
    Begin,
    Fill,
    Stop,
    Exit,
    Wait,
    WaitAny,
    Make,
    MakeMany,
    Offer,
    Connect,
    ConnectLater,
    /// A program further down offers a service, and somebody connects to it and watches it.
    /// By chance alone, this is rare.
    Meet,
    Listen,
    TakeBack,
    Watch,
    Unwatch,
    NextGone,
    GivePorts,
    /// Up to five times `give_more_ports`, mostly after `give_ports`.
    GiveMorePorts,
    /// One to six times `give_interrupt` for one program.
    GiveInterrupts,
    /// A new program with device memory, a name, and mostly `inspect`.
    Driver,
    /// `give_memory`, once or ten times.
    GiveMemory,
    /// `map_device`, once or for up to 70 Pages in as many pieces.
    MapDevice,
    /// `unmap` for a part of a device range.
    UnmapDevice,
    /// `give_device`, once or twice.
    GiveDevice,
    /// `interrupt_message` for an interrupt of the driver, or for another one.
    InterruptMessage,
    /// `device_pages`, for a program with the permission. Sometimes it also tries to copy them.
    DevicePages,
    /// `device_pages` and `unmap`, up to 70 times.
    ManyDevicePages,
    /// `unmap` for a part of a range of RAM for a device.
    UnmapDevicePages,
    /// `stop` for a program with RAM for a device. Half of them create another one first, and
    /// sometimes `init` says after each step that the device is off.
    StopDriver,
    /// Up to 17 programs that may have RAM for a device, and end at once.
    ManyDrivers,
    /// `device_is_off`, once or twice.
    DeviceIsOff,
    /// Twice `set_name`, and `name_of`.
    SetName,
    AllowInspect,
    /// `mark_untrusted`, once or twice, and `is_untrusted`. Half of the programs are new.
    MarkUntrusted,
    /// `give_share`, up to three times for one program or for as many new ones.
    GiveShare,
    /// Some programs compute for a while, and then somebody asks for the time of all.
    Compute,
    /// `next_program`, `name_of`, `time_of`, `is_untrusted` and `memory`.
    Look,
    Creator,
    /// `may_connect`, mostly from a server for one of its clients, with up to four names.
    MayConnect,
    /// `screen`, `clock_rate`, `pci_area`, `power_off`, `boot_disk` and `kernel_text`.
    Hardware,
    Share,
    Map,
    Unmap,
    MapShared,
    Usage,
    /// Any label and words.
    Anything,
    PageFault,
    Crash,
    EndInit,
    /// One to four steps of the endings.
    Step,
    /// All steps that are left.
    Settle,
}

/// `memory` says how often a step is about memory.
pub(super) fn steps(
    length: std::ops::Range<usize>,
    memory: u32,
) -> impl Strategy<Value = Vec<Step>> {
    let about_memory = prop_oneof![
        4 => Just(What::Map),
        2 => Just(What::Unmap),
        5 => Just(What::Share),
        5 => Just(What::MapShared),
        3 => Just(What::Fill),
        6 => Just(What::PageFault),
        1 => Just(What::Usage),
        4 => Just(What::MapDevice),
        2 => Just(What::UnmapDevice),
        4 => Just(What::DevicePages),
        2 => Just(What::UnmapDevicePages),
    ];
    let what = prop_oneof![
        8 => Just(What::Spawn),
        4 => Just(What::Create),
        3 => Just(What::Allow),
        2 => Just(What::Begin),
        1 => Just(What::Fill),
        4 => Just(What::Stop),
        4 => Just(What::Exit),
        4 => Just(What::Wait),
        4 => Just(What::WaitAny),
        2 => Just(What::Make),
        1 => Just(What::MakeMany),
        8 => Just(What::Offer),
        8 => Just(What::Connect),
        5 => Just(What::ConnectLater),
        4 => Just(What::Meet),
        4 => Just(What::Listen),
        2 => Just(What::TakeBack),
        8 => Just(What::Watch),
        4 => Just(What::NextGone),
        4 => Just(What::Unwatch),
        2 => Just(What::GivePorts),
        2 => Just(What::GiveMorePorts),
        2 => Just(What::GiveInterrupts),
        2 => Just(What::Share),
        3 => Just(What::Anything),
        1 => Just(What::PageFault),
        2 => Just(What::Crash),
        5 => Just(What::Driver),
        4 => Just(What::GiveMemory),
        8 => Just(What::MapDevice),
        2 => Just(What::UnmapDevice),
        3 => Just(What::GiveDevice),
        3 => Just(What::InterruptMessage),
        8 => Just(What::DevicePages),
        1 => Just(What::ManyDevicePages),
        3 => Just(What::UnmapDevicePages),
        3 => Just(What::StopDriver),
        1 => Just(What::ManyDrivers),
        6 => Just(What::DeviceIsOff),
        2 => Just(What::SetName),
        2 => Just(What::AllowInspect),
        3 => Just(What::MarkUntrusted),
        3 => Just(What::GiveShare),
        2 => Just(What::Compute),
        6 => Just(What::Look),
        3 => Just(What::Creator),
        4 => Just(What::MayConnect),
        1 => Just(What::Hardware),
    ];
    let ending = prop_oneof![5 => Just(What::Step), 1 => Just(What::Settle)];
    let what = prop_oneof![
        240 - memory => what,
        60 => ending,
        memory => about_memory,
        1 => Just(What::EndInit),
    ];
    let step = (what, any::<u8>(), any::<[u8; 4]>());
    let step = step.prop_map(|(what, who, dice)| Step { what, who, dice });
    proptest::collection::vec(step, length)
}

/// Device memory that steps are about: the address, and how many Pages. Some of it lies in no
/// Untyped, or only a part.
const RANGES: [(u64, u64); 16] = [
    (0x8000_0000, 0x1_0000),
    (0x8000_0000, 0x1_0000),
    (0x8000_0000, 1000),
    (0x800f_f000, 2),
    (0xa_0000, 32),
    (0xb_f000, 2),
    (0xc_0000, 1),
    (0xc_0000, 4),
    (0xc_1000, 1),
    (0xc_2000, 2),
    // Two Untypeds, and in two pieces.
    (0xe_0000, 288),
    (0x10_0000, 1),
    ((1 << 47) - (1 << 30), 1 << 18),
    ((1 << 47) - 0x1000, 1),
    (0x9000_0000, 1),
    // Ordinary RAM.
    (0x100_0000, 4),
];

/// The process server and its model, side by side.
struct Run<'a> {
    world: World<'a>,
    model: Model,
    /// The ranges that there have been: the program, the address, and the bits of the access.
    ranges: Vec<(u64, u64, u64)>,
    /// The device ranges that there have been: the program, the address, the physical address,
    /// and how many Pages.
    devices: Vec<(u64, u64, u64, u64)>,
    /// The device memory that programs have got: the program, the address, and how many Pages.
    grants: Vec<(u64, u64, u64)>,
    /// The shares that there have been: the owner, the borrower, and the number.
    shares: Vec<(u64, u64, u64)>,
    /// How many programs ask after each message how much memory they have.
    asking: usize,
}

/// Picks one of these, if there is any.
fn one_of(from: &[u64], dice: u8) -> Option<u64> {
    from.get(usize::from(dice).checked_rem(from.len())?)
        .copied()
}

/// The names of real services that most steps are about.
const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];

/// Two names that had a meaning in an earlier version. Now they are like all others.
const OLD_NAMES: [&str; 2] = ["programs", "print"];

const PERMISSIONS: [Permission; 3] = [
    Permission::Connect,
    Permission::Offer,
    Permission::ConnectAndOffer,
];

/// An address in the first 48 Pages that the memory server gives out.
fn near(dice: u8) -> u64 {
    CHOICE_START + PAGE_SIZE * u64::from(dice % 48)
}

/// An access that `map` allows.
/// The device that an IOMMU cannot limit, if there is one.
const REFUSED: &[u16] = &[0x20];

/// Picks where a device is. There are only a few, so that two programs often want the same one.
fn device_of(dice: u8) -> u16 {
    [0, 0x18, 0x19, 0x20, 0x100, 0x7fff, 0x8000, 0xffff][usize::from(dice / 8 % 8)]
}

fn access(dice: u8) -> u64 {
    [3, 3, 1, 5][usize::from(dice % 4)]
}

impl<'a> Run<'a> {
    /// Starts `init`.
    fn new(subject: std::boxed::Box<dyn Subject + 'a>, computer: Computer) -> Self {
        let mut world = World::around(subject, computer);
        world.is_patient = false;
        world.boot();
        let model = Model::new(computer, &world.seen());
        Self {
            world,
            model,
            ranges: Vec::new(),
            devices: Vec::new(),
            grants: Vec::new(),
            shares: Vec::new(),
            asking: 12,
        }
    }

    /// Picks a program: mostly one that runs, and sometimes any number.
    fn any_program(&self, dice: u8) -> u64 {
        match one_of(&self.model.running(), dice) {
            Some(running) if dice < 224 => running,
            _ => u64::from(dice) % (self.model.next + 2),
        }
    }

    /// Picks a program that `who` can name in a request, and sometimes any other.
    /// With `has_begun`, mostly one in this state.
    fn child_of(&self, who: u64, dice: u8, has_begun: Option<bool>) -> u64 {
        let mut children = self.model.children(who);
        if let Some(has_begun) = has_begun
            && !dice.is_multiple_of(8)
        {
            children.retain(|child| {
                let child = &self.model.programs[child];
                child.rest == Rest::All && child.has_begun == has_begun
            });
        }
        match one_of(&children, dice / 2) {
            Some(child) if dice < 232 => child,
            _ => self.any_program(dice),
        }
    }

    fn name(&self, dice: u8) -> Name {
        let mut names = NAMES.into_iter().chain(OLD_NAMES);
        let text = match names.nth(usize::from(dice % 10)) {
            Some(text) => String::from(text),
            None => {
                let owner = self.any_program(dice / 10);
                let start = ["", "", "", "+", "0"][usize::from(dice / 10 % 5)];
                format!("{start}{owner}/x")
            }
        };
        Name::new(&text).unwrap()
    }

    /// Which programs of `who` have not begun.
    fn new_children(&self, who: u64) -> impl Iterator<Item = u64> {
        let children = self.model.children(who).into_iter();
        children.filter(|child| {
            let child = &self.model.programs[child];
            !child.has_begun && child.rest == Rest::All
        })
    }

    /// Picks the address of a range of `who`, or any near those.
    fn range_of(&self, who: u64, dice: u8, other: u8) -> u64 {
        let ranges = self.ranges.iter().filter(|(owner, ..)| *owner == who);
        let ranges: Vec<u64> = ranges.map(|(_, address, _)| *address).collect();
        let range = one_of(&ranges, dice / 4).filter(|_| !dice.is_multiple_of(4));
        range.unwrap_or_else(|| near(other))
    }

    /// Asks for `give_memory`, and notes it if it succeeds.
    fn give(&mut self, who: u64, child: u64, address: u64, pages: u64) {
        self.words(who, 0x2_0023, [child, address, pages, 0]);
        if self.result(who).is_some() {
            self.grants.push((child, address, pages));
        }
    }

    /// Picks a device range that somebody has made and that still runs.
    fn device_of(&self, dice: u8) -> Option<(u64, u64, u64, u64)> {
        let running = self.model.running();
        let good = self
            .devices
            .iter()
            .filter(|(who, ..)| running.contains(who));
        let good: Vec<_> = good.collect();
        let index = usize::from(dice).checked_rem(good.len())?;
        Some(*good[index])
    }

    /// Asks for `map_device`, for a program with a permission.
    fn map_device(&mut self, who: u64, dice: [u8; 4]) {
        let [first, second, third, fourth] = dice;
        let running = self.model.running();
        let good = self.grants.iter().filter(|(who, ..)| running.contains(who));
        let good: Vec<_> = good.copied().collect();
        let index = usize::from(first / 8).checked_rem(good.len());
        let (owner, start, all) = match index {
            Some(index) => good[index],
            None => {
                let (start, all) = RANGES[usize::from(second % 16)];
                (who, start, all)
            }
        };
        // Sometimes the permission is that of another program.
        let who = if first % 8 == 0 { who } else { owner };
        let kind = u64::from(third % 2) << 32;
        if fourth % 8 == 0 && all > 4096 {
            // One Page in each of these pieces, which lie next to each other.
            for piece in 0..70 - u64::from(second % 16) {
                self.map_device_at(who, start + (piece << 20), 1 | kind, 0);
                if self.result(who).is_none() {
                    break;
                }
            }
            return;
        }
        let pages = match third % 16 {
            0 | 1 => 256,
            2 | 3 => all.clamp(1, 256),
            // One Page more than the program may use.
            4 | 5 => (all + 1).clamp(1, 256),
            _ => 1 + u64::from(third / 16 % 4),
        };
        let page = match second % 8 {
            0 => all.saturating_sub(pages),
            1 => all.saturating_sub(1),
            2 => u64::from(second / 8) * 129 % all,
            _ => u64::from(second / 8 % 8) * 2 % all,
        };
        let address = match fourth % 8 {
            1 => near(fourth / 8),
            2 => self.range_of(who, fourth, second),
            _ => 0,
        };
        self.map_device_at(who, start + page * PAGE_SIZE, pages | kind, address);
    }

    fn map_device_at(&mut self, who: u64, physical: u64, pages: u64, address: u64) {
        self.words(who, 0x1_0015, [physical, pages, address, 0]);
        if let Some(address) = self.result(who) {
            self.ranges.push((who, address, 3));
            let pages = pages & 0xffff_ffff;
            self.devices.push((who, address, physical, pages));
        }
    }

    /// Picks a program with a device: one that runs, or one that does not.
    fn driver(&self, dice: u8, is_running: bool) -> Option<u64> {
        let running = self.model.running();
        let mut drivers: Vec<u64> = self.model.drivers.keys().copied().collect();
        drivers.retain(|driver| running.contains(driver) == is_running);
        one_of(&drivers, dice)
    }

    /// Asks for RAM for a device. Returns its address.
    fn device_pages(&mut self, who: u64, pages: u64, address: u64) -> Option<u64> {
        self.words(who, 0x1_0016, [pages, address, 0, 0]);
        let address = self.result(who)?;
        self.ranges.push((who, address, 3));
        Some(address)
    }

    /// Whether the last request of `who` has succeeded. Returns word 1 of the answer.
    fn result(&self, who: u64) -> Option<u64> {
        let (message, _) = self.world.last.get(&who)?;
        (message.label == 0).then_some(message.words[0])
    }

    /// Picks a name, mostly one for which `is_good` holds.
    fn good_name(&self, dice: u8, is_good: impl Fn(&str) -> bool) -> Name {
        let mut good = NAMES.into_iter().filter(|name| is_good(name));
        let count = good.clone().count();
        match usize::from(dice / 8).checked_rem(count) {
            Some(index) if !dice.is_multiple_of(8) => Name::new(good.nth(index).unwrap()).unwrap(),
            _ => self.name(dice),
        }
    }

    /// Picks who does this: mostly somebody for whom it can succeed.
    fn who(&self, step: &Step) -> u64 {
        let mut running = self.model.running();
        let can_connect = |who: &u64, is_offered: bool| {
            NAMES.iter().any(|name| {
                self.model.may_connect(*who, name)
                    && self.model.server(name).is_some() == is_offered
                    && self.model.server(name) != Some(*who)
            })
        };
        if !step.who.is_multiple_of(4) {
            running.retain(|who| match step.what {
                What::Spawn | What::Create => self.model.left(*who) >= 80,
                What::Fill
                | What::GivePorts
                | What::GiveMorePorts
                | What::GiveInterrupts
                | What::GiveDevice
                | What::GiveShare => self.new_children(*who).next().is_some(),
                What::Allow | What::Begin | What::Stop | What::Wait | What::WaitAny => {
                    !self.model.children(*who).is_empty()
                }
                // Half of those that end by themselves have created others.
                What::Exit | What::Crash => {
                    let has_children = !self.model.children(*who).is_empty();
                    *who != 1 && (has_children || step.who.is_multiple_of(2))
                }
                What::Watch => {
                    let programs = &self.model.programs;
                    let mut others = programs.values();
                    !programs[who].servers.is_empty() || others.any(|own| own.servers.contains(who))
                }
                What::Unwatch | What::NextGone => !self.model.programs[who].watched.is_empty(),
                What::Connect => can_connect(who, true),
                What::ConnectLater => can_connect(who, false),
                _ => true,
            });
        }
        let who = one_of(&running, step.who / 4).filter(|_| step.who < 240);
        who.unwrap_or_else(|| self.any_program(step.who)).max(1)
    }

    /// Returns all programs that run, and further down of which somebody is watched.
    fn watched_families(&self) -> Vec<u64> {
        let programs = &self.model.programs;
        let is_watched = |number: &u64| programs.values().any(|own| own.watched.contains(number));
        let mut running = self.model.running();
        running.retain(|first| {
            let below = self.model.family(*first).into_iter().skip(1);
            *first != 1 && below.clone().any(|member| is_watched(&member))
        });
        running
    }

    /// Picks a limit for a new program: a part of what its creator has left, exactly that,
    /// or one Page more.
    fn limit(&self, who: u64, dice: u8) -> u64 {
        let left = match self.model.programs.get(&who) {
            Some(program) if program.rest == Rest::All => self.model.left(who),
            _ => 100,
        };
        let limit = match dice % 8 {
            0 => 80,
            1 => left,
            2 => left + 1,
            3 | 4 => left / 2,
            5 => left / 4,
            _ => left.min(90 + 3 * u64::from(dice / 8)),
        };
        limit.max(80)
    }

    /// Does one step, and lets everybody ask how much memory it has.
    pub(super) fn go(&mut self, step: &Step) {
        self.step(step);
        let asking = self.model.running();
        let waiting = self.model.waiting();
        let asking = asking.into_iter().filter(|who| !waiting.contains(who));
        for who in asking.take(self.asking).collect::<Vec<_>>() {
            self.words(who, 0x1_0014, [0; 4]);
        }
    }

    /// Does the next piece of work for the programs that end.
    fn next_step(&mut self) -> bool {
        let has_more = self.world.step();
        let seen = self.world.seen();
        self.model.step(has_more, &self.world.events, &seen);
        self.compare();
        has_more
    }

    /// Finishes all endings.
    fn settle(&mut self) {
        let mut count = 0;
        while self.next_step() {
            count += 1;
            assert!(count < 100_000, "the steps never end");
        }
        // Without work, a step does nothing.
        assert!(!self.next_step() && self.world.events.is_empty());
    }

    fn step(&mut self, step: &Step) {
        let [first, second, third, fourth] = step.dice;
        let who = self.who(step);
        match step.what {
            What::Spawn => {
                let limit = self.limit(who, first ^ fourth);
                self.ask(who, &create(limit, u64::from(third % 4) / 3));
                let created = self.model.next - 1;
                let rounds = [(first, second), (second, third), (third, fourth)];
                for (what, dice) in rounds {
                    let what = PERMISSIONS[usize::from(what % 3)];
                    // Mostly names that the creator can pass on, so that programs of
                    // different families meet.
                    let is_there = self.model.programs.contains_key(&who);
                    let name =
                        self.good_name(dice, |name| is_there && self.model.may_offer(who, name));
                    self.ask(who, &allow(created, what, name.as_str()));
                }
                if (second ^ third).is_multiple_of(4) {
                    self.ask(who, &Request::MarkUntrusted { program: created });
                }
                self.ask(who, &begin(created));
            }
            What::Create => {
                let priority = match fourth % 4 {
                    0 => u64::from(second % 63),
                    _ => 0,
                };
                let mut request = create(self.limit(who, first), priority);
                if let Request::Create { avx512, .. } = &mut request {
                    *avx512 = third.is_multiple_of(4);
                }
                self.ask(who, &request);
            }
            What::Allow => {
                let child = self.child_of(who, first, Some(false));
                let what = PERMISSIONS[usize::from(second % 3)];
                let name = self.name(third);
                self.ask(who, &allow(child, what, name.as_str()));
            }
            What::Begin => {
                let child = self.child_of(who, first, Some(false));
                self.ask(who, &begin(child));
            }
            What::Fill => {
                let new: Vec<u64> = self.new_children(who).collect();
                let child = one_of(&new, first).filter(|_| first < 224);
                let child = child.unwrap_or_else(|| self.child_of(who, first, None));
                let source = match second % 8 {
                    0 => 0,
                    1 | 2 => STACK_START + PAGE_SIZE * u64::from(third % 66),
                    3 | 4 => ARCHIVE_START + PAGE_SIZE * u64::from(third % 4),
                    _ => self.range_of(who, third, first),
                };
                let pages = 1 + u64::from(second / 8 % 3);
                let words = [child, near(fourth), source, access(third) << 32 | pages];
                self.words(who, 0x2_0011, words);
            }
            What::Stop => {
                let child = self.child_of(who, first, Some(true));
                let families = self.watched_families();
                match one_of(&families, second / 2).filter(|_| second % 2 == 0) {
                    Some(first) => self.ask(self.model.programs[&first].creator, &stop(first)),
                    None => self.ask(who, &stop(child)),
                }
            }
            What::Exit if who == 1 => {}
            What::Exit => self.ask(who, &Request::Exit { code: first.into() }),
            What::Wait => {
                let child = self.child_of(who, first, Some(true));
                self.ask(who, &wait(child));
            }
            What::WaitAny => self.ask(who, &wait(0)),
            What::Make | What::MakeMany => {
                let count = match step.what {
                    What::MakeMany => 12,
                    _ => 1,
                };
                for index in 0..count {
                    let kind = match (first ^ index) % 2 {
                        0 => ObjectKind::Notification,
                        _ => ObjectKind::Reply,
                    };
                    self.ask(who, &Request::Make { kind });
                }
            }
            What::Offer => {
                let is_running = self.model.running().contains(&who);
                let name =
                    self.good_name(first, |name| is_running && self.model.may_offer(who, name));
                self.ask(who, &offer(name.as_str()));
            }
            What::Connect => {
                let is_running = self.model.running().contains(&who);
                let name = self.good_name(first, |name| {
                    let is_offered = self.model.server(name).is_some();
                    is_running && is_offered && self.model.may_connect(who, name)
                });
                self.ask(who, &connect(name.as_str()));
            }
            What::ConnectLater => {
                let is_running = self.model.running().contains(&who);
                let name = self.good_name(first, |name| {
                    let is_offered = self.model.server(name).is_some();
                    is_running && !is_offered && self.model.may_connect(who, name)
                });
                self.ask(who, &connect_later(name.as_str()));
            }
            What::Meet => {
                let mut below = self.model.running();
                below.retain(|number| self.model.programs[number].creator > 1);
                let Some(server) = one_of(&below, first) else {
                    return;
                };
                let name = self.good_name(second, |name| {
                    self.model.server(name).is_none() && self.model.may_offer(server, name)
                });
                self.ask(server, &offer(name.as_str()));
                // `init` may connect to everything.
                let mut others = self.model.running();
                others.retain(|other| self.model.may_connect(*other, name.as_str()));
                let client = one_of(&others, third).unwrap_or(1);
                self.ask(client, &connect(name.as_str()));
                self.ask(client, &watch(server));
                // If this is `init`, it hears of two programs of one family. That shows
                // whether the news come in the right order.
                let mut above = server;
                while self.model.programs[&above].creator > 1 {
                    above = self.model.programs[&above].creator;
                }
                self.ask(client, &watch(above));
            }
            What::Listen => {
                let arrived = match first % 8 {
                    0 => None,
                    1 => Some(Arrived::Useless),
                    _ => Some(self.notification(who, second)),
                };
                self.message(who, LISTEN.encode(), arrived);
            }
            What::TakeBack => {
                let kept = self.model.notifications();
                if let Some(notification) = one_of(&kept, first) {
                    self.model.take_back(notification);
                    self.world.subject.take_back(notification);
                }
            }
            What::Watch => {
                let programs = &self.model.programs;
                let servers = programs.get(&who).map(|own| &own.servers);
                let clients = programs
                    .iter()
                    .filter(|(_, own)| own.servers.contains(&who));
                let clients = clients.map(|(client, _)| client);
                let partners = servers.into_iter().flatten().chain(clients);
                let partners: Vec<u64> = partners.copied().collect();
                let program = match first % 4 {
                    0 | 1 => one_of(&partners, second),
                    2 => Some(self.child_of(who, second, None)),
                    _ => None,
                };
                let program = program.unwrap_or_else(|| self.any_program(second));
                self.ask(who, &watch(program));
                // A program of a client, also a new one. By chance, this is rare.
                let below = self.model.programs.keys().filter_map(|below| {
                    let creator = self
                        .model
                        .programs
                        .get(&self.model.programs[below].creator)?;
                    let server = creator.servers.first()?;
                    Some((*server, *below))
                });
                let below: Vec<_> = below.collect();
                if let Some(index) = usize::from(third).checked_rem(below.len()) {
                    let (server, program) = below[index];
                    self.ask(server, &watch(program));
                }
            }
            What::Unwatch => {
                let own = self.model.programs.get(&who);
                let watched = own.map(|own| own.watched.iter().copied().collect());
                let watched: Vec<u64> = watched.unwrap_or_default();
                let program = one_of(&watched, second).filter(|_| !first.is_multiple_of(4));
                let program = program.unwrap_or_else(|| self.any_program(second));
                self.ask(who, &unwatch(program));
            }
            What::GivePorts => {
                let child = self.child_of(who, first, Some(false));
                let port = [0, 0x3f8, 0xffff, 0x1_0000][usize::from(second % 4)];
                let count = [1, 8, 0, 0x1_0000][usize::from(third % 4)];
                for _ in 0..=fourth % 2 {
                    self.words(who, 0x2_001f, [child, port, count, 0]);
                }
            }
            What::GiveMorePorts => {
                let child = self.child_of(who, first, Some(false));
                if !fourth.is_multiple_of(4) {
                    self.words(who, 0x2_001f, [child, 0xcf9, 1, 0]);
                }
                for index in 0..=third % 5 {
                    // Mostly different ones, to see their order.
                    let port = 0x100 * u64::from(second % 16 + index * (second / 128));
                    let count = [2, 1, 0xf000, 0][usize::from(second / 16 % 4)];
                    self.words(who, 0x2_0036, [child, port, count, 0]);
                }
            }
            What::GiveInterrupts => {
                let child = self.child_of(who, first, Some(false));
                let numbers = [0, 1, 12, 128, 175, 176, 177];
                for index in 0..=fourth % 6 {
                    // With 0, it is the same number each time.
                    let number = numbers[usize::from(second % 7 + index * (third % 3)) % 7];
                    self.words(who, 0x2_0021, [child, number, 0, 0]);
                }
            }
            What::Driver => {
                self.ask(1, &create(self.limit(1, first), 5));
                let created = self.model.next - 1;
                let (address, pages) = RANGES[usize::from(second % 16)];
                self.give(1, created, address, pages);
                if fourth.is_multiple_of(4) {
                    // Right behind the first one. They are still two ranges.
                    self.give(1, created, address + PAGE_SIZE * pages, 4);
                } else {
                    let (address, pages) = RANGES[usize::from(third % 16)];
                    self.give(
                        1,
                        created,
                        address + PAGE_SIZE * u64::from(third / 16),
                        pages,
                    );
                }
                if !first.is_multiple_of(4) {
                    self.ask(1, &allow_inspect(created));
                }
                self.ask(1, &set_name(created, NAMES[usize::from(fourth % 5)]));
                if !fourth.is_multiple_of(3) {
                    self.ask(1, &give_share(created, 1 + u64::from(second)));
                }
                if third % 8 < 5 {
                    self.words(1, 0x2_0021, [created, 128 + u64::from(third % 3), 0, 0]);
                }
                if !second.is_multiple_of(4) {
                    self.ask(1, &give_device_at(created, device_of(third)));
                }
                let what = PERMISSIONS[usize::from(fourth / 5 % 3)];
                self.ask(
                    1,
                    &allow(created, what, NAMES[usize::from(fourth / 16 % 5)]),
                );
                self.ask(1, &begin(created));
                if !third.is_multiple_of(4) {
                    self.device_pages(created, 1 + u64::from(third % 4), 0);
                }
            }
            What::GiveMemory => {
                // Others than `init` cannot do it.
                let who = if first.is_multiple_of(4) { who } else { 1 };
                let child = self.child_of(who, second, Some(false));
                let (address, pages) = RANGES[usize::from(third % 16)];
                if fourth.is_multiple_of(4) {
                    let first = 0x8000_0000 + (u64::from(fourth) << 16);
                    for index in 0..10 {
                        self.give(who, child, first + 2 * PAGE_SIZE * index, 1);
                    }
                } else {
                    self.give(who, child, address, pages);
                }
            }
            What::MapDevice => self.map_device(who, step.dice),
            What::UnmapDevice => {
                let Some((who, address, physical, pages)) = self.device_of(first) else {
                    return;
                };
                let page = u64::from(second) % pages;
                let address = address + page * PAGE_SIZE;
                self.words(who, 0x1_0011, [address, 1, 0, 0]);
                if third.is_multiple_of(2) {
                    self.map_device_at(who, physical, pages, 0);
                }
            }
            What::InterruptMessage => {
                let driver = self.driver(first / 8, true);
                let who = driver.filter(|_| !first.is_multiple_of(8)).unwrap_or(who);
                let own = self.model.programs.get(&who);
                let own = own.map_or(&[][..], |own| &own.interrupts);
                let number = match usize::from(second / 4).checked_rem(own.len()) {
                    Some(index) if !second.is_multiple_of(4) => own[index],
                    _ => [1, 127, 128, 130, 175, 176][usize::from(third % 6)],
                };
                self.words(who, 0x2_0031, [number, 0, 0, 0]);
            }
            What::GiveDevice => {
                // Others than `init` cannot do it.
                let who = if first.is_multiple_of(4) { who } else { 1 };
                let child = self.child_of(who, second, Some(false));
                for _ in 0..=third % 2 {
                    self.ask(who, &give_device_at(child, device_of(fourth)));
                }
            }
            What::DevicePages => {
                let driver = self.driver(first / 8, true);
                let who = driver.filter(|_| !first.is_multiple_of(8)).unwrap_or(who);
                let pages = match second % 32 {
                    0 => 0,
                    1 => 5,
                    dice => 1 + u64::from(dice % 4),
                };
                let address = match third % 8 {
                    1 | 2 => near(fourth),
                    3 => self.range_of(who, fourth, second),
                    _ => 0,
                };
                let address = self.device_pages(who, pages, address);
                if let Some(address) = address
                    && fourth.is_multiple_of(4)
                {
                    // A new program cannot get a copy of them.
                    self.ask(who, &create(90, 0));
                    let created = self.model.next - 1;
                    self.words(who, 0x2_0011, [created, near(fourth), address, 1 << 32 | 1]);
                }
            }
            What::ManyDevicePages => {
                let Some(who) = self.driver(first, true) else {
                    return;
                };
                for _ in 0..70 {
                    let Some(address) = self.device_pages(who, 1 + u64::from(second % 2), 0) else {
                        break;
                    };
                    self.words(who, 0x1_0011, [address, 1, 0, 0]);
                }
            }
            What::UnmapDevicePages => {
                let Some(who) = self.driver(first, true) else {
                    return;
                };
                let ranges = self.model.drivers[&who].ranges.iter();
                let ranges: Vec<_> = ranges.filter(|lent| lent.is_mapped).collect();
                let index = usize::from(second).checked_rem(ranges.len());
                let Some(lent) = index.map(|index| *ranges[index]) else {
                    return;
                };
                let page = u64::from(third) % lent.pages;
                let address = lent.address + page * PAGE_SIZE;
                self.words(who, 0x1_0011, [address, 1, 0, 0]);
                if fourth.is_multiple_of(2) {
                    // If its device is not limited, that can still use the old Pages, so these are
                    // others.
                    self.device_pages(who, lent.pages, lent.address);
                }
            }
            What::StopDriver => {
                let Some(driver) = self.driver(first, true) else {
                    return;
                };
                if second.is_multiple_of(2) {
                    self.ask(driver, &create(80, 0));
                }
                self.ask(1, &stop(driver));
                if third.is_multiple_of(4) {
                    self.ask(1, &device_is_off(driver));
                    while self.model.drivers.contains_key(&driver) && self.next_step() {
                        self.ask(1, &device_is_off(driver));
                    }
                }
            }
            What::ManyDrivers => {
                for _ in 0..17 {
                    let before = self.model.next;
                    self.ask(1, &create(80 + DEVICE_COST, 0));
                    if self.model.next == before {
                        break;
                    }
                    self.ask(1, &give_device_at(before, device_of(first)));
                    self.ask(1, &stop(before));
                    self.settle();
                    self.ask(1, &wait(before));
                }
            }
            What::DeviceIsOff => {
                let driver = match first % 8 {
                    0 => None,
                    // Much too early.
                    1 => self.driver(second, true),
                    _ => self.driver(second, false),
                };
                let program = driver.unwrap_or_else(|| self.any_program(second));
                // Others than `init` cannot do it.
                let who = if third.is_multiple_of(8) { who } else { 1 };
                for _ in 0..=fourth % 2 {
                    self.ask(who, &device_is_off(program));
                }
            }
            What::SetName => {
                let child = self.child_of(who, first, Some(false));
                for dice in [second, third] {
                    let name = self.name(dice);
                    self.ask(who, &set_name(child, name.as_str()));
                }
                self.words(who, 0x2_0027, [child, 0, 0, 0]);
            }
            What::AllowInspect => {
                let child = self.child_of(who, first, Some(false));
                self.ask(who, &allow_inspect(child));
            }
            What::MarkUntrusted => {
                let child = if first.is_multiple_of(2) {
                    self.ask(who, &create(self.limit(who, second), 1));
                    self.model.next - 1
                } else if second.is_multiple_of(4) {
                    self.any_program(third)
                } else {
                    self.child_of(who, second, None)
                };
                for _ in 0..=third % 2 {
                    self.ask(who, &Request::MarkUntrusted { program: child });
                }
                self.ask(1, &Request::IsUntrusted { program: child });
                if !fourth.is_multiple_of(4) {
                    self.ask(who, &begin(child));
                }
            }
            What::GiveShare => {
                // Others than `init` cannot do it.
                let who = if first.is_multiple_of(4) { who } else { 1 };
                for index in 0..=third % 3 {
                    let is_new = fourth.is_multiple_of(2);
                    if is_new {
                        self.ask(who, &create(self.limit(who, second), 1));
                    }
                    let child = if is_new {
                        self.model.next - 1
                    } else {
                        self.child_of(who, second, Some(false))
                    };
                    let amounts = [0, 1, 125, 300, 460, 620, 920, 921, 1000, 1001];
                    let amount = amounts[usize::from(fourth / 2 % 10 + index) % 10];
                    self.words(who, 0x2_002e, [child, amount, 0, 0]);
                    if is_new && !second.is_multiple_of(4) {
                        self.ask(who, &begin(child));
                    }
                }
            }
            What::Compute => {
                for (index, dice) in (1..).zip(step.dice) {
                    if let Some(program) = one_of(&self.model.running(), dice) {
                        let nanoseconds = u64::from(dice) * 1_000_000 + index;
                        self.world.subject.run(program, nanoseconds);
                        self.model.run(program, nanoseconds);
                    }
                }
                let programs: Vec<u64> = self.model.programs.keys().copied().collect();
                for program in programs {
                    self.words(1, 0x2_002f, [program, 0, 0, 0]);
                }
            }
            What::Look => {
                self.words(who, 0x2_002f, [self.any_program(fourth), 0, 0, 0]);
                self.words(who, 0x2_0028, [0; 4]);
                self.words(who, 0x2_0033, [self.any_program(third), 0, 0, 0]);
                self.words(who, 0x2_0027, [self.any_program(first), 0, 0, 0]);
                // Now and then, the whole list.
                let mut after = match second % 4 {
                    0 => 0,
                    _ => u64::from(second) % (self.model.next + 1),
                };
                let count = if third.is_multiple_of(4) { 30 } else { 2 };
                for _ in 0..count {
                    self.words(who, 0x2_0026, [after, 0, 0, 0]);
                    match self.result(who) {
                        Some(next) if next != 0 => after = next,
                        _ => break,
                    }
                }
            }
            What::Creator => {
                let programs = self.model.programs.iter();
                let is_client =
                    |(_, own): &(&u64, &super::model::Program)| own.servers.contains(&who);
                let clients: Vec<u64> = programs.filter(is_client).map(|(own, _)| *own).collect();
                let client = one_of(&clients, first / 4).filter(|_| !first.is_multiple_of(4));
                let client = client.unwrap_or_else(|| self.any_program(second));
                self.words(who, 0x2_002a, [client, 0, 0, 0]);
                // A client that `init` has not created itself. By chance, this is rare.
                let running = self.model.running();
                let below = running.iter().filter_map(|client| {
                    let own = &self.model.programs[client];
                    let mut servers = own.servers.iter();
                    let server = servers.find(|server| running.contains(server))?;
                    (own.creator > 1).then_some((*server, *client))
                });
                let below: Vec<_> = below.collect();
                if let Some(index) = usize::from(third).checked_rem(below.len()) {
                    let (server, client) = below[index];
                    self.words(server, 0x2_002a, [client, 0, 0, 0]);
                }
            }
            What::MayConnect => {
                let running = self.model.running();
                let pairs: Vec<_> = running
                    .iter()
                    .flat_map(|client| {
                        let servers = &self.model.programs[client].servers;
                        servers.iter().map(|server| (*server, *client))
                    })
                    .filter(|(server, _)| running.contains(server))
                    .collect();
                let pair = usize::from(second).checked_rem(pairs.len());
                let (server, client) = match pair {
                    Some(index) if !first.is_multiple_of(4) => pairs[index],
                    _ => (who, self.any_program(second)),
                };
                // Names that the server may offer, and any others.
                for dice in [third, fourth] {
                    // `who` may be nobody.
                    let is_there = self.model.programs.contains_key(&server);
                    let may_offer = |name: &str| is_there && self.model.may_offer(server, name);
                    let own = self.good_name(dice, may_offer);
                    for name in [own, self.name(dice)] {
                        let program = client;
                        self.ask(server, &Request::MayConnect { program, name });
                    }
                }
            }
            What::Hardware => {
                self.words(who, 0x2_0022, [0; 4]);
                self.words(who, 0x2_0029, [0; 4]);
                self.words(who, 0x2_002b, [0; 4]);
                self.words(who, 0x2_0034, [0; 4]);
                self.words(who, 0x2_0037, [0; 4]);
                // Around the end of the text and the largest place, or anywhere before.
                let place = match second % 4 {
                    0 => 1_003 - 32 + u64::from(third % 40),
                    1 => 2_040 + u64::from(third % 16),
                    _ => 4 * u64::from(third),
                };
                self.words(who, 0x2_0035, [place, 0, 0, 0]);
            }
            What::Step => {
                for _ in 0..=first % 4 {
                    self.next_step();
                }
            }
            What::Settle => self.settle(),
            What::NextGone => self.ask(who, &Request::NextGone),
            What::Share => {
                // Mostly somebody who has a range and a partner.
                let running = self.model.running();
                let partners_of = |who: u64| -> Vec<u64> {
                    let running = running.iter().copied();
                    running
                        .filter(|other| self.model.knows(who, *other))
                        .collect()
                };
                let good = self.ranges.iter().filter(|(owner, ..)| {
                    running.contains(owner) && !partners_of(*owner).is_empty()
                });
                let good: Vec<_> = good.collect();
                let index = usize::from(second / 8).checked_rem(good.len());
                let (who, address, bits) = match index {
                    Some(index) if !second.is_multiple_of(8) => *good[index],
                    _ => (who, near(third), 3),
                };
                let program = one_of(&partners_of(who), first / 4);
                let program = program.filter(|_| !first.is_multiple_of(4));
                let program = program.unwrap_or_else(|| self.any_program(first));
                let access = if fourth < 128 { 1 } else { bits & 3 };
                let pages = 1 + u64::from(fourth % 4) / 2;
                let words = [address, access << 32 | pages, program, 0];
                self.words(who, 0x1_0012, words);
                if let Some(share) = self.result(who) {
                    self.shares.push((who, program, share));
                }
            }
            What::Map => {
                let address = if first.is_multiple_of(4) {
                    near(second)
                } else {
                    0
                };
                let pages = match third {
                    0..=239 => 1 + u64::from(third % 12),
                    // So many that their end takes more than one step.
                    _ => 256,
                };
                let access = access(fourth);
                self.words(who, 0x1_0010, [address, pages, access, 0]);
                if let Some(address) = self.result(who) {
                    self.ranges.push((who, address, access));
                }
            }
            What::Unmap => {
                let pages = 1 + u64::from(second % 6);
                let address = self.range_of(who, first, third);
                self.words(who, 0x1_0011, [address, pages, 0, 0]);
            }
            What::MapShared => {
                let running = self.model.running();
                let good = self.shares.iter().filter(|(owner, borrower, _)| {
                    running.contains(owner) && running.contains(borrower)
                });
                let good: Vec<_> = good.collect();
                let index = usize::from(first).checked_rem(good.len());
                let (who, share) = match index {
                    Some(index) if second % 8 > 1 => (good[index].1, good[index].2),
                    // The right share, but the wrong program.
                    Some(index) if second % 8 == 1 => (who, good[index].2),
                    _ => (who, u64::from(first)),
                };
                let address = match third % 4 {
                    0 => near(fourth),
                    _ => 0,
                };
                self.words(who, 0x1_0013, [share, address, 0, 0]);
                if let Some(address) = self.result(who) {
                    self.ranges.push((who, address, 3));
                }
            }
            What::Usage => self.words(who, 0x1_0014, [0; 4]),
            What::Anything => {
                let protocol = u64::from(first % 4);
                let label = protocol << 16 | u64::from(second % 57);
                let words = [first, second, third, fourth].map(|dice| match dice % 4 {
                    0 | 1 => 0,
                    2 => u64::from(dice / 16),
                    _ => u64::MAX - u64::from(dice),
                });
                // Not the end of `init`, because the sequence would end with it.
                if label != 0x2_0014 || who != 1 {
                    let arrived = third.is_multiple_of(3).then_some(Arrived::Useless);
                    let words = Message {
                        label,
                        words,
                        capability: None,
                    };
                    self.message(who, words, arrived);
                }
            }
            What::PageFault => {
                // `init` only reads its stack and its archive, because the sequence would
                // end with it.
                let (kind, wanted) = match who {
                    1 => (1 + first % 2, Access::Read),
                    _ => (
                        first % 8,
                        [Access::Read, Access::ReadWrite][usize::from(fourth % 2)],
                    ),
                };
                let address = match kind {
                    0 => 0x1000 + u64::from(second),
                    1 => STACK_START + PAGE_SIZE * u64::from(second % 64),
                    2 => ARCHIVE_START + PAGE_SIZE * u64::from(second % 3),
                    _ => self.range_of(who, second, third) + u64::from(third),
                };
                // A program can do what its Page allows without a fault.
                if !self.world.subject.can_reach(who, address, wanted) {
                    let code = if wanted == Access::Read { 4 } else { 6 };
                    self.fault(who, [14, address, code, 0x5000]);
                    let is_there = self.world.subject.can_reach(who, address, wanted);
                    let continues = !self.world.resumed().is_empty();
                    assert!(!continues || is_there, "the fault would come again");
                }
            }
            What::Crash if who == 1 => {}
            What::Crash => {
                let fault = u64::from(first % 20);
                self.fault(who, [fault, u64::from(second), 0, third.into()]);
            }
            What::EndInit => self.ask(1, &EXIT),
        }
    }

    /// Makes a new Notification of `who`, or sometimes of another program.
    fn notification(&mut self, who: u64, dice: u8) -> Arrived {
        let owner = match dice % 4 {
            0 => self.any_program(dice),
            _ => who,
        };
        self.world.next_notification += 1;
        let notification = self.world.next_notification;
        self.world.subject.own(notification, owner);
        self.model.own(notification, owner);
        if self.model.revoked.contains(&notification) {
            self.world.subject.take_back(notification);
        }
        Arrived::Notification(notification)
    }

    fn ask(&mut self, who: u64, request: &Request) {
        // Every fourth capability that nobody has asked for is one.
        let arrived = who.is_multiple_of(4).then_some(Arrived::Useless);
        self.message(who, request.encode(), arrived);
    }

    fn words(&mut self, who: u64, label: u64, words: [u64; 4]) {
        let message = Message {
            label,
            words,
            capability: None,
        };
        self.message(who, message, None);
    }

    fn message(&mut self, who: u64, message: Message, arrived: Option<Arrived>) {
        self.world
            .handle(Badge::Request(number(who)), message, arrived);
        let mut message = message;
        message.capability = arrived.map(|_| super::LAST_SLOT);
        let seen = self.world.seen();
        let events = &self.world.events;
        self.model.message(who, &message, arrived, events, &seen);
        self.compare();
    }

    fn fault(&mut self, who: u64, words: [u64; 4]) {
        self.world.fault(who, words);
        let seen = self.world.seen();
        self.model.fault(who, words, &self.world.events, &seen);
        self.compare();
    }

    /// The loop and the model agree about who waits, and about `init`.
    fn compare(&self) {
        assert_eq!(self.world.open, self.model.waiting());
        assert_eq!(self.world.subject.init_ending(), self.model.init_ending);
        self.model.check_lent(&*self.world.subject);
    }

    /// Ends all programs, and does all steps that are left. Then nothing may be left of any.
    ///
    /// After the end of `init`, the real root program does all steps at once. Here, others can
    /// ask in between, because the library treats `init` like every other program.
    fn finish(mut self) {
        if self.model.init_ending.is_none() {
            for child in self.model.children(1) {
                self.ask(1, &stop(child));
            }
            self.settle();
            // Every program of `init` has exactly one result.
            let mut children = self.model.children(1);
            while !children.is_empty() {
                self.ask(1, &wait(0));
                let child = self.result(1).expect("a result");
                assert!(children.contains(&child));
                children.retain(|other| *other != child);
            }
            self.ask(1, &wait(0));
            assert_eq!(self.result(1), None);
            self.words(1, 0x1_0014, [0; 4]);
            assert_eq!(self.model.running(), [1]);
            // Every device is off now, also those of programs with a result long ago.
            for driver in self.model.drivers.keys().copied().collect::<Vec<_>>() {
                self.ask(1, &device_is_off(driver));
                assert!(self.result(1).is_some());
            }
            self.ask(1, &EXIT);
        }
        self.settle();
        assert!(self.model.programs.is_empty());
        let seen = self.world.seen();
        assert!(seen.devices.is_empty(), "a device is still mapped");
        assert!(seen.reached.is_empty(), "a device still reaches RAM");
        assert_eq!(seen.device_pieces, 0, "a piece is lost");
        self.world.is_checked = true;
        self.world.check(true);
        // If `init` ends too early, nobody says any more that a device is off.
        let (least, most) = self.model.withheld();
        let missing = self.world.computer.pages - seen.free;
        assert!((least..=most).contains(&missing), "RAM is lost: {missing}");
        // Whoever still asks gets `Gone`.
        self.ask(1, &EXIT);
        self.ask(self.model.next, &Request::NextGone);
    }
}

/// Does all this on a computer with nothing but `init`, and ends everything.
pub(super) fn run<'a>(
    subject: std::boxed::Box<dyn Subject + 'a>,
    computer: Computer,
    steps: &[Step],
) {
    let mut run = Run::new(subject, computer);
    for step in steps {
        run.go(step);
    }
    run.finish();
}

/// How often a test runs. `ROOT_CASES` can ask for more.
fn cases(default: u32) -> ProptestConfig {
    let wanted = std::env::var("ROOT_CASES").ok();
    let cases = wanted.and_then(|wanted| wanted.parse().ok());
    ProptestConfig {
        cases: cases.unwrap_or(default),
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

/// A small computer: with RAM for 4 to 24 programs. Half of them have fewer places than the page
/// says, because otherwise the limits nearly always run out first. Half of them have an IOMMU,
/// and half of them can protect others from untrusted programs.
pub(super) fn small_computer() -> impl Strategy<Value = Computer> {
    (4_u64..25, 0_u64..80, 0_u64..12, any::<[bool; 4]>()).prop_map(
        |(places, more, less, [avx512, is_narrow, has_iommu, protects])| {
            let given = places * 80 + more;
            // The root program keeps up to 10 % for itself.
            let pages = (given - given * less / 100).next_multiple_of(4) + 4;
            let computer = computer(pages.max(240), given);
            Computer {
                avx512,
                protects,
                places: if is_narrow { places / 2 + 1 } else { places },
                iommu: has_iommu.then_some(REFUSED),
                ..computer
            }
        },
    )
}

proptest! {
    #![proptest_config(cases(300))]

    /// Requests for places and limits often fail here.
    #[test]
    fn few_programs_behave_like_the_model(
        steps in steps(1..150, 10),
        computer in small_computer(),
    ) {
        library::with(computer, |subject| run(subject, computer, &steps));
    }
}

proptest! {
    #![proptest_config(cases(10))]

    /// Nearly all places are in use at the start, by families of different depths.
    #[test]
    fn many_programs_behave_like_the_model(steps in steps(1..100, 10), crowd in 130_u64..148) {
        let computer = computer(150 * 84, 150 * 80);
        library::with(computer, |subject| {
            let mut run = Run::new(subject, computer);
            run.asking = 3;
            // With so many programs, `check` takes milliseconds. The model looks every time.
            run.world.is_checked = false;
            let mut creator = 1;
            for index in 0..crowd {
                // Every eighth one starts a chain, and the others are children of `init`.
                let limit = 80 * (8 - index % 8).min(1 + (crowd - 1 - index));
                if index % 8 == 0 || index % 16 > 8 {
                    creator = 1;
                }
                let limit = if creator == 1 && index % 16 > 8 { 80 } else { limit };
                run.ask(creator, &create(limit, 5));
                let new = run.model.next - 1;
                run.ask(creator, &allow(new, Permission::Connect, "a"));
                if index % 8 != 7 || index % 16 < 8 {
                    run.ask(creator, &begin(new));
                    creator = new;
                }
            }
            for (index, step) in steps.iter().enumerate() {
                run.world.is_checked = index % 10 == 0;
                run.go(step);
            }
            run.world.is_checked = false;
            run.finish();
        });
    }
}

proptest! {
    #![proptest_config(cases(100))]

    /// Most requests are about memory here, on a computer with 1 to 4 MiB of RAM. An empty
    /// program needs about 320 KiB.
    #[test]
    fn both_servers_work_together(
        steps in steps(1..200, 120),
        chunks in 60_u64..250,
        avx512: bool,
        has_iommu: bool,
        protects: bool,
    ) {
        let computer = Computer {
            avx512,
            protects,
            iommu: has_iommu.then_some(REFUSED),
            ..computer(4 * chunks, 4 * chunks + chunks / 2)
        };
        library::with(computer, |subject| run(subject, computer, &steps));
    }
}
