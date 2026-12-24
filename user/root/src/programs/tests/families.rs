//! Families end as a whole, and in small steps.

use std::vec;

use super::*;

/// The most Pages that one step can free, with their PageTables and slots.
const STEP_PAGES: u64 = 256;

/// Makes a chain: each program has created the next one, and `first` is the first one.
/// The last one has 80 Pages.
fn chain(world: &mut World, first: u64, length: u64) -> Vec<u64> {
    let mut chain = vec![];
    let mut creator = first;
    for index in 0..length {
        creator = world.spawn_with(creator, 80 * (length - index));
        chain.push(creator);
    }
    chain
}

/// Does all steps, and lets `init` ask something after each. Returns how many Pages were
/// freed.
fn settle_politely(world: &mut World) -> u64 {
    let before = world.seen().free;
    let mut free = before;
    loop {
        let has_more = world.step();
        assert!(world.stopped().len() <= 1, "one step stops one program");
        let now = world.seen().free;
        assert!(now >= free && now - free <= STEP_PAGES, "{free} {now}");
        free = now;
        world.memory(1, MemoryRequest::Usage).unwrap();
        if !has_more {
            return free - before;
        }
    }
}

#[test]
fn a_step_without_work_does_nothing() {
    let mut world = World::in_steps();
    let idle = |world: &mut World| {
        let before = (world.subject.notes(), world.seen());
        for _ in 0..3 {
            assert!(!world.step());
            assert!(world.events.is_empty());
        }
        assert_eq!((world.subject.notes(), world.seen()), before);
    };
    idle(&mut world);
    let child = world.spawn(1, &[]);
    idle(&mut world);
    world.ok(1, stop(child));
    world.settle();
    idle(&mut world);
}

#[test]
fn wait_is_answered_when_the_whole_family_is_gone() {
    for wanted in [0, 2] {
        let mut world = World::in_steps();
        let family = chain(&mut world, 1, 5);
        assert_eq!(family[0], 2);
        world.kept(1, wait(wanted));
        world.crash(family[0]);
        let mut count = 0;
        while !world.last.contains_key(&1) {
            assert!(world.open.contains(&1));
            assert!(world.step() || world.last.contains_key(&1));
            count += 1;
        }
        // The first one stops at once. The others need a step for that, and all of them
        // another one at least.
        assert!(count >= 9, "{count}");
        let seen = world.seen();
        assert!(family.iter().all(|program| seen.has_nothing_of(*program)));
        assert_eq!(world.result(1, &wait(wanted)).0, family[0]);
        world.settle();
        // Nobody gets a result for the others.
        assert_eq!(world.refused(1, wait(0)), Error::NotFound);
        assert_eq!(world.usage(1), (INIT_PAGES, 0));
    }
}

#[test]
fn wait_during_an_ending_waits_for_its_end() {
    // After any number of steps.
    for count in 0..40 {
        let mut world = World::in_steps();
        let family = chain(&mut world, 1, 3);
        world.exit(family[0], 9);
        let mut has_more = true;
        for _ in 0..count {
            has_more = has_more && world.step();
        }
        let answer = world.ask(1, wait(family[0]));
        let is_gone = world.seen().has_nothing_of(family[2]);
        if answer.is_none() {
            assert!(has_more);
            world.settle();
        } else {
            assert!(is_gone && world.seen().memory.len() == 1);
        }
        let result = world.result(1, &wait(family[0]));
        assert_eq!(result, (family[0], Ending::Exited { code: 9 }));
    }
}

