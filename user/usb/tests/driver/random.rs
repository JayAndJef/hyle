//! Long random sequences: devices come, go and misbehave, keys are pressed, and other servers
//! crash. Afterwards, all calls of `key` are compared with a model.
//!
//! The model reads the reports that have arrived at the controller. Each port has keys of its own,
//! so it is clear to which one a call belongs.

use std::collections::BTreeMap;

use proptest::collection::vec;
use proptest::prelude::*;
use usb::{Service, Signals};

use crate::bus::{Device, PortTrick, Speed, Training, Trick, Way};
use crate::paper::{
    ADD_ENDPOINT, Build, CHANGE_DEVICE, CommandTrick, LEAVE_SLOT, MOVE_ENDPOINT, RESET_ENDPOINT,
    SET_ADDRESS, STOP_ENDPOINT, TAKE_SLOT,
};
use crate::server::Server;
use crate::world::{Computer, World};

/// Where devices can be.
const WAYS: [&[u8]; 12] = [
    &[5],
    &[6],
    &[7],
    &[8],
    &[5, 1],
    &[5, 2],
    &[6, 1],
    &[6, 4],
    &[5, 1, 1],
    &[5, 1, 2],
    &[6, 4, 3],
    &[5, 1, 2, 4],
];

#[derive(Clone, Debug)]
enum Step {
    Plug(usize, Kind),
    Pull(usize),
    /// Presses keys of this port, by the bits, and the key with a bit that belongs to it.
    Press(usize, u16, bool),
    /// The next reports of this device fail.
    Errors(usize, usize),
    /// This device misbehaves at one of the next requests.
    Trick(usize, usize, Trick),
    /// The next resets of its port fail.
    PortTrick(usize, PortTrick),
    SwitchOff(usize),
    Overload(usize),
    /// One of the next commands of this type goes wrong.
    Command(u32, usize, CommandTrick),
    Wait(u64),
    /// The program does not run for a while.
    Sleep(u64),
    /// The program is woken without a reason.
    Wake(bool, bool),
    ClockEnds(u64),
    KeyboardEnds,
    /// The server for sticks ends, and another one starts later.
    ServerEnds(u64),
    /// The same for `usb-disks`. The driver never asks for it again.
    DisksEnd(u64),
    /// Something goes wrong with the data of this stick, after so many packets.
    Fault(usize, usize, usize, Trick),
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Keyboard,
    FastKeyboard,
    Hub(Speed),
    Stick(Speed),
    Printer,
}

fn kind() -> impl Strategy<Value = Kind> {
    prop_oneof![
        4 => Just(Kind::Keyboard),
        2 => Just(Kind::FastKeyboard),
        4 => Just(Kind::Hub(Speed::High)),
        2 => Just(Kind::Hub(Speed::Full)),
        2 => Just(Kind::Stick(Speed::High)),
        2 => Just(Kind::Stick(Speed::Full)),
        1 => Just(Kind::Printer),
    ]
}

fn trick() -> impl Strategy<Value = Trick> {
    prop_oneof![
        Just(Trick::Stall),
        Just(Trick::Error(4)),
        Just(Trick::Lost),
        Just(Trick::Never),
        vec(any::<u8>(), 0..40).prop_map(Trick::Lie),
    ]
}

fn command() -> impl Strategy<Value = (u32, CommandTrick)> {
    let kinds = [
        TAKE_SLOT,
        LEAVE_SLOT,
        SET_ADDRESS,
        ADD_ENDPOINT,
        CHANGE_DEVICE,
        RESET_ENDPOINT,
        STOP_ENDPOINT,
        MOVE_ENDPOINT,
    ];
    let tricks = [
        CommandTrick::Code(5),
        CommandTrick::Hangs,
        CommandTrick::HangsAndWorks,
        CommandTrick::IsNotSeen,
    ];
    (
        prop::sample::select(kinds.to_vec()),
        prop::sample::select(tricks.to_vec()),
    )
        .prop_map(|(kind, trick)| (kind, trick))
}

