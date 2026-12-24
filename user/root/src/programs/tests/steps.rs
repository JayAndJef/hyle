//! What happens between the steps in which a family ends, and how much one step does.

use std::format;
use std::vec;

use super::fake::Event;
use super::*;

fn stop(program: u64) -> Request {
    Request::Stop { program }
}

fn watch(program: u64) -> Request {
    Request::Watch { program }
}

/// A world in which work is left for the test.
fn lazy() -> World {
    let mut world = World::new();
    world.works_at_once = false;
    world
}

/// Does one step, and returns what has happened.
fn step(world: &mut World) -> Vec<Event> {
    world.answers.events.borrow_mut().clear();
    world.step();
    world.answers.events.borrow().clone()
}

/// Does all steps that are left, and returns what has happened in each.
fn rest(world: &mut World) -> Vec<Vec<Event>> {
    let mut steps = vec![];
    while world.programs.work_priority().is_some() {
        steps.push(step(world));
        assert!(steps.len() < 10_000, "this never ends");
    }
    steps
}

/// Returns which Threads were destroyed, by place, in this order.
fn stopped(steps: &[Vec<Event>]) -> Vec<usize> {
    let threads = steps.iter().flatten().filter_map(|event| match event {
        Event::DestroyThread(place) => Some(*place),
        _ => None,
    });
    threads.collect()
}

/// The root program calls `end_all` after each message, and stops if it returns something.
#[test]
fn nobody_runs_after_the_end_of_init() {
    let mut world = lazy();
    world.ok(1, create(1000, 10));
    world.ok(1, begin(2));
    world.ok(2, create(100, 10));
    world.ok(2, begin(3));
    // New, and already ending.
    world.ok(1, create(100, 10));
    world.ok(1, create(100, 10));
    world.ok(1, stop(5));
    assert_eq!(world.with(Programs::end_all), None);
    assert_eq!(world.machine.threads.len(), 4);
    world.fault(1, [6, 0, 0, START]);
    let ending = world.with(Programs::end_all);
    assert_eq!(ending, world.programs.init_ending());
    assert!(ending.is_some());
    assert_eq!(world.machine.threads.len(), 0);
    assert!(!world.step(), "something is left to do");
}

#[test]
fn a_family_stops_from_the_top_down_before_anything_is_taken_back() {
    let mut world = lazy();
    world.ok(1, create(5000, 10));
    world.ok(1, begin(2));
    // 2 creates 3 and 4, 3 creates 5, 4 creates 6 and 7. Their places are one less.
    for (creator, limit) in [(2, 1000), (2, 1000), (3, 100), (4, 100), (4, 100)] {
        world.ok(creator, create(limit, 10));
        let child = world.programs.next_number - 1;
        if child != 7 {
            world.ok(creator, begin(child));
        }
    }
    world.ok(1, stop(2));
    // The first one stops before `stop` has its answer.
    let events = world.answers.events.borrow().clone();
    assert_eq!(events, [Event::DestroyThread(1), Event::Answer(1)]);

    let steps = rest(&mut world);
    assert_eq!(stopped(&steps), [2, 3, 4, 5, 6]);
    let last_stop = steps
        .iter()
        .rposition(|step| !stopped(core::slice::from_ref(step)).is_empty());
    let is_cleaning = |step: &Vec<Event>| step.iter().any(|e| matches!(e, Event::TakeRoot(_)));
    let first_cleaning = steps.iter().position(is_cleaning);
    assert!(last_stop < first_cleaning, "{steps:?}");
    // One step stops one program.
    assert!(
        steps
            .iter()
            .all(|step| stopped(core::slice::from_ref(step)).len() <= 1)
    );

    // Everybody is gone before its creator.
    let freed = steps.iter().flatten().filter_map(|event| match event {
        Event::FreeMemory(place) => Some(*place),
        _ => None,
    });
    let freed: Vec<usize> = freed.collect();
    let position = |place| freed.iter().position(|other| *other == place).unwrap();
    for (child, creator) in [(2, 1), (3, 1), (4, 2), (5, 3), (6, 3)] {
        assert!(position(child) < position(creator), "{freed:?}");
    }
    world.ok(1, wait(2));
    assert_eq!(world.programs.table.iter().count(), 1);
}