#[test]
fn everything_stops_before_anything_is_taken_back() {
    let mut world = World::in_steps();
    let first = world.spawn_with(1, 2000);
    let children = [
        world.spawn_with(first, 600),
        world.spawn_with(first, 600),
        world.child_with(first, 100),
    ];
    let mut family = vec![(first, 1)];
    family.extend(children.map(|child| (child, first)));
    for child in &children[..2] {
        for _ in 0..3 {
            family.push((world.spawn_with(*child, 100), *child));
        }
    }
    let stranger = world.spawn_with(1, 100);
    let before = world.seen();
    world.ok(1, stop(first));
    let mut stopped = world.stopped();
    assert_eq!(stopped, [first]);
    while stopped.len() < family.len() {
        assert!(world.step());
        // A step can also find that nobody is left below a program.
        assert!(world.stopped().len() <= 1);
        stopped.extend(world.stopped());
        // Nothing else has happened to anybody.
        let seen = world.seen();
        assert_eq!(seen.roots, before.roots);
        assert_eq!(seen.memory, before.memory);
        assert_eq!(seen.free, before.free);
    }
    let at = |program: u64| stopped.iter().position(|other| *other == program);
    for (program, creator) in &family {
        let place = at(*program).expect("it was stopped");
        assert!(at(*creator).is_none_or(|creator| creator < place));
    }
    world.settle();
    assert!(world.stopped().is_empty());
    assert!(world.seen().memory.iter().eq([&1, &stranger]));
}

#[test]
fn a_chain_of_many_generations_ends_as_a_whole() {
    let mut world = World::on(computer(130 * 84, 130 * 80));
    world.is_patient = false;
    world.is_checked = false;
    let before = world.seen().free;
    let family = chain(&mut world, 1, 125);
    let last = *family.last().unwrap();
    // The last one can still ask for something, until its turn comes.
    world.memory(last, MemoryRequest::Usage).unwrap();
    world.is_checked = true;
    world.ok(1, stop(family[0]));
    let mut stopped = world.stopped().len();
    while world.seen().threads.contains_key(&last) {
        world.memory(last, MemoryRequest::Usage).unwrap();
        world.step();
        stopped += world.stopped().len();
    }
    assert_eq!(stopped, 125);
    settle_politely(&mut world);
    assert_eq!(world.seen().free, before);
    world.ok(1, wait(0));
    assert_eq!(world.result(1, &wait(0)), (family[0], Ending::Stopped));
    assert_eq!(world.refused(1, wait(0)), Error::NotFound);
}

#[test]
fn a_parent_with_hundreds_of_children_ends_as_a_whole() {
    let mut world = World::on(computer(410 * 84, 410 * 80));
    world.is_patient = false;
    world.is_checked = false;
    let before = world.seen().free;
    let parent = world.spawn_with(1, 401 * 80);
    let children: Vec<u64> = (0..400)
        .map(|index| {
            let child = world.child_with(parent, 80);
            if index % 3 != 0 {
                world.ok(parent, begin(child));
            }
            child
        })
        .collect();
    assert_eq!(world.refused(parent, create(80, 0)), Error::LimitReached);
    // Some are Ending or have ended already.
    for child in &children[..20] {
        world.ok(parent, stop(*child));
    }
    for _ in 0..50 {
        world.step();
    }
    world.crash(parent);
    settle_politely(&mut world);
    world.check(true);
    assert_eq!(world.seen().free, before);
    assert!(world.seen().memory.iter().eq([&1]));
    assert_eq!(world.usage(1), (INIT_PAGES + 80, 80));
    world.ok(1, wait(parent));
    assert_eq!(world.usage(1), (INIT_PAGES, 0));
}

#[test]
fn more_than_128_programs_run_at_once() {
    let mut world = World::on(computer(310 * 84, 310 * 80));
    world.is_checked = false;
    let server = world.server("echo");
    let clients: Vec<u64> = (0..300)
        .map(|_| {
            let client = world.child_with(1, 80);
            world.ok(1, allow(client, Permission::Connect, "echo"));
            world.ok(1, begin(client));
            world.ok(client, connect("echo"));
            let connection = Given::Connection {
                server,
                badge: client,
            };
            assert_eq!(world.given(client), Some(connection));
            client
        })
        .collect();
    world.check(true);
    let seen = world.seen();
    assert_eq!((seen.threads.len(), seen.connections.len()), (302, 300));
    // The numbers and the places of all of them work.
    for client in [clients[0], clients[127], clients[128], clients[299]] {
        world.ok(server, watch(client));
        assert_eq!(world.usage(client), (80, 0));
        world.exit(client, client);
        world.ok(1, wait(client));
        let ending = Ending::Exited { code: client };
        assert_eq!(world.result(1, &wait(client)), (client, ending));
        assert_eq!(world.news(server), [client]);
    }
    // All clients lose the server.
    world.ok(1, stop(server));
    world.check(true);
    let seen = world.seen();
    assert_eq!((seen.threads.len(), seen.connections.len()), (297, 0));
}