/// Steps without anything that makes a device fail.
fn quiet_step() -> impl Strategy<Value = Step> {
    let way = 0..WAYS.len();
    prop_oneof![
        8 => (way.clone(), kind()).prop_map(|(way, kind)| Step::Plug(way, kind)),
        3 => way.clone().prop_map(Step::Pull),
        12 => (way, any::<u16>(), any::<bool>()).prop_map(|(way, keys, bit)| Step::Press(way, keys, bit)),
        10 => prop_oneof![0..30_u64, 0..900_u64].prop_map(Step::Wait),
        1 => (0..700_u64).prop_map(Step::Sleep),
        1 => any::<(bool, bool)>().prop_map(|(a, b)| Step::Wake(a, b)),
        1 => (0..900_u64).prop_map(Step::ClockEnds),
        1 => Just(Step::KeyboardEnds),
        1 => (0..3_000_u64).prop_map(Step::ServerEnds),
        1 => (0..3_000_u64).prop_map(Step::DisksEnd),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let way = 0..WAYS.len();
    let port_trick = prop_oneof![
        Just(PortTrick::Never),
        Just(PortTrick::Off),
        Just(PortTrick::Speed)
    ];
    prop_oneof![
        24 => quiet_step(),
        2 => (way.clone(), 1..5_usize).prop_map(|(way, count)| Step::Errors(way, count)),
        3 => (way.clone(), 0..2_usize, 0..200_usize, trick())
            .prop_map(|(way, side, after, trick)| Step::Fault(way, side, after, trick)),
        3 => (way.clone(), 0..12_usize, trick()).prop_map(|(way, after, trick)| Step::Trick(way, after, trick)),
        1 => (way.clone(), port_trick).prop_map(|(way, trick)| Step::PortTrick(way, trick)),
        1 => way.clone().prop_map(Step::SwitchOff),
        1 => way.prop_map(Step::Overload),
        1 => (command(), 0..3_usize).prop_map(|((kind, trick), after)| Step::Command(kind, after, trick)),
    ]
}

fn build() -> impl Strategy<Value = Build> {
    let flags = any::<(bool, bool, bool, bool)>();
    let off_time = prop::sample::select(vec![0, 0, 700, 15_000]);
    (flags, 0..5_u32, off_time).prop_map(|((large, late, tells, message), own_pages, off_time)| {
        Build {
            off_time,
            has_large_contexts: large,
            has_late_interrupts: late,
            tells_of_stops: tells,
            has_table: message,
            own_pages,
            ..Build::default()
        }
    })
}

/// The first key of a port. Each one has ten.
fn first_key(way: usize) -> u8 {
    4 + 10 * way as u8
}

/// Does one step. Returns whether something can fail because of it.
fn act(computer: &mut Computer, step: &Step) -> bool {
    let mut world = computer.world.get();
    let paper = &mut world.paper;
    match step {
        Step::Plug(way, kind) => {
            let way = WAYS[*way];
            let hub = &way[..way.len() - 1];
            let has_room =
                hub.is_empty() || paper.device(hub).is_some_and(|device| device.hub.is_some());
            if has_room && paper.device(way).is_none() {
                let device = match kind {
                    Kind::Keyboard => Device::keyboard(),
                    Kind::FastKeyboard => Device::keyboard_with(Speed::Full, 64, 8, 2),
                    Kind::Hub(speed) => Device::hub(*speed, 4),
                    Kind::Stick(speed) => Device::stick_with(*speed, [1, 2], 0),
                    Kind::Printer => Device::printer(),
                };
                let mut device = device;
                if let Some(stick) = &mut device.stick {
                    stick.is_endless = true;
                }
                let is_stick = device.stick.is_some();
                paper.plug(way, Some(device));
                if is_stick {
                    // Each one has a model of its own.
                    let device = paper.device(way).unwrap();
                    let model = device.id as u16;
                    device.description[10..12].copy_from_slice(&model.to_le_bytes());
                }
            }
        }
        Step::Pull(way) => {
            if paper.device(WAYS[*way]).is_some() {
                paper.plug(WAYS[*way], None);
            }
        }
        Step::Press(way, keys, has_bit) => {
            let first = first_key(*way);
            let mut report = [0; 8];
            if *has_bit && *way < 8 {
                report[0] = 1 << way;
            }
            let keys = (0..10).filter(|bit| keys >> bit & 1 != 0);
            let keys: Vec<_> = keys.map(|bit| first + bit).collect();
            if keys.len() > 6 {
                report[2..].fill(1);
            } else {
                report[2..2 + keys.len()].copy_from_slice(&keys);
            }
            if let Some(device) = paper.device(WAYS[*way])
                && device.is_simple
            {
                device.reports.push_back(report.to_vec());
            }
        }
        Step::Errors(way, count) => {
            if let Some(device) = paper.device(WAYS[*way]) {
                device.errors.extend(vec![Some(4); *count]);
            }
            return true;
        }
        Step::Trick(way, after, trick) => {
            if let Some(device) = paper.device(WAYS[*way]) {
                device.tricks.insert(device.asked + after, trick.clone());
                let is_lying_hub = device.hub.is_some() && matches!(trick, Trick::Lie(_));
                paper.has_lying_hub |= is_lying_hub;
            }
            return true;
        }
        Step::PortTrick(way, trick) => {
            if let Some(device) = paper.device(WAYS[*way]) {
                device.port_tricks.push_back(*trick);
            }
            return true;
        }
        Step::SwitchOff(way) | Step::Overload(way) => {
            let is_overload = matches!(step, Step::Overload(_));
            match WAYS[*way] {
                [port] if is_overload => paper.overload_port(*port),
                [port] => paper.switch_port_off(*port),
                [hubs @ .., port] => {
                    let hub = paper.device(hubs);
                    if let Some(port) = hub.and_then(|hub| hub.port(*port)) {
                        if is_overload {
                            port.overload();
                        } else {
                            port.switch_off();
                        }
                    }
                }
                [] => {}
            }
            return true;
        }
        Step::Command(kind, after, trick) => {
            // A refusal of this one ends the program, and so do three late ones.
            if *kind == LEAVE_SLOT && matches!(trick, CommandTrick::Code(_)) {
                return false;
            }
            if *kind != LEAVE_SLOT || paper.command_tricks.iter().all(|other| other.0 != *kind) {
                paper.command_tricks.push((*kind, *after, *trick));
            }
            return true;
        }
        Step::Wait(time) => {
            drop(world);
            computer.wait(*time);
        }
        Step::Sleep(time) => {
            drop(world);
            computer.sleep(*time);
        }
        Step::Wake(interrupt, alarm) => {
            drop(world);
            computer.handle(Signals {
                interrupt: *interrupt,
                alarm: *alarm,
                ..Signals::default()
            });
        }
        Step::ClockEnds(time) => {
            world.end_clock();
            world.after(1_000 * time, |world| world.has_clock = true);
        }
        Step::KeyboardEnds => world.start_keyboard(),
        Step::ServerEnds(time) => {
            world.server.end();
            world.after(1_000 * time, |world| world.server.start());
        }
        Step::DisksEnd(time) => {
            world.disks.end();
            world.after(1_000 * time, |world| world.disks.start());
        }
        Step::Fault(way, side, after, trick) => {
            let device = paper.device(WAYS[*way]);
            if let Some(stick) = device.and_then(|device| device.stick.as_mut()) {
                stick.faults[*side].push_back((*after, trick.clone()));
            }
        }
    }
    false
}

/// The keys that a keyboard holds down.
#[derive(Clone, Default)]
struct Held {
    bits: u8,
    keys: Vec<u8>,
}

impl Held {
    /// Reads a report, and returns the calls to which it leads.
    fn read(&mut self, report: &[u8]) -> Vec<(u8, bool)> {
        let bits = report[0];
        let keys = if report[2..8] == [1; 6] {
            self.keys.clone()
        } else {
            let keys = report[2..8].iter().copied();
            keys.filter(|key| *key > 3).collect()
        };
        let mut calls = Vec::new();
        let gone = self.keys.iter().filter(|key| !keys.contains(key));
        calls.extend(gone.map(|key| (*key, false)));
        let each_bit = |bits: u8| (0..8).filter(move |bit| bits >> bit & 1 != 0);
        calls.extend(each_bit(self.bits & !bits).map(|bit| (0xe0 + bit, false)));
        calls.extend(each_bit(bits & !self.bits).map(|bit| (0xe0 + bit, true)));
        let new = keys.iter().filter(|key| !self.keys.contains(key));
        calls.extend(new.map(|key| (*key, true)));
        *self = Self { bits, keys };
        calls
    }
}

/// Returns whether these calls are right for these reports. Each part of them begins with a
/// device that holds no key, and ends with one that lets go of all.
fn fit(calls: &[(u8, bool)], parts: &[Vec<Vec<u8>>]) -> bool {
    let Some((part, others)) = parts.split_first() else {
        return calls.is_empty();
    };
    // The driver can have given the device up at the moment when the last report arrived.
    (part.len() - 1..=part.len()).any(|count| {
        let mut held = Held::default();
        let reports = part[..count].iter();
        let mut expected: Vec<_> = reports.flat_map(|report| held.read(report)).collect();
        expected.extend(held.read(&[0; 8]));
        calls
            .strip_prefix(&expected[..])
            .is_some_and(|calls| fit(calls, others))
    })
}

/// Takes the repetitions out of all calls, and checks them. What remains are changes.
fn take_changes(keys: &[(u64, u8, bool)], starts: &[usize], has_crash: bool) -> Vec<(u8, bool)> {
    let mut changes = Vec::new();
    let mut down = Vec::new();
    // The key that comes again, and when that is possible.
    let mut last = None;
    // The keys with a bit that a new server hears of.
    let mut told = Vec::new();
    let mut is_new = true;
    for (number, (time, usage, is_down)) in keys.iter().enumerate() {
        if starts.contains(&number) {
            is_new = true;
            told.clear();
        }
        let is_bit = *usage >= 0xe0;
        if !is_down {
            assert!(down.contains(usage), "{usage} is not down");
            down.retain(|key| key != usage);
            if last.is_some_and(|(key, _)| key == *usage) {
                last = None;
            }
        } else if !down.contains(usage) {
            down.push(*usage);
            last = (!is_bit).then_some((*usage, time + 499_000));
        } else if is_bit {
            assert!(is_new && !told.contains(usage), "{usage} comes twice");
            told.push(*usage);
            continue;
        } else {
            let (key, due) = last.expect("no key may come again");
            assert_eq!(key, *usage, "another key comes again");
            assert!(*time >= due, "it comes too early");
            // 40 ms after the last one should have come. If that is over too, 40 ms from now on.
            // After a crash of the clock, nobody but the driver knows when that was.
            let next = match due + 40_000 {
                next if next > *time => next,
                // The first time can begin with the end of an alarm, and so up to 10 ms later than
                // the key arrives. Then the driver expects each repetition later than this test.
                next if time - next < 12_000 => time - 100,
                // It can be right after this one, so only the order is certain.
                _ if has_crash => time - 100,
                _ => time + 39_000,
            };
            last = Some((key, next));
            is_new = false;
            continue;
        }
        if is_new && *usage < 0xe0 {
            let bits = down.iter().filter(|key| **key >= 0xe0);
            assert!(
                bits.clone().count() <= told.len() + number,
                "a key is missing"
            );
        }
        is_new = false;
        changes.push((*usage, *is_down));
    }
    changes
}

/// Compares all calls with the reports.
fn compare(computer: &Computer, has_crash: bool) {
    let world = computer.world.get();
    let changes = take_changes(&world.keys, &world.starts, has_crash);
    for (number, way) in WAYS.iter().enumerate() {
        let first = first_key(number);
        let is_here = |key: u8| {
            (first..first + 10).contains(&key) || (number < 8 && key == 0xe0 + number as u8)
        };
        let calls = changes.iter().copied();
        let calls: Vec<_> = calls.filter(|(key, _)| is_here(*key)).collect();
        // A new part begins with each device, and with each reset.
        let mut parts: BTreeMap<(u64, usize), Vec<Vec<u8>>> = BTreeMap::new();
        for (from, part, report) in &world.paper.reports {
            let has_hub = report.len() < 8;
            if from[..] == **way && !has_hub {
                parts.entry(*part).or_default().push(report.clone());
            }
        }
        let parts: Vec<_> = parts.into_values().collect();
        assert!(
            fit(&calls, &parts),
            "{way:?}: {calls:?} is wrong for {parts:?}"
        );
    }
}

/// While the first key comes again, another one takes its place. With these times, an alarm comes
/// at the moment when the driver works.
#[test]
fn an_alarm_can_come_while_the_driver_works() {
    for time in 0..200 {
        for tick in 1..4 {
            let mut computer = Computer::with(Build::default(), |world| world.is_steady = false);
            computer.world.get().tick = tick;
            act(&mut computer, &Step::Plug(1, Kind::FastKeyboard));
            computer.wait(500);
            act(&mut computer, &Step::Press(1, 2, false));
            computer.wait(5);
            computer.world.get().after(5_000 + 5 * time, |world| {
                let device = world.paper.device(WAYS[1]).unwrap();
                device
                    .reports
                    .push_back(vec![0, 0, first_key(1), 0, 0, 0, 0, 0]);
            });
            computer.wait(700);
            computer.pull(&[6]);
            computer.wait(500);
            compare(&computer, true);
        }
    }
}

/// A hub says that it has more ports than there are, and refuses every request about them.
#[test]
fn a_hub_can_have_fewer_ports_than_it_says() {
    let lie = Trick::Lie(vec![7, 41, 5, 0, 0, 0, 0]);
    let steps = [
        Step::Plug(1, Kind::Hub(Speed::High)),
        Step::Trick(1, 6, lie),
    ];
    for has_disks in [false, true] {
        run(Build::default(), false, has_disks, &steps);
    }
}

/// A key comes again while the driver sleeps, right before or after the next time.
#[test]
fn a_driver_can_sleep_until_the_next_repetition() {
    for time in 35..60 {
        let keyboard = Kind::Keyboard;
        let steps = [
            Step::Plug(1, keyboard),
            Step::Wait(216),
            Step::Plug(0, keyboard),
            Step::Wait(6),
            Step::Press(1, 1, false),
            Step::Wait(544),
            Step::Sleep(time),
        ];
        run(Build::default(), true, false, &steps);
    }
}

/// The same, after a crash of the clock. The next time can come right after a late repetition, because
/// each one is measured from when the last one should have come.
#[test]
fn a_late_repetition_can_come_right_before_the_next_one() {
    // The gap can be shorter than 1 ms, so the steps are shorter too.
    for time in (20_000..100_000).step_by(170) {
        let mut computer = Computer::with(Build::default(), |world| world.is_steady = true);
        act(&mut computer, &Step::Plug(1, Kind::Keyboard));
        computer.wait(500);
        act(&mut computer, &Step::Press(1, 1, false));
        computer.wait(700);
        act(&mut computer, &Step::ClockEnds(100));
        computer.wait(500);
        {
            let mut world = computer.world.get();
            let end = world.now + time;
            world.pass_to(end);
        }
        computer.wait(300);
        computer.pull(&[6]);
        computer.wait(500);
        compare(&computer, true);
    }
}

/// Returns how many sticks there are, and checks that none of them has taken a packet for a
/// repetition.
fn count_sticks(computer: &Computer) -> usize {
    let mut world = computer.world.get();
    let is_stick = |way: &&&[u8]| {
        let device = world.paper.device(way);
        let stick = device.and_then(|device| device.stick.as_ref());
        assert!(stick.is_none_or(|stick| stick.lost == 0));
        stick.is_some()
    };
    WAYS.iter().filter(is_stick).count()
}

/// Returns the ways of all keyboards.
fn keyboards(computer: &Computer) -> Vec<Way> {
    let mut world = computer.world.get();
    let ways = WAYS.iter().map(|way| way.to_vec());
    let is_keyboard = |way: &Way| {
        let device = world.paper.device(way);
        device.is_some_and(|device| device.interface.is_some())
    };
    ways.filter(is_keyboard).collect()
}

fn run(build: Build, is_steady: bool, has_disks: bool, steps: &[Step]) {
    let change = |world: &mut World| {
        world.is_steady = is_steady;
        world.server.start();
        world.disks.start();
        for (server, seed) in [(&mut world.server, 0), (&mut world.disks, 1_000)] {
            server.script = Some(steps.len() as u64 + seed);
            server.due = Some(0);
        }
        world.disks.passes_on = true;
    };
    let mut computer = if has_disks {
        Computer::with_disks(build, change)
    } else {
        Computer::with(build, change)
    };
    let mut can_fail = false;
    for step in steps {
        can_fail |= act(&mut computer, step);
        let can_miss = matches!(step, Step::Sleep(_) | Step::Trick(.., Trick::Lie(_)));
        computer.world.get().can_miss |= can_miss;
        assert_eq!(computer.end, None);
        count_sticks(&computer);
    }
    let mut world = computer.world.get();
    world.paper.command_tricks.clear();
    // From now on, a stick is at one server or the other, and not on its way.
    world.disks.passes_on = false;
    drop(world);
    computer.wait(if can_fail { 40_000 } else { 9_000 });
    assert_eq!(computer.end, None);
    let there = keyboards(&computer);
    let sticks = count_sticks(&computer);
    let is_alone = |step: &Step| matches!(step, Step::ServerEnds(_) | Step::Fault(..));
    if !can_fail && !steps.iter().any(is_alone) {
        // Every stick is at one server, and each server gets its orders done.
        for service in Service::ALL {
            computer.world.get().server_of(service).done.clear();
        }
        let count = |world: &World| world.server.known.len() + world.disks.known.len();
        assert_eq!(count(&computer.world.get()), sticks);
        let has_some = {
            let world = computer.world.get();
            [&world.disks, &world.server].map(|server| !server.known.is_empty())
        };
        computer.wait(2_000);
        for (service, has_some) in Service::ALL.into_iter().zip(has_some) {
            let mut world = computer.world.get();
            let server = world.server_of(service);
            let done = &server.done;
            // The last stick of `usb-disks` can be passed on, and then it does nothing any more.
            assert!(!done.is_empty() || !has_some || server.known.is_empty());
            assert!(
                done.iter()
                    .all(|done| done.bytes != 0 || done.data.is_empty())
            );
        }
    }
    if !can_fail {
        // Every keyboard works.
        for way in &there {
            let mut world = computer.world.get();
            let number = WAYS.iter().position(|other| other == way).unwrap();
            let mut report = vec![0; 8];
            report[2] = first_key(number);
            let count = world.paper.reports.len();
            world
                .paper
                .device(way)
                .unwrap()
                .reports
                .push_back(report.clone());
            world
                .paper
                .device(way)
                .unwrap()
                .reports
                .push_back(vec![0; 8]);
            drop(world);
            computer.wait(100);
            let world = computer.world.get();
            assert_eq!(
                world.paper.reports.len(),
                count + 2,
                "{way:?} does not work"
            );
        }
    }
    // Everything goes.
    for port in 5..9 {
        if computer.world.get().paper.device(&[port]).is_some() {
            computer.pull(&[port]);
        }
    }
    computer.wait(10_000);
    assert_eq!(computer.world.get().paper.count_slots(), 0);
    let is_crash = |step: &Step| matches!(step, Step::ClockEnds(_));
    // The driver can also be late without knowing it, if its counter stands still.
    compare(&computer, !is_steady || steps.iter().any(is_crash));
    // And the driver is as good as new.
    computer.plug(&[5], Device::hub(Speed::High, 4));
    computer.plug(&[5, 3], Device::keyboard());
    computer.plug(&[8], Device::keyboard());
    let clear = |server: &mut Server| server.done.clear();
    clear(&mut computer.world.get().server);
    clear(&mut computer.world.get().disks);
    computer.plug(&[7], Device::stick());
    computer.wait(2_000);
    // The server can have been away for 3 seconds.
    {
        let world = computer.world.get();
        let both = [&world.server, &world.disks];
        assert_eq!(
            both.map(|server| server.known.len()).iter().sum::<usize>(),
            1
        );
        assert!(both.iter().any(|server| !server.done.is_empty()));
        // `World::check_looked` has seen whether that was right.
        assert!(world.disks.looked.len() <= 1);
    }
    computer.try_keyboard(&[5, 3]);
    computer.try_keyboard(&[8]);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 192, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn every_key_arrives_once(
        build in build(),
        is_steady in any::<bool>(),
        has_disks in any::<bool>(),
        steps in vec(quiet_step(), 1..70),
    ) {
        run(build, is_steady, has_disks, &steps);
    }

    #[test]
    fn everything_can_go_wrong(
        build in build(),
        is_steady in any::<bool>(),
        has_disks in any::<bool>(),
        steps in vec(step(), 1..70),
    ) {
        run(build, is_steady, has_disks, &steps);
    }
}

/// What comes and goes while the driver has not said yet that it has looked at everything.
#[derive(Clone, Copy, Debug)]
enum Guest {
    /// A stick at the half for USB 2 or USB 3.
    Stick(bool),
    /// A stick of USB 3 whose connection fails so often.
    Broken(usize),
    /// One that trains its connection for long.
    Slow,
    /// One whose requests all hang or fail from this one on.
    Failing(bool, usize, bool),
    Keyboard,
    Printer,
    /// A keyboard with storage, or storage that the driver does not know.
    Storage(bool),
    /// A keyboard or another device with so many configurations more. The last one has so many bytes.
    /// The request with this number hangs or fails.
    Phone(bool, usize, usize, Option<(usize, bool)>),
    /// A hub of USB 2 with a stick, which comes after so many milliseconds.
    Hub(u64),
    /// A hub of USB 3. Its other half comes after so many milliseconds, or never.
    FastHub(Option<u64>),
    /// Nothing. Whatever was there is gone.
    Nothing,
}

fn guest() -> impl Strategy<Value = Guest> {
    let time = 0..1_300_u64;
    prop_oneof![
        4 => any::<bool>().prop_map(Guest::Stick),
        2 => (1..5_usize).prop_map(Guest::Broken),
        1 => Just(Guest::Slow),
        3 => (any::<bool>(), 0..6_usize, any::<bool>())
            .prop_map(|(is_fast, from, hangs)| Guest::Failing(is_fast, from, hangs)),
        1 => Just(Guest::Keyboard),
        1 => Just(Guest::Printer),
        1 => any::<bool>().prop_map(Guest::Storage),
        3 => (
            any::<bool>(),
            0..10_usize,
            prop_oneof![4 => Just(25_usize), 2 => 27..16_385_usize, 1 => Just(16_385)],
            prop::option::weighted(0.3, (5..20_usize, any::<bool>())),
        )
            .prop_map(|(is_keyboard, count, size, trick)| {
                Guest::Phone(is_keyboard, count, size, trick)
            }),
        2 => time.clone().prop_map(Guest::Hub),
        2 => prop::option::weighted(0.8, time).prop_map(Guest::FastHub),
        9 => Just(Guest::Nothing),
    ]
}

/// Lets a guest come to a hole in the case, which is a port of USB 3 and one of USB 2.
fn welcome(world: &mut World, hole: u8, model: u16, guest: Guest) {
    let [fast, slow] = [hole, hole + 4];
    let stick = |is_fast: bool| {
        let speed = if is_fast { Speed::Super } else { Speed::High };
        let mut device = Device::stick_with(speed, [1, 2], 0);
        device.description[10..12].copy_from_slice(&model.to_le_bytes());
        device
    };
    let trained = |trainings: Vec<Training>| {
        let mut device = stick(true);
        device.trainings = trainings.into();
        device
    };
    // One hole has room for one device.
    for port in [fast, slow] {
        if world.paper.device(&[port]).is_some() {
            world.paper.plug(&[port], None);
        }
    }
    let device = match guest {
        Guest::Nothing => return,
        Guest::Stick(is_fast) => stick(is_fast),
        Guest::Broken(count) => trained(vec![Training::Compliance; count]),
        Guest::Slow => trained(vec![Training::Slow; 9]),
        Guest::Failing(is_fast, from, hangs) => {
            let mut device = stick(is_fast);
            let trick = if hangs { Trick::Never } else { Trick::Stall };
            let tricks = (from..from + 100).map(|number| (number, trick.clone()));
            device.tricks.extend(tricks);
            device
        }
        Guest::Keyboard => Device::keyboard(),
        Guest::Printer => Device::printer(),
        Guest::Storage(true) => Device::keyboard_with_storage([8, 6, 0x50]),
        Guest::Storage(false) => Device::new_storage(),
        Guest::Phone(is_keyboard, count, size, trick) => {
            let mut last = Device::printer();
            last.stretch(size);
            let mut device = if is_keyboard {
                Device::keyboard()
            } else {
                Device::printer()
            };
            for _ in 0..count {
                device.add_configuration(&[&[9, 4, 0, 0, 0, 0xff, 0, 0, 0]]);
            }
            if let Some(more) = device.more.last_mut() {
                *more = last.configuration;
            }
            if let Some((request, hangs)) = trick {
                let trick = if hangs { Trick::Never } else { Trick::Stall };
                device.tricks.insert(request, trick);
            }
            device
        }
        Guest::Hub(time) => {
            let stick = stick(false);
            world.after(1_000 * time, move |world| {
                let hub = world.paper.device(&[slow]);
                let has_room =
                    hub.is_some_and(|hub| hub.port(2).is_some_and(|port| port.device.is_none()));
                if has_room {
                    world.paper.plug(&[slow, 2], Some(stick));
                }
            });
            Device::hub(Speed::High, 4)
        }
        Guest::FastHub(time) => {
            if let Some(time) = time {
                world.after(1_000 * time, move |world| {
                    let paper = &mut world.paper;
                    let hub = paper.device(&[fast]);
                    // Another guest can be there meanwhile.
                    if hub.is_some_and(|hub| hub.description[4] == 9)
                        && paper.device(&[slow]).is_none()
                    {
                        paper.plug(&[slow], Some(Device::hub(Speed::High, 4)));
                    }
                });
            }
            Device::fast_hub()
        }
    };
    let port = if device.speed.is_usb3() { fast } else { slow };
    world.paper.plug(&[port], Some(device));
}

/// Returns the ports whose devices the driver can never know well enough.
fn riddles(world: &mut World) -> Vec<u8> {
    let offers = [&world.disks, &world.server].map(|server| server.offers.clone());
    let offered: Vec<u16> = offers.iter().flatten().map(|(.., model)| *model).collect();
    let is_riddle = |port: &u8| {
        let half = *port > 4 || world.paper.device(&[port + 4]).is_some();
        let Some(device) = world.paper.device(&[*port]) else {
            return false;
        };
        if device.description[4] == 9 {
            return device.speed.is_usb3() && !half;
        }
        let model = u16::from_le_bytes([device.description[10], device.description[11]]);
        if device.stick.is_none() {
            return device.can_have_storage();
        }
        let is_fast = device.speed.is_usb3();
        // A connection that fails has no event, so the driver need not know of the device.
        let is_connected = !is_fast || world.paper.link(*port) == 0;
        is_connected && !offered.contains(&model)
    };
    (1..=8).filter(is_riddle).collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, failure_persistence: None, ..ProptestConfig::default() })]

    /// Devices leave and come back at any moment, also at the other half of their port, while the
    /// driver still looks. `World::check_looked` sees whether it calls `looked` too early.
    #[test]
    fn guests_can_come_and_go_before_the_driver_has_looked(
        is_steady in any::<bool>(),
        guests in vec((1..5_u8, 0..1_300_000_u64, guest()), 1..14),
    ) {
        let mut computer = Computer::with_disks(Build::default(), |world| {
            world.is_steady = is_steady;
        });
        for (model, (hole, time, guest)) in (1..).zip(guests) {
            computer.world.get().after(time, move |world| welcome(world, hole, model, guest));
            computer.wait(time / 1_000 + 1);
            prop_assert_eq!(computer.end, None);
        }
        computer.wait(40_000);
        prop_assert_eq!(computer.end, None);
        let mut world = computer.world.get();
        let riddles = riddles(&mut world);
        let has_looked = !world.disks.looked.is_empty();
        prop_assert!(has_looked || !riddles.is_empty(), "nothing is open: {:?}", world.log);
        if !has_looked {
            // "The log says which port it is, and why."
            for port in riddles {
                let start = format!("WARN usb/1: port {port}: ");
                let is_there = world.log.iter().any(|(_, line)| line.starts_with(&start));
                prop_assert!(is_there, "port {port} is missing: {:?}", world.log);
            }
        }
    }
}