#[test]
fn a_program_further_down_goes_on_until_its_turn() {
    let mut world = lazy();
    world.ok(1, create(5000, 10));
    world.ok(1, begin(2));
    world.ok(2, create(2000, 10));
    world.ok(2, begin(3));
    world.ok(1, stop(2));
    // It can still create a program, and that one ends too.
    world.ok(3, create(100, 10));
    world.ok(3, begin(4));
    // Its creator is gone for everybody.
    assert_eq!(world.ask(2, create(80, 0)), Some(Err(Error::Gone)));
    assert_eq!(step(&mut world), [Event::DestroyThread(2)]);
    assert_eq!(world.ask(3, create(80, 0)), Some(Err(Error::Gone)));
    world.ok(4, Request::NextGone);
    rest(&mut world);
    assert_eq!(world.ask(4, Request::NextGone), Some(Err(Error::Gone)));
    assert_eq!(world.memory.limits.len(), 1);
}

#[test]
fn others_are_served_between_two_steps() {
    let mut world = lazy();
    let names = [(Permission::Offer, "echo")];
    let server = world.spawn(1, &names);
    world.ok(server, offer("echo"));
    let client = world.client("echo");
    let other = world.spawn(1, &[(Permission::Offer, "echo")]);
    world.ok(client, watch(server));
    world.memory.steps.insert(1, 5);
    world.ok(1, stop(server));
    let mut found_free = false;
    while world.programs.work_priority().is_some() {
        // The result comes only at the end.
        world.kept(1, wait(server));
        // The name is free as soon as the service has ended.
        if let Some(Ok(_)) = world.ask(other, offer("echo")) {
            found_free = true;
            world.ok(client, connect("echo"));
        }
        // Whoever is ending can neither be watched nor stopped again.
        // This also ends the kept request of `init`.
        assert_eq!(world.ask(1, watch(server)), Some(Err(Error::NotFound)));
        assert_eq!(world.ok(1, stop(server)), Answer::Stop);
        step(&mut world);
    }
    assert!(found_free);
    assert_eq!(world.news(client), [server]);
    world.ok(1, wait(server));
}

#[test]
fn programs_that_end_by_themselves_end_once() {
    // The child ends first, and its creator before the child is gone.
    for steps in 0..12 {
        let mut world = lazy();
        let creator = world.spawn(1, &[]);
        let child = world.spawn(creator, &[]);
        let done = world.spawn(creator, &[]);
        world.ok(creator, stop(done));
        rest(&mut world);
        world.ok(creator, stop(child));
        for _ in 0..steps {
            step(&mut world);
        }
        world.ok(1, stop(creator));
        rest(&mut world);
        world.ok(1, wait(creator));
        assert_eq!(
            world.programs.table.iter().count(),
            1,
            "after {steps} steps"
        );
        assert_eq!(world.memory.free, PAGES - 80);
        assert_eq!(world.memory.given[&0], 0);
    }
}

#[test]
fn the_work_has_the_priority_of_the_creator_that_waits() {
    let mut world = lazy();
    assert_eq!(world.programs.work_priority(), None);
    world.ok(1, create(1000, 30));
    world.ok(1, create(1000, 20));
    let (high, low) = (2, 3);
    for creator in [high, low] {
        world.ok(1, begin(creator));
        world.ok(creator, create(100, 5));
        world.ok(creator, create(100, 5));
    }
    let (of_high, of_low) = (4, 6);
    let priority = |world: &World| world.programs.work_priority().map(Priority::get);
    world.ok(low, stop(of_low));
    assert_eq!(priority(&world), Some(20));
    world.ok(high, stop(of_high));
    assert_eq!(priority(&world), Some(30));
    // `init` waits for this family.
    world.ok(1, stop(low));
    assert_eq!(priority(&world), Some(62));
    rest(&mut world);
    assert_eq!(priority(&world), None);
}