#[test]
fn stop_during_an_ending_changes_nothing() {
    for count in 0..12 {
        let mut world = World::in_steps();
        let family = chain(&mut world, 1, 2);
        world.exit(family[0], 5);
        for _ in 0..count {
            world.step();
        }
        let before = (world.subject.notes(), world.seen());
        assert_eq!(world.ok(1, stop(family[0])), Answer::Stop);
        assert_eq!((world.subject.notes(), world.seen()), before);
        let _ = world.ask(1, wait(family[0]));
        if world.last.is_empty() {
            world.settle();
        }
        let result = world.result(1, &wait(family[0]));
        assert_eq!(result, (family[0], Ending::Exited { code: 5 }));
        assert_eq!(world.refused(1, stop(family[0])), Error::NotFound);
    }
}

#[test]
fn a_child_that_ends_before_its_creator_counts_once() {
    // The child is Ending, after any number of steps, when its creator ends too.
    for count in 0..12 {
        let mut world = World::in_steps();
        let before = world.seen().free;
        let creator = world.spawn_with(1, 500);
        let child = world.spawn_with(creator, 300);
        let grandchild = world.spawn_with(child, 100);
        world.ok(creator, stop(child));
        for _ in 0..count {
            world.step();
        }
        world.crash(creator);
        world.settle();
        assert_eq!(world.seen().free, before, "{count}");
        assert!(world.seen().has_nothing_of(grandchild));
        assert_eq!(world.usage(1), (INIT_PAGES + 80, 80));
        world.ok(1, wait(0));
        assert_eq!(world.result(1, &wait(0)).0, creator);
        assert_eq!(world.refused(1, wait(0)), Error::NotFound);
    }
}

#[test]
fn a_creator_that_waits_can_end_at_any_time() {
    for count in 0..12 {
        let mut world = World::in_steps();
        let creator = world.spawn_with(1, 500);
        let child = world.spawn_with(creator, 300);
        world.kept(creator, wait(child));
        world.exit(child, 1);
        let mut answers = vec![];
        for _ in 0..count {
            world.step();
            answers.extend(world.answer_to(creator, &wait(child)));
        }
        world.ok(1, stop(creator));
        answers.extend(world.answer_to(creator, &wait(child)));
        while world.step() {
            answers.extend(world.answer_to(creator, &wait(child)));
        }
        answers.extend(world.answer_to(creator, &wait(child)));
        // Exactly one answer: the result, or `Gone` if the creator was faster.
        match answers[..] {
            [Ok(Answer::Wait { program, .. })] => assert_eq!(program.get(), child),
            [Err(Error::Gone)] => {}
            ref other => panic!("{count}: {other:?}"),
        }
        assert_eq!(world.usage(1), (INIT_PAGES + 80, 80));
    }
}

#[test]
fn a_program_can_create_others_until_its_turn_comes() {
    let mut world = World::in_steps();
    let before = world.seen().free;
    let first = world.spawn_with(1, 1000);
    let second = world.spawn_with(first, 800);
    let third = world.spawn_with(second, 600);
    world.ok(1, stop(first));
    let mut created = vec![];
    // One after each step, as long as it can.
    while world.seen().threads.contains_key(&third) {
        if created.len() < 3 {
            created.push(world.child_with(third, 80));
        }
        world.step();
    }
    assert!(!created.is_empty());
    assert_eq!(world.ask(third, create(80, 0)), Some(Err(Error::Gone)));
    world.settle();
    let seen = world.seen();
    assert!(created.iter().all(|program| seen.has_nothing_of(*program)));
    assert_eq!(seen.free, before);
    world.ok(1, wait(first));
    assert_eq!(world.refused(1, wait(0)), Error::NotFound);
}

