//! Anything in any order, next to a small model that says what must come out.

use std::collections::VecDeque;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};

use crate::card::{ACCESS_PLATFORM, MAC, MTU, OTHERS, RECEIVE, SEND, STATUS, VERSION_1};
use crate::world::{Event, MS, Program, SECOND, Shared, packet};

/// One thing that happens. The driver works only at [`Op::Settle`] and [`Op::Pass`].
#[derive(Clone, Debug)]
enum Op {
    /// A packet of this length arrives at one of the places.
    Arrive(usize, usize),
    /// One that is too short.
    ArriveShort(usize),
    /// `net` wants to send one of this length, with any number in front.
    Send(usize),
    SendWrong(u16),
    /// The card sends one of those that wait.
    Finish(usize),
    FinishAll,
    Plug(bool),
    Interrupt,
    Signal,
    AtOnce(usize),
    EndNet,
    StartNet,
    Want(bool),
    Clock(bool),
    Settle,
    Pass(u64),
}

fn op() -> impl Strategy<Value = Op> {
    let length =
        prop_oneof![4 => 14..200_usize, 2 => 14..=590_usize, 1 => Just(14), 1 => Just(590)];
    prop_oneof![
        12 => (length.clone(), 0..64_usize).prop_map(|(length, place)| Op::Arrive(length, place)),
        2 => (0..14_usize).prop_map(Op::ArriveShort),
        12 => length.prop_map(Op::Send),
        2 => prop_oneof![0..14_u16, 1_515..=u16::MAX].prop_map(Op::SendWrong),
        8 => (0..64_usize).prop_map(Op::Finish),
        3 => Just(Op::FinishAll),
        3 => any::<bool>().prop_map(Op::Plug),
        1 => Just(Op::Interrupt),
        1 => Just(Op::Signal),
        1 => (1..=64_usize).prop_map(Op::AtOnce),
        1 => Just(Op::EndNet),
        3 => Just(Op::StartNet),
        1 => (0..4_u8).prop_map(|value| Op::Want(value != 0)),
        1 => (0..3_u8).prop_map(|value| Op::Clock(value != 0)),
        12 => Just(Op::Settle),
        3 => (0..1_500_u64).prop_map(Op::Pass),
    ]
}

/// What must be true, without anything about how.
#[derive(Default)]
struct Model {
    /// What must have arrived at the `net` that runs.
    arrived: Vec<Vec<u8>>,
    /// What waits at `net`, and what the card must have sent. Lengths that are wrong are `None`.
    waiting: VecDeque<Option<Vec<u8>>>,
    taken: Vec<Vec<u8>>,
    /// How many packets the card has.
    held: usize,
    size: usize,
    /// Since when all places are full and the cable is there.
    full_since: Option<u64>,
}

impl Model {
    /// The driver has worked, and `net` has its card.
    fn exchange(&mut self) {
        while self.held < self.size {
            match self.waiting.pop_front() {
                None => break,
                Some(None) => {}
                Some(Some(packet)) => {
                    self.taken.push(packet);
                    self.held += 1;
                }
            }
        }
    }
}

/// How the card is.
#[derive(Clone, Debug)]
struct Kind {
    sizes: [u16; 2],
    offers: u64,
    is_small: bool,
}

fn kind() -> impl Strategy<Value = Kind> {
    let size = prop::sample::select(vec![1_u16, 2, 4, 16, 64, 256]);
    let optional = [STATUS, MTU, ACCESS_PLATFORM, OTHERS];
    (size.clone(), size, vec(any::<bool>(), 4), any::<bool>()).prop_map(
        move |(receive, send, takes, is_small)| {
            let chosen = optional.iter().zip(takes);
            let chosen = chosen.filter(|(_, is_there)| *is_there);
            Kind {
                sizes: [receive, send],
                offers: chosen.fold(VERSION_1 | MAC, |all, (one, _)| all | one),
                is_small,
            }
        },
    )
}

