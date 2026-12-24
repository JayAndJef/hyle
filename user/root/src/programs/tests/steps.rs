//! What the library does in which step. The specification leaves this open, and
//! `docs/design/root.md` says it. What the specification promises is in `families.rs`.

use std::format;
use std::vec;

use super::*;

/// Does one step, and returns what has happened.
fn step(world: &mut World) -> Vec<Event> {
    world.step();
    world.events.clone()
}

/// Does all steps that are left, and returns what has happened in each.
fn rest(world: &mut World) -> Vec<Vec<Event>> {
    let mut steps = vec![];
    while world.subject.work_priority().is_some() {
        steps.push(step(world));
        assert!(steps.len() < 10_000, "this never ends");
    }
    steps
}

/// Returns which Threads were destroyed, in this order.
fn stopped(steps: &[Vec<Event>]) -> Vec<u64> {
    let threads = steps.iter().flatten().filter_map(|event| match event {
        Event::StopThread(program) => Some(*program),
        _ => None,
    });
    threads.collect()
}

/// A computer with places and RAM for this many programs, and some more.
fn for_programs(count: u64) -> World<'static> {
    World::on(computer(count * 84, count * 80 + 5000))
}

/// The root program calls `end_all` after each message, and stops if it returns something.
#[test]
fn nobody_runs_after_the_end_of_init() {
    let mut world = World::in_steps();
    let creator = world.spawn(1, &[]);
    assert_eq!(creator, 2);
    let large = world.spawn_with(1, 500);
    world.spawn_with(large, 100);
    // New, and already ending.
    world.child(1);
    let ending = world.child(1);
    world.ok(1, stop(ending));
    let before = world.seen();
    assert_eq!(world.subject.end_all(), None);
    assert_eq!(world.seen(), before);
    assert_eq!(before.threads.len(), 5);
    world.crash(1);
    let ending = world.subject.end_all();
    assert!(ending.is_some());
    assert_eq!(ending, world.subject.init_ending());
    world.take_events();
    world.check(true);
    assert!(world.seen().threads.is_empty());
    assert!(!world.step() && world.events.is_empty());
}

#[test]
fn everybody_is_gone_before_its_creator() {
    let mut world = World::in_steps();
    // 2 creates 3 and 4, 3 creates 5, 4 creates 6 and 7. The last one never begins.
    let first = world.spawn_with(1, 5000);
    assert_eq!(first, 2);
    for (creator, limit) in [(2, 1000), (2, 1000), (3, 100), (4, 100)] {
        world.spawn_with(creator, limit);
    }
    assert_eq!(world.child_with(4, 100), 7);
    world.ok(1, stop(2));
    // The first one stops before `stop` has its answer.
    let answer = Event::Answer(1, Message::success([0; 4]), None);
    assert_eq!(world.events, [Event::StopThread(2), answer]);

    let steps = rest(&mut world);
    assert_eq!(stopped(&steps), [3, 4, 5, 6, 7]);
    let last_stop = steps
        .iter()
        .rposition(|step| !stopped(core::slice::from_ref(step)).is_empty());
    let is_cleaning = |step: &Vec<Event>| step.iter().any(|e| matches!(e, Event::TakeRoot(_)));
    let first_cleaning = steps.iter().position(is_cleaning);
    assert!(last_stop < first_cleaning, "{steps:?}");

    let freed = steps.iter().flatten().filter_map(|event| match event {
        Event::FreeMemory(program) => Some(*program),
        _ => None,
    });
    let freed: Vec<u64> = freed.collect();
    let position = |program| freed.iter().position(|other| *other == program).unwrap();
    for (child, creator) in [(3, 2), (4, 2), (5, 3), (6, 4), (7, 4)] {
        assert!(position(child) < position(creator), "{freed:?}");
    }
}

#[test]
fn others_are_served_between_two_steps() {
    let mut world = World::in_steps();
    let names = [(Permission::Offer, "echo")];
    // With 512 Pages, its end takes some steps.
    let server = world.spawn_large(1, 1000, &names);
    world.ok(server, offer("echo"));
    for _ in 0..2 {
        let request = MemoryRequest::Map {
            place: protocol::memory::Place::Any(protocol::memory::Pages::new(256).unwrap()),
            access: protocol::memory::Access::ReadWrite,
        };
        let [address, ..] = world.memory(server, request).unwrap();
        for page in 0..256 {
            world.fault(server, [14, address + page * 4096, 6, START]);
        }
    }
    let client = world.client("echo");
    let other = world.spawn(1, &names);
    world.ok(client, watch(server));
    world.ok(1, stop(server));
    let mut found_free = 0;
    let mut steps = 0;
    while world.subject.work_priority().is_some() {
        // The result comes only at the end.
        world.kept(1, wait(server));
        // The name is free as soon as the service has ended.
        if let Some(Ok(_)) = world.ask(other, offer("echo")) {
            found_free = steps;
            assert!(!world.seen().endpoints.contains(&server));
            world.ok(client, connect("echo"));
        }
        // Whoever is ending can neither be watched nor stopped again.
        // This also ends the kept request of `init`.
        assert_eq!(world.ask(1, watch(server)), Some(Err(Error::NotFound)));
        assert_eq!(world.ok(1, stop(server)), Answer::Stop);
        world.step();
        steps += 1;
    }
    // Long before its memory is free.
    assert!(found_free > 0 && found_free + 3 < steps);
    assert_eq!(world.news(client), [server]);
    world.ok(1, wait(server));
}