#[test]
fn a_program_that_ends_cannot_be_filled_with_endless_children() {
    // It creates a new one before each step, but only within its own limit.
    let mut world = World::in_steps();
    let first = world.spawn_with(1, 80 * 12);
    let second = world.spawn_with(first, 80 * 11);
    world.ok(1, stop(first));
    let mut last = second;
    let mut limit = 80 * 11;
    let mut count = 0;
    loop {
        // The youngest one creates the next.
        if limit > 80 && world.seen().threads.contains_key(&last) {
            limit -= 80;
            if let Some(Ok(Answer::Create { program })) = world.ask(last, create(limit, 0)) {
                world.ask(last, begin(program.get()));
                last = program.get();
            }
        }
        count += 1;
        assert!(count < 1000);
        if !world.step() {
            break;
        }
    }
    assert!(world.seen().memory.iter().eq([&1]));
}

#[test]
fn a_watched_program_that_ends_with_its_family_is_news() {
    let mut world = World::in_steps();
    let names = [(Permission::ConnectAndOffer, "echo")];
    let creator = world.spawn_large(1, 500, &names);
    let server = world.spawn(creator, &[(Permission::Offer, "echo")]);
    world.ok(server, offer("echo"));
    let client = world.client("echo");
    let heard = world.listen_with(client, client);
    world.ok(client, watch(server));
    world.ok(1, watch(creator));
    world.ok(1, stop(creator));
    let mut signals = 0;
    loop {
        let has_more = world.step();
        let told = world.signals();
        if !told.is_empty() {
            assert_eq!(told, [heard]);
            // Its memory is free before anybody hears of it.
            assert!(world.seen().has_nothing_of(server));
            assert_eq!(world.news(client), [server]);
            signals += 1;
        }
        if !has_more {
            break;
        }
    }
    assert_eq!(signals, 1);
    // `init` knows nothing of the server, and has no Notification.
    assert_eq!(world.news(1), [creator]);
    assert_eq!(world.news(client), []);
}

#[test]
fn nobody_hears_of_an_end_before_the_memory_is_free() {
    for count in 0..12 {
        let mut world = World::in_steps();
        let child = world.spawn(1, &[]);
        world.ok(1, watch(child));
        world.crash(child);
        for _ in 0..count {
            world.step();
        }
        let is_there = world.seen().memory.contains(&child);
        let mut news = world.news(1);
        assert!(!is_there || news.is_empty());
        world.settle();
        news.extend(world.news(1));
        assert_eq!(news, [child]);
    }
}

#[test]
fn hundreds_of_watchers_all_hear_of_the_end() {
    let mut world = World::on(computer(210 * 84, 210 * 80));
    world.is_checked = false;
    let server = world.server("echo");
    let clients: Vec<u64> = (0..200)
        .map(|_| {
            let client = world.child_with(1, 80);
            world.ok(1, allow(client, Permission::Connect, "echo"));
            world.ok(1, begin(client));
            world.ok(client, connect("echo"));
            world.listen_with(client, client);
            world.ok(client, watch(server));
            client
        })
        .collect();
    world.is_patient = false;
    world.kept(1, wait(server));
    world.ok(1, unwatch(server));
    world.crash(server);
    let mut heard = vec![];
    let mut result = None;
    loop {
        let has_more = world.step();
        let signals = world.signals();
        // The design says how many there are in one step.
        assert!(signals.len() <= 64, "{}", signals.len());
        assert!(signals.is_empty() || !world.seen().memory.contains(&server));
        heard.extend(signals);
        if let Some((answer, _)) = world.last.get(&1) {
            assert_eq!(result.replace(answer.label), None);
        }
        // Others are served in between.
        world.memory(clients[199], MemoryRequest::Usage).unwrap();
        if !has_more {
            break;
        }
    }
    assert_eq!(heard.len(), 200);
    heard.dedup();
    assert_eq!(heard.iter().collect::<BTreeSet<_>>().len(), 200);
    for client in clients {
        assert_eq!(world.news(client), [server]);
    }
}