/// Lets the driver work, and compares it with the model.
fn compare(world: &Shared, model: &mut Model) {
    let mut world = world.get();
    let now = world.now;
    let has_cable = world.card.has_cable || world.card.accepted & STATUS == 0;
    let is_known = world.connected().is_some_and(|net| net.known.is_some());
    if is_known {
        model.exchange();
        let net = world.connected().unwrap();
        assert!(net.got == model.arrived, "what has arrived");
        assert_eq!(
            net.waiting.len(),
            model.waiting.len(),
            "what waits at `net`"
        );
    }
    assert!(
        world.card.taken == model.taken,
        "what the card has got to send"
    );
    assert_eq!(world.card.held(SEND), model.held);
    assert_eq!(world.card.held(RECEIVE), world.card.size(RECEIVE));
    let is_full = model.held == model.size && has_cable;
    model.full_since = is_full.then(|| model.full_since.unwrap_or(now));
}

fn run(kind: Kind, ops: Vec<Op>) {
    let world = if kind.is_small {
        Shared::with(crate::card::Layout::small())
    } else {
        Shared::new()
    };
    {
        let mut card = world.card();
        card.sizes = kind.sizes;
        card.offers = kind.offers;
        card.mtu = 576;
        card.sends_at_once = false;
    }
    let mut program = Program::start(&world).unwrap();
    let mut model = Model {
        size: usize::from(kind.sizes[SEND].min(64)),
        ..Model::default()
    };
    let mut seed = 0_u8;
    let mut is_settled = true;
    let mut without_clock = 0;
    for op in ops {
        seed = seed.wrapping_add(1);
        // Whether something counts depends on when the driver hears of `net`, so nothing else
        // happens at the same time.
        if matches!(
            op,
            Op::EndNet | Op::StartNet | Op::Want(_) | Op::Settle | Op::Pass(_)
        ) {
            program.settle().unwrap();
            compare(&world, &mut model);
            is_settled = true;
        }
        let is_known = world
            .get()
            .connected()
            .is_some_and(|net| net.known.is_some());
        match op {
            Op::Arrive(length, place) => {
                let packet = packet(length, seed);
                let held = world.card().held(RECEIVE);
                if held > 0 {
                    world.card().arrive_at(place % held, &packet);
                    is_settled = false;
                    if is_known {
                        model.arrived.push(packet);
                    }
                }
            }
            Op::ArriveShort(length) => {
                let bytes = vec![0xdd; 12 + length];
                world
                    .card()
                    .write(0, &bytes, u32::try_from(12 + length).unwrap());
            }
            Op::Send(length) => {
                if let Some(net) = &mut world.get().net {
                    net.send(&packet(length, seed));
                    model.waiting.push_back(Some(packet(length, seed)));
                }
            }
            Op::SendWrong(length) => {
                if let Some(net) = &mut world.get().net {
                    net.send_with(length, &packet(100, seed));
                    model.waiting.push_back(None);
                }
            }
            Op::Finish(which) => {
                let held = world.card().held(SEND);
                if held > 0 {
                    world.card().send(which % held);
                    model.held -= 1;
                    model.full_since = None;
                }
            }
            Op::FinishAll => {
                while world.card().send(0) {}
                model.held = 0;
                model.full_since = None;
            }
            Op::Plug(has_cable) => {
                world.card().plug(has_cable);
                program.settle().unwrap();
                compare(&world, &mut model);
            }
            Op::Interrupt => world.card().interrupts = true,
            Op::Signal => {
                if let Some(net) = &mut world.get().net {
                    net.signals = true;
                }
            }
            Op::AtOnce(count) => {
                if let Some(net) = &mut world.get().net {
                    net.at_once = count;
                }
            }
            Op::EndNet => {
                world.get().end_net();
                model.arrived.clear();
                model.waiting.clear();
                program.settle().unwrap();
            }
            Op::StartNet => world.get().start_net(),
            Op::Want(wants) => {
                if let Some(net) = &mut world.get().net {
                    net.wants = wants;
                }
            }
            Op::Clock(has_clock) => {
                let event = if has_clock {
                    Event::StartClock
                } else {
                    Event::EndClock
                };
                world.get().happen(event);
            }
            Op::Settle => {}
            Op::Pass(milliseconds) => {
                assert!(is_settled);
                let time = milliseconds * MS;
                let now = world.get().now;
                // A full queue ends the driver, which another test looks at.
                let is_due = model
                    .full_since
                    .is_some_and(|since| now + time >= since + 4 * SECOND);
                if is_due {
                    while world.card().send(0) {}
                    model.held = 0;
                    model.full_since = None;
                    program.settle().unwrap();
                    compare(&world, &mut model);
                }
                // Another test looks at longer times without a clock.
                let has_clock = world.get().has_clock;
                without_clock = if has_clock { 0 } else { without_clock + time };
                if without_clock > 5 * SECOND {
                    world.get().happen(Event::StartClock);
                }
                program.pass(time).unwrap();
                compare(&world, &mut model);
            }
        }
    }
    finish(&world, &mut program, &mut model);
}