#[test]
fn programs_that_end_by_themselves_end_once() {
    // The child ends first, and its creator before the child is gone.
    for steps in 0..12 {
        let mut world = World::in_steps();
        let before = world.seen().free;
        let creator = world.spawn_large(1, 500, &[]);
        let child = world.spawn(creator, &[]);
        let done = world.spawn(creator, &[]);
        world.ok(creator, stop(done));
        world.settle();
        world.ok(creator, stop(child));
        for _ in 0..steps {
            world.step();
        }
        world.ok(1, stop(creator));
        world.settle();
        world.ok(1, wait(creator));
        assert!(world.seen().memory.iter().eq([&1]), "after {steps} steps");
        assert_eq!(world.seen().free, before);
        assert_eq!(world.usage(1), (INIT_PAGES, 0));
    }
}

#[test]
fn the_work_has_the_priority_of_the_creator_that_waits() {
    let mut world = World::in_steps();
    let priority = |world: &World| world.subject.work_priority();
    assert_eq!(priority(&world), None);
    world.ok(1, create(1000, 30));
    world.ok(1, create(1000, 20));
    let (high, low) = (2, 3);
    for creator in [high, low] {
        world.ok(1, begin(creator));
        world.ok(creator, create(100, 5));
        world.ok(creator, create(100, 5));
    }
    let (of_high, of_low) = (4, 6);
    world.ok(low, stop(of_low));
    assert_eq!(priority(&world), Some(20));
    world.ok(high, stop(of_high));
    assert_eq!(priority(&world), Some(30));
    // `init` waits for this family.
    world.ok(1, stop(low));
    assert_eq!(priority(&world), Some(62));
    rest(&mut world);
    assert_eq!(priority(&world), None);
    // If the library goes on after the end of `init`, that has the priority of `init`.
    world.exit(1, 0);
    assert_eq!(priority(&world), Some(62));
    rest(&mut world);
    assert!(world.seen().memory.is_empty());
}

#[test]
fn one_step_answers_64_clients_of_a_new_service() {
    let mut world = for_programs(110);
    let clients: Vec<u64> = (0..100)
        .map(|_| world.spawn_large(1, 80, &[(Permission::Connect, "late")]))
        .collect();
    // They come in another order than that of their numbers.
    let mut order = clients.clone();
    order.rotate_left(30);
    for client in &order {
        world.kept(*client, connect_later("late"));
    }
    world.is_patient = false;
    world.ok(1, create(100, 30));
    let server = clients[99] + 1;
    for text in ["late", "other"] {
        world.ok(1, allow(server, Permission::Offer, text));
    }
    world.ok(1, begin(server));
    world.ok(server, offer("late"));
    // The server and the first 64, in the order in which they came.
    let answers = |world: &World| -> Vec<u64> {
        let events = world.events.iter();
        let answers = events.filter_map(|event| match event {
            Event::Answer(program, ..) => Some(*program),
            _ => None,
        });
        answers.collect()
    };
    let answered = answers(&world);
    assert_eq!(answered[..64], order[..64]);
    assert_eq!(answered[64..], [server]);
    assert_eq!(world.subject.work_priority(), Some(30));

    // Another service of the same server waits for its turn.
    world.ok(server, offer("other"));
    // Whoever asks now does not have to wait.
    world.ok(order[99], connect_later("late"));
    world.step();
    assert_eq!(answers(&world), order[64..99]);
    rest(&mut world);
    assert!(world.open.is_empty());
}

#[test]
fn a_server_can_end_while_clients_still_wait_for_an_answer() {
    let mut world = for_programs(80);
    for _ in 0..70 {
        let client = world.spawn_large(1, 80, &[(Permission::Connect, "late")]);
        world.kept(client, connect_later("late"));
    }
    let server = world.spawn(1, &[(Permission::Offer, "late")]);
    world.is_patient = false;
    world.ok(server, offer("late"));
    assert_eq!(world.open.len(), 6);
    world.ok(1, stop(server));
    rest(&mut world);
    // The service lived until its server was cleaned up.
    assert!(world.open.is_empty());
    assert!(world.seen().connections.is_empty());
}