#[test]
fn hundreds_of_clients_get_a_late_service() {
    let mut world = World::on(computer(210 * 84, 210 * 80));
    world.is_checked = false;
    let clients: Vec<u64> = (0..200)
        .map(|_| {
            let client = world.child_with(1, 80);
            world.ok(1, allow(client, Permission::Connect, "echo"));
            world.ok(1, begin(client));
            world.kept(client, connect_later("echo"));
            client
        })
        .collect();
    let server = world.spawn(1, &[(Permission::Offer, "echo")]);
    // Without a step in between, the answer to `offer` comes at once.
    world.is_patient = false;
    world.ok(server, offer("echo"));
    let mut answered: BTreeSet<u64> = BTreeSet::new();
    let note = |world: &World, answered: &mut BTreeSet<u64>| {
        let clients = world.last.keys().filter(|program| **program != server);
        let clients: Vec<u64> = clients.copied().collect();
        assert!(clients.len() <= 64, "{}", clients.len());
        for client in clients {
            let answer = world.answer_to(client, &connect_later("echo"));
            assert!(matches!(answer, Some(Ok(Answer::ConnectLater { .. }))));
            assert!(answered.insert(client));
        }
    };
    note(&world, &mut answered);
    loop {
        let has_more = world.step();
        note(&world, &mut answered);
        if !has_more {
            break;
        }
    }
    assert!(answered.iter().eq(&clients));
    world.check(true);
    assert_eq!(world.seen().connections.len(), 200);
}

#[test]
fn a_server_can_end_before_all_waiting_clients_have_an_answer() {
    let mut world = World::on(computer(210 * 84, 210 * 80));
    world.is_checked = false;
    let clients: Vec<u64> = (0..200)
        .map(|_| {
            let client = world.child_with(1, 80);
            world.ok(1, allow(client, Permission::Connect, "echo"));
            world.ok(1, begin(client));
            world.kept(client, connect_later("echo"));
            client
        })
        .collect();
    let server = world.spawn(1, &[(Permission::Offer, "echo")]);
    world.is_patient = false;
    world.ok(server, offer("echo"));
    world.ok(1, stop(server));
    world.settle();
    world.check(true);
    assert!(world.seen().connections.is_empty());
    // Whoever has no answer yet gets the next server.
    let waiting = world.open.clone();
    assert!(waiting.iter().all(|client| clients.contains(client)));
    world.is_patient = true;
    let next = world.server("echo");
    world.is_checked = true;
    world.check(true);
    let connections = world.seen().connections;
    assert!(world.open.is_empty() && connections.len() == waiting.len());
    assert!(connections.iter().all(|(_, server)| *server == next));
}

#[test]
fn a_large_program_ends_in_many_small_steps() {
    let mut world = World::on(computer(6000, 10_000));
    world.is_patient = false;
    let before = world.seen().free;
    let large = world.spawn_with(1, 5000);
    for _ in 0..16 {
        let request = MemoryRequest::Map {
            place: protocol::memory::Place::Any(protocol::memory::Pages::new(256).unwrap()),
            access: protocol::memory::Access::ReadWrite,
        };
        let [address, ..] = world.memory(large, request).unwrap();
        for page in 0..256 {
            world.is_checked = false;
            world.fault(large, [14, address + page * 4096, 6, START]);
            assert_eq!(world.resumed(), [large]);
        }
    }
    world.is_checked = true;
    world.ok(1, stop(large));
    let mut steps = 0;
    let mut free = world.seen().free;
    loop {
        let has_more = world.step();
        steps += 1;
        let now = world.seen().free;
        assert!(now - free <= STEP_PAGES, "{}", now - free);
        free = now;
        if !has_more {
            break;
        }
    }
    assert_eq!(free, before);
    // 4,096 Pages need 16 steps alone.
    assert!(steps >= 18, "{steps}");
}