/// Afterwards everything gets through.
fn finish(world: &Shared, program: &mut Program, model: &mut Model) {
    program.settle().unwrap();
    compare(world, model);
    let has_net = world.get().net.is_some();
    if has_net {
        world.net().wants = true;
    }
    world.get().start_net();
    world.get().happen(Event::StartClock);
    // Two seconds at most: one until the driver connects, and one after an earlier refusal.
    for _ in 0..12 {
        while world.card().send(0) {}
        model.held = 0;
        model.full_since = None;
        program.settle().unwrap();
        compare(world, model);
        program.pass(200 * MS).unwrap();
        compare(world, model);
    }
    for _ in 0..200 {
        while world.card().send(0) {}
        model.held = 0;
        program.settle().unwrap();
        compare(world, model);
    }
    assert!(model.waiting.is_empty());
    assert_eq!(world.card().sent.len(), model.taken.len());
    let known = world.net().known.expect("`net` has no card");
    let has_cable = world.card().has_cable || world.card().accepted & STATUS == 0;
    assert_eq!(known.has_cable, has_cable);
    world.card().sends_at_once = true;
    program.check_traffic(1);
}

/// What a card can do that lies in everything that it writes.
#[derive(Clone, Debug)]
enum Lie {
    /// Writes an entry of a used ring: the queue, how far ahead, which place, and the length.
    Entry(usize, u16, u32, u32),
    /// The same with a place that it has.
    RightEntry(usize, u16, usize, u32),
    /// Counts so many entries, whatever stands there.
    Count(usize, u16),
    Scribble(u8),
    Quiet(bool),
    /// Writes into a place that it does not have any more, or not yet.
    Overwrite(usize, u8),
    Plug(bool),
    Send(usize),
    Settle,
}

fn lie() -> impl Strategy<Value = Lie> {
    let queue = 0..2_usize;
    let head = prop_oneof![6 => 0..8_u32, 1 => 8..70_u32, 1 => any::<u32>()];
    let edges = vec![0, 11, 12, 13, 25, 26, 1_525, 1_526, 1_527, u32::MAX];
    let length = prop_oneof![8 => 12..=1_526_u32, 1 => prop::sample::select(edges)];
    let right = (queue.clone(), 0..4_u16, 0..8_usize, 12..=1_526_u32);
    prop_oneof![
        1 => (queue.clone(), 0..4_u16, head, length)
            .prop_map(|(queue, ahead, head, length)| Lie::Entry(queue, ahead, head, length)),
        10 => right.prop_map(|(queue, ahead, which, length)| Lie::RightEntry(queue, ahead, which, length)),
        6 => (queue.clone(), prop_oneof![8 => Just(1), 1 => 0..9_u16, 1 => any::<u16>()])
            .prop_map(|(queue, more)| Lie::Count(queue, more)),
        1 => any::<u8>().prop_map(Lie::Scribble),
        1 => any::<bool>().prop_map(Lie::Quiet),
        2 => (0..8_usize, any::<u8>()).prop_map(|(place, junk)| Lie::Overwrite(place, junk)),
        1 => any::<bool>().prop_map(Lie::Plug),
        5 => (14..1_515_usize).prop_map(Lie::Send),
        5 => Just(Lie::Settle),
    ]
}