#[test]
fn one_step_answers_64_clients_of_a_new_service() {
    let mut world = lazy();
    let clients: Vec<u64> = (0..100)
        .map(|_| world.spawn(1, &[(Permission::Connect, "late")]))
        .collect();
    for client in &clients {
        world.kept(*client, connect_later("late"));
    }
    world.ok(1, create(1000, 30));
    let server = world.programs.next_number - 1;
    for text in ["late", "other"] {
        world.ok(1, allow(server, Permission::Offer, text));
    }
    world.ok(1, begin(server));
    world.ok(server, offer("late"));
    // The server and the first 64, in the order in which they came.
    let answered: Vec<u64> = world.last.keys().copied().collect();
    assert_eq!(answered[..64], clients[..64]);
    assert_eq!(answered[64..], [server]);
    assert_eq!(world.programs.work_priority(), Priority::new(30));

    // Another service of the same server waits for its turn.
    world.ok(server, offer("other"));
    // Whoever asks now does not have to wait.
    world.ok(clients[99], connect_later("late"));
    let events = step(&mut world);
    assert_eq!(events.len(), 35);
    rest(&mut world);
    assert!(world.answers.open.is_empty());
}

#[test]
fn a_server_can_end_while_clients_still_wait_for_an_answer() {
    let mut world = lazy();
    for _ in 0..70 {
        let client = world.spawn(1, &[(Permission::Connect, "late")]);
        world.kept(client, connect_later("late"));
    }
    let server = world.spawn(1, &[(Permission::Offer, "late")]);
    world.ok(server, offer("late"));
    assert_eq!(world.answers.open.len(), 6);
    world.ok(1, stop(server));
    rest(&mut world);
    // The service lived until its server was cleaned up.
    assert!(world.answers.open.is_empty());
    assert!(world.machine.connections.is_empty());
}

#[test]
fn many_watchers_and_clients_take_several_steps() {
    let mut world = lazy();
    let server = world.server("echo");
    let clients: Vec<u64> = (0..100).map(|_| world.client("echo")).collect();
    for client in &clients {
        world.ok(*client, watch(server));
        world.listen_with(*client, *client);
    }
    world.ok(1, stop(server));
    let steps = rest(&mut world);
    let signals = steps.iter().map(|step| {
        let is_signal = |event: &&Event| matches!(event, Event::Signal(_));
        step.iter().filter(is_signal).count()
    });
    let signals: Vec<usize> = signals.filter(|count| *count > 0).collect();
    assert_eq!(signals, [64, 36]);
    for client in clients {
        assert_eq!(world.news(client), [server]);
    }
}

#[test]
fn no_step_does_much() {
    let mut world = lazy();
    let texts: Vec<_> = (0..16).map(|index| format!("s{index}")).collect();
    world.ok(1, create(150_000, 10));
    let creator = 2;
    for text in &texts {
        world.server(text);
        world.ok(1, allow(creator, Permission::Connect, text));
    }
    world.ok(1, begin(creator));
    for text in &texts {
        world.ok(creator, connect(text));
    }
    for _ in 0..80 {
        world.child(creator);
    }
    world.listen_with(creator, creator);
    world.ok(1, stop(creator));
    // Its connections, the Endpoint of the root program and the Notification.
    let steps = rest(&mut world);
    assert_eq!(steps.iter().map(Vec::len).max(), Some(16 + 2));
    assert_eq!(world.memory.limits.len(), 17);
}

#[test]
fn everything_can_be_cleaned_up_after_init_too() {
    let mut world = lazy();
    let creator = world.spawn(1, &[]);
    world.spawn(creator, &[]);
    world.child(1);
    world.fault(1, [6, 0, 0, START]);
    // The root program can stop here.
    assert!(world.programs.is_over());
    assert_eq!(world.programs.work_priority(), Some(Priority::INIT));
    rest(&mut world);
    assert_eq!(world.programs.table.iter().count(), 0);
    assert_eq!(world.memory.free, PAGES);
}