#[test]
fn others_go_on_while_a_family_ends() {
    let mut world = World::in_steps();
    let family = chain(&mut world, 1, 8);
    let client = world.spawn(1, &[(Permission::Connect, "echo")]);
    let server = world.spawn(1, &[(Permission::Offer, "echo")]);
    world.ok(1, stop(family[0]));
    // One request after each step. All of them work as always.
    world.step();
    world.ok(server, offer("echo"));
    world.step();
    world.ok(client, connect("echo"));
    world.step();
    let child = world.spawn_with(1, 100);
    world.step();
    world.exit(child, 3);
    world.step();
    world.ok(client, watch(server));
    world.step();
    world.ok(1, stop(server));
    world.kept(1, wait(child));
    world.settle();
    assert_eq!(world.result(1, &wait(child)).1, Ending::Exited { code: 3 });
    assert_eq!(world.news(client), [server]);
}

#[test]
fn init_can_end_while_a_family_ends() {
    for count in 0..12 {
        let mut world = World::in_steps();
        let family = chain(&mut world, 1, 3);
        world.ok(1, stop(family[0]));
        for _ in 0..count {
            world.step();
        }
        world.exit(1, 0);
        // The root program does all steps at once here, so nobody else runs again.
        assert!(world.subject.end_all().is_some());
        world.take_events();
        world.check(true);
        assert_eq!(world.seen().free, COMPUTER.pages);
        assert!(!world.step() && world.events.is_empty());
    }
}

#[test]
fn a_stopped_program_does_not_get_a_late_service() {
    for count in 0..8 {
        let mut world = World::in_steps();
        let client = world.spawn(1, &[(Permission::Connect, "echo")]);
        let server = world.spawn(1, &[(Permission::Offer, "echo")]);
        world.kept(client, connect_later("echo"));
        world.ok(1, stop(client));
        // At once, and `World` notices a second answer.
        let answer = world.answer_to(client, &connect_later("echo"));
        assert_eq!(answer, Some(Err(Error::Gone)));
        for _ in 0..count {
            world.step();
        }
        world.ok(server, offer("echo"));
        assert!(world.last.keys().eq([&server]));
        assert!(world.seen().connections.is_empty());
        world.settle();
        assert!(world.last.is_empty() && world.seen().connections.is_empty());
    }
}

#[test]
fn a_client_that_ends_between_two_rounds_gets_no_service() {
    let mut world = World::on(computer(110 * 84, 110 * 80));
    let names = [(Permission::Connect, "echo")];
    let clients: Vec<u64> = (0..90)
        .map(|_| {
            let client = world.spawn_large(1, 80, &names);
            world.kept(client, connect_later("echo"));
            client
        })
        .collect();
    let server = world.spawn(1, &[(Permission::Offer, "echo")]);
    world.is_patient = false;
    world.ok(server, offer("echo"));
    // 64 have an answer. Of the others, some end before their turn.
    let waiting: Vec<u64> = world.open.iter().copied().collect();
    assert_eq!(waiting.len(), 26);
    assert!(waiting.iter().all(|client| clients.contains(client)));
    let ended = &waiting[..5];
    for client in ended {
        world.ok(1, stop(*client));
        let answer = world.answer_to(*client, &connect_later("echo"));
        assert_eq!(answer, Some(Err(Error::Gone)));
    }
    world.settle();
    assert!(world.open.is_empty());
    assert!(ended.iter().all(|client| !world.last.contains_key(client)));
    let connections = world.seen().connections;
    assert_eq!(connections.len(), 90 - 5);
    assert!(ended.iter().all(|c| !connections.contains(&(*c, server))));
}