/// Lets a card lie. The driver must end exactly if the card has broken a rule, and take
/// everything else as it is.
fn run_lies(sizes: [u16; 2], lies: Vec<Lie>) {
    let world = Shared::new();
    world.card().sizes = sizes;
    world.card().sends_at_once = false;
    let mut program = Program::start(&world).unwrap();
    let all = world.card().places(RECEIVE);
    let mut expected = Vec::new();
    let mut is_broken = false;
    // What the card has said since the driver has looked. It does not take that back.
    let mut said = [0_u16; 2];
    let is_free = |said: &[u16; 2], queue: usize, ahead: u16| {
        said[queue].saturating_add(ahead) < sizes[queue]
    };
    for (seed, lie) in lies.into_iter().enumerate() {
        match lie {
            Lie::Entry(queue, ahead, ..) | Lie::RightEntry(queue, ahead, ..)
                if !is_free(&said, queue, ahead) => {}
            Lie::Entry(queue, ahead, head, length) => {
                world.card().put_entry(queue, ahead, head, length);
            }
            Lie::RightEntry(queue, ahead, which, length) => {
                let places = world.card().places(queue);
                if let Some(place) = places.get(which % places.len().max(1)) {
                    let length = if queue == SEND { 0 } else { length };
                    world
                        .card()
                        .put_entry(queue, ahead, place.head.into(), length);
                }
            }
            Lie::Count(queue, more) if !is_broken => {
                said[queue] = said[queue].saturating_add(more);
                let packets = world.card().publish(queue, more);
                is_broken |= packets.is_none();
                expected.extend(packets.into_iter().flatten());
            }
            Lie::Count(..) => {}
            Lie::Scribble(junk) => world.get().happen(Event::Scribble(junk)),
            Lie::Quiet(is_quiet) => world.card().quiet(is_quiet),
            Lie::Overwrite(place, junk) => {
                let place = all[place % all.len()].address;
                let has_it = world
                    .card()
                    .places(RECEIVE)
                    .iter()
                    .any(|held| held.address == place);
                // The driver may read the others at the next `Settle`, and can get anything then.
                if has_it {
                    world
                        .get()
                        .happen(Event::Overwrite(place, vec![junk; 1_526]));
                }
            }
            Lie::Plug(has_cable) => world.card().plug(has_cable),
            Lie::Send(length) => {
                world
                    .net()
                    .send(&packet(length, u8::try_from(seed % 256).unwrap()));
            }
            Lie::Settle => {
                said = [0; 2];
                world.card().interrupts = true;
                world.card().clear_flags();
                let end = program.settle();
                assert_eq!(end.is_err(), is_broken, "{end:?}");
                if is_broken {
                    return;
                }
                if world.card().looks_by_itself {
                    world.card().look(RECEIVE);
                    world.card().look(SEND);
                }
                let world = world.get();
                let net = world.net.as_ref().unwrap();
                assert!(net.got == expected, "what has arrived");
                assert!(net.given == world.card.taken, "what the card has got");
            }
        }
    }
}

fn config(seed: u64) -> Config {
    Config {
        cases: 250,
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(seed),
        max_shrink_iters: 3_000,
        ..Config::default()
    }
}

/// The same with other numbers, so that they run side by side.
macro_rules! random_tests {
    ($($name:ident: $seed:expr,)*) => {$(
        proptest! {
            #![proptest_config(config($seed))]

            #[test]
            fn $name(kind in kind(), ops in vec(op(), 1..400)) {
                run(kind, ops);
            }
        }
    )*};
}

macro_rules! random_lies {
    ($($name:ident: $seed:expr,)*) => {$(
        proptest! {
            #![proptest_config(config($seed))]

            #[test]
            fn $name(
                receive in prop::sample::select(vec![1_u16, 4, 8, 64]),
                send in prop::sample::select(vec![1_u16, 4, 8, 64]),
                lies in vec(lie(), 1..400),
            ) {
                run_lies([receive, send], lies);
            }
        }
    )*};
}

random_lies! {
    a_card_that_lies_at_random_1: 11,
    a_card_that_lies_at_random_2: 12,
    a_card_that_lies_at_random_3: 13,
    a_card_that_lies_at_random_4: 14,
}

random_tests! {
    anything_in_any_order_1: 1,
    anything_in_any_order_2: 2,
    anything_in_any_order_3: 3,
    anything_in_any_order_4: 4,
}