/// Sends random requests to both real servers, with random steps in between. Only the checks
/// after each message and each step say what is right, and not a model.
#[test]
fn random_families_leave_nothing_behind() {
    use crate::frames::ChunkNote;
    use crate::memory::FrameNote;

    const NAMES: [&str; 3] = ["a", "b", "c"];
    for seed in 0..if cfg!(miri) { 1 } else { 60 } {
        let mut dice: u64 = seed;
        // Returns a random number below `end`.
        let mut below = move |end: u64| {
            dice = dice
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963);
            (dice >> 33) % end
        };
        let sizes = memory::Sizes::new(500).unwrap();
        let mut chunks = vec![ChunkNote::EMPTY; sizes.chunks];
        let mut frames = vec![FrameNote::EMPTY; sizes.frames];
        let mut programs = vec![memory::Program::EMPTY; 128];
        let mut world = World::real(
            memory::Storage {
                chunks: &mut chunks,
                frames: &mut frames,
                programs: &mut programs,
            },
            false,
        );
        world.works_at_once = false;
        world.boot();
        for _ in 0..400 {
            let running = |(_, program): &(_, &Program)| program.state == State::Running;
            let programs = world.programs.table.iter().filter(running);
            let programs: Vec<u64> = programs.map(|(_, program)| program.number.get()).collect();
            let who = programs[usize::try_from(below(programs.len() as u64)).unwrap()];
            let other = 1 + below(world.programs.next_number);
            let text = NAMES[usize::try_from(below(3)).unwrap()];
            let page = 0x2000_0000_0000 + 4096 * below(600);
            let request = match below(24) {
                0..=3 => create(80 + below(400), below(11)),
                4 | 5 => begin(other),
                6 => allow(other, Permission::ConnectAndOffer, text),
                // `init` stays.
                7 if who != 1 => EXIT,
                8 | 9 => stop(other),
                10 => wait(other),
                11 => wait(0),
                12 => offer(text),
                13 => connect(text),
                14 => connect_later(text),
                15 => watch(other),
                16 => Request::Unwatch { program: other },
                17 => Request::NextGone,
                18 => NOTIFICATION,
                19 => {
                    world.next_notification += 1;
                    let notification = world.next_notification;
                    world.machine.owners.insert(notification, who);
                    let _ = world.listen(who, Some(Arrived::Notification(notification)));
                    continue;
                }
                20 => {
                    // `map`, and then a page fault there or somewhere else.
                    let words = [page, 1 + below(200), 3, 0];
                    let badge = Badge::Request(number(who));
                    let message = Message::request(protocol::memory::NUMBER, 16, words);
                    world.handle(badge, message, None);
                    // Without a range there, this ends the program. `init` stays.
                    if who != 1 || world.last[&who].0.label == 0 {
                        world.fault(who, [14, page, 6, START]);
                    }
                    continue;
                }
                21 => {
                    // `share`, and `map_shared` by the other one.
                    let words = [page, (1 + below(3)) | 3 << 32, other, 0];
                    let badge = Badge::Request(number(who));
                    let message = Message::request(protocol::memory::NUMBER, 18, words);
                    world.handle(badge, message, None);
                    let answer = world.last[&who].0;
                    if answer.label == 0 {
                        let words = [answer.words[0], 0, 0, 0];
                        let message = Message::request(protocol::memory::NUMBER, 19, words);
                        world.handle(Badge::Request(number(other)), message, None);
                    }
                    continue;
                }
                _ => {
                    world.step();
                    continue;
                }
            };
            let _ = world.ask(who, request);
        }
        // Everything ends, with the programs that `init` has not stopped before.
        let _ = world.ask(1, EXIT);
        while world.step() {}
        assert_eq!(world.programs.table.iter().count(), 0);
        assert_eq!(world.memory.free_pages(), 4 * 500);
    }
}