#[test]
fn a_new_request_during_the_end_replaces_the_kept_one() {
    // Another program asks in the name of the client. `World` sees every answer that nobody
    // waits for.
    for count in 0..8 {
        let mut world = World::in_steps();
        let client = world.spawn(1, &[(Permission::Connect, "echo")]);
        world.kept(client, connect_later("echo"));
        world.crash(client);
        let answer = world.answer_to(client, &connect_later("echo"));
        assert_eq!(answer, Some(Err(Error::Gone)));
        for _ in 0..count {
            world.step();
            assert!(world.last.is_empty());
        }
        let request = Request::Make {
            kind: ObjectKind::Reply,
        };
        assert_eq!(world.ask(client, request), Some(Err(Error::Gone)));
        world.settle();
        assert!(world.last.is_empty() && world.open.is_empty());
    }
}

/// Ends a creator, and returns a program further down that still runs, with a client.
fn with_program_below() -> (World<'static>, u64, u64) {
    let mut world = World::in_steps();
    let names = [(Permission::ConnectAndOffer, "echo")];
    let first = world.spawn_large(1, 1500, &names);
    let second = world.spawn_large(first, 1200, &names);
    let below = world.spawn_large(second, 1000, &names);
    world.ok(below, offer("echo"));
    let client = world.client("echo");
    let map = MemoryRequest::Map {
        place: protocol::memory::Place::At(one_page()),
        access: protocol::memory::Access::ReadWrite,
    };
    for program in [below, client] {
        world.memory(program, map).unwrap();
    }
    world.ok(1, stop(first));
    assert_eq!(world.stopped(), [first]);
    (world, below, client)
}

/// The Page that both programs of [`with_program_below`] can share.
fn one_page() -> protocol::memory::Range {
    let address = protocol::memory::Address::new(0x1_0000).unwrap();
    protocol::memory::Range::new(address, protocol::memory::Pages::new(1).unwrap()).unwrap()
}

fn share_with(program: u64) -> MemoryRequest {
    MemoryRequest::Share {
        range: one_page(),
        access: protocol::memory::SharedAccess::ReadWrite,
        program,
    }
}

#[test]
fn a_program_further_down_runs_for_everybody_until_its_turn() {
    let (mut world, below, client) = with_program_below();
    // For others.
    world.ok(client, watch(below));
    world.memory(client, share_with(below)).unwrap();
    world.ok(client, connect("echo"));
    // For itself.
    world.ok(below, watch(client));
    world.memory(below, share_with(client)).unwrap();
    let child = world.child_with(below, 300);
    world.ok(below, allow(child, Permission::Connect, "echo"));
    assert_eq!(world.refused(below, wait(child)), Error::NotAllowed);
    assert_eq!(world.refused(below, wait(0)), Error::NotFound);
    world.ok(below, begin(child));
    world.kept(below, wait(0));
    world.exit(child, 5);
    world.ok(below, NOTIFICATION);
    world.listen_with(below, below);
    world.ok(below, offer(&std::format!("{below}/x")));
    world.kept(below, wait(child));

    // Its turn comes, and with it `Gone` for everything.
    while !world.stopped().contains(&below) {
        assert!(world.seen().threads.contains_key(&below));
        world.step();
    }
    let answer = world.answer_to(below, &wait(child));
    assert_eq!(answer, Some(Err(Error::Gone)));
    assert_eq!(world.ask(below, NOTIFICATION), Some(Err(Error::Gone)));
    let other = world.spawn(1, &[(Permission::Connect, "echo")]);
    world.ok(other, connect("echo"));
    for client in [client, other] {
        // `client` watches it already, and this changes nothing.
        assert_eq!(world.refused(client, watch(below)), Error::NotFound);
    }
    let shared = world.memory(client, share_with(below));
    assert_eq!(shared, Err(Error::NotFound));
    world.settle();
    assert_eq!(world.news(client), [below]);
}