#[test]
fn many_watchers_and_clients_take_several_steps() {
    let mut world = for_programs(110);
    let server = world.server("echo");
    let clients: Vec<u64> = (0..100)
        .map(|_| {
            let client = world.spawn_large(1, 80, &[(Permission::Connect, "echo")]);
            world.ok(client, connect("echo"));
            world.ok(client, watch(server));
            world.listen_with(client, client);
            client
        })
        .collect();
    world.is_patient = false;
    world.ok(1, stop(server));
    let steps = rest(&mut world);
    let signals = steps.iter().map(|step| {
        let is_signal = |event: &&Event| matches!(event, Event::Signal { .. });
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
    let mut world = for_programs(110);
    let texts: Vec<_> = (0..16).map(|index| format!("s{index}")).collect();
    let creator = world.child_with(1, 90 * 80);
    for text in &texts {
        world.server(text);
        world.ok(1, allow(creator, Permission::Connect, text));
    }
    world.ok(1, begin(creator));
    for text in &texts {
        world.ok(creator, connect(text));
    }
    for _ in 0..80 {
        world.child_with(creator, 80);
    }
    world.listen_with(creator, creator);
    world.is_patient = false;
    world.ok(1, stop(creator));
    // Its connections, the Endpoint of the root program and the Notification.
    let steps = rest(&mut world);
    assert_eq!(steps.iter().map(Vec::len).max(), Some(16 + 2));
    assert_eq!(world.seen().memory.len(), 17);
}

/// How many steps the end of a chain of `depth` programs takes, while a helper outside the
/// family makes small programs and stops them all the time, up to `others` at once.
fn steps_of_a_chain(depth: u64, others: u64) -> u64 {
    let mut world = World::in_steps();
    let mut creator = 1;
    let mut first = None;
    for level in 0..depth {
        creator = world.spawn_with(creator, 80 * (depth - level));
        first.get_or_insert(creator);
    }
    let first = first.unwrap();
    let helper = world.spawn_with(1, 80 * (others + 1));
    world.ok(1, stop(first));
    world.kept(1, wait(first));
    let mut ending = std::collections::VecDeque::new();
    let mut steps = 0;
    while world.open.contains(&1) {
        world.step();
        steps += 1;
        // The helper is much faster than the cleaning.
        for _ in 0..2 {
            if others == 0 {
                break;
            }
            if let Some(Ok(Answer::Create { program })) = world.ask(helper, create(80, 0)) {
                world.ok(helper, stop(program.get()));
                ending.push_back(program.get());
            }
            // It takes the results away, so that it can always make another one.
            if let Some(child) = ending.front().copied()
                && world.ask(helper, wait(child)).is_some()
            {
                ending.pop_front();
            }
        }
    }
    steps
}

/// Otherwise somebody else could make the end of a family last as long as they want.
#[test]
fn a_helper_outside_a_family_hardly_delays_its_end() {
    for (depth, others) in [(10, 0), (20, 0), (10, 10), (20, 5), (5, 20), (20, 20)] {
        let steps = steps_of_a_chain(depth, others);
        let programs = depth + others;
        assert!(steps <= 8 * programs, "{depth} and {others}: {steps} steps");
    }
}

#[test]
fn one_step_looks_at_64_programs_of_one_creator() {
    // Programs that are ending already, and results that nobody has asked for.
    for (ending, results) in [(100, 0), (0, 100), (50, 50)] {
        let mut world = for_programs(110);
        let creator = world.spawn_with(1, 104 * 80);
        world.is_patient = true;
        for _ in 0..results {
            let child = world.child_with(creator, 80);
            world.ok(creator, stop(child));
        }
        world.is_patient = false;
        for _ in 0..ending {
            let child = world.child_with(creator, 80);
            world.ok(creator, stop(child));
        }
        world.ok(1, stop(creator));
        // `library.rs` counts how many others each step looks at.
        rest(&mut world);
        world.ok(1, wait(creator));
        assert!(world.seen().memory.iter().eq([&1]));
        assert_eq!(world.usage(1), (INIT_PAGES, 0));
    }
}

#[test]
fn one_step_forgets_64_clients() {
    let mut world = for_programs(110);
    let server = world.server("echo");
    for _ in 0..100 {
        let client = world.spawn_large(1, 80, &[(Permission::Connect, "echo")]);
        world.ok(client, connect("echo"));
    }
    world.is_patient = false;
    world.ok(1, stop(server));
    // `library.rs` counts how many others each step looks at.
    rest(&mut world);
    assert!(world.seen().connections.is_empty());
}