#[test]
fn a_service_lives_until_its_server_loses_its_endpoint() {
    let mut world = World::in_steps();
    let names: Vec<_> = (0..33).map(|index| std::format!("s{index}")).collect();
    let servers: Vec<_> = names.iter().map(|text| world.server(text)).collect();
    let text = &names[7];
    let server = servers[7];
    let client = world.spawn(1, &[(Permission::Connect, text)]);
    let rival = world.spawn(1, &[(Permission::Offer, text)]);
    for text in &names[..32] {
        world.ok(1, connect(text));
    }
    world.ok(1, stop(server));
    let mut rounds = 0;
    while world.seen().endpoints.contains(&server) {
        // Others can still connect to it, nobody else can offer the name, and it counts
        // among the 32.
        assert_eq!(world.refused(rival, offer(text)), Error::AlreadyExists);
        assert_eq!(world.refused(1, connect(&names[32])), Error::LimitReached);
        world.ok(client, connect(text));
        let connection = Given::Connection {
            server,
            badge: client,
        };
        assert_eq!(world.given(client), Some(connection));
        world.step();
        rounds += 1;
    }
    assert!(rounds >= 2, "{rounds}");
    assert_eq!(world.refused(client, connect(text)), Error::NotFound);
    world.kept(client, connect_later(text));
    world.ok(rival, offer(text));
    assert!(world.last.contains_key(&client));
    world.settle();
    world.ok(1, connect(&names[32]));
}

#[test]
fn results_and_news_come_in_the_order_of_the_cleaning() {
    // The sizes of three families that are stopped one after the other.
    for lengths in [[4, 1, 2], [1, 3, 1], [2, 2, 5], [3, 1, 1]] {
        let mut world = World::in_steps();
        let families = lengths.map(|length| chain(&mut world, 1, length));
        for family in &families {
            world.ok(1, watch(family[0]));
        }
        for family in &families {
            world.ok(1, stop(family[0]));
        }
        world.settle();
        // When the memory of each program was free, and when that of its whole family was.
        let gone = world.events.iter().filter_map(|event| match event {
            Event::FreeMemory(program) => Some(*program),
            _ => None,
        });
        let gone: Vec<u64> = gone.collect();
        let time = |program: &u64| gone.iter().position(|other| other == program).unwrap();
        let mut first: Vec<u64> = families.iter().map(|family| family[0]).collect();
        first.sort_by_key(time);
        assert_eq!(world.news(1), first, "{lengths:?}");
        let mut by_family = families.clone();
        by_family.sort_by_key(|family| family.iter().map(time).max());
        for family in by_family {
            world.ok(1, wait(0));
            assert_eq!(world.result(1, &wait(0)).0, family[0], "{lengths:?}");
        }
    }
}

#[test]
fn a_server_counts_until_its_services_are_taken_back() {
    // With more clients, the notes about them could take the root program several steps.
    for clients in [0, 100] {
        let mut world = World::on(computer(150 * 84, 150 * 100 + 5000));
        let names: Vec<_> = (0..33).map(|index| std::format!("s{index}")).collect();
        let servers: Vec<_> = names.iter().map(|text| world.server(text)).collect();
        for _ in 0..clients {
            let client = world.spawn_large(1, 80, &[(Permission::Connect, &names[0])]);
            world.ok(client, connect(&names[0]));
        }
        for text in &names[..32] {
            world.ok(1, connect(text));
        }
        world.is_patient = false;
        world.ok(1, stop(servers[0]));
        while world.seen().endpoints.contains(&servers[0]) {
            assert_eq!(world.refused(1, connect(&names[32])), Error::LimitReached);
            world.step();
        }
        // Its services are gone, although its memory is not.
        assert_eq!(world.refused(1, connect(&names[0])), Error::NotFound);
        assert!(world.seen().memory.contains(&servers[0]));
        world.ok(1, connect(&names[32]));
    }
}
