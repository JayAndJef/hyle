//! What happens at each limit. The random sequences rarely get there.

use std::format;

use super::*;

fn stop(program: u64) -> Request {
    Request::Stop { program }
}

#[test]
fn there_are_128_programs_in_all_states() {
    let mut world = World::new();
    let ended = world.spawn(1, &[]);
    world.ok(1, stop(ended));
    let new = world.child(1);
    for _ in 0..125 {
        world.spawn(1, &[]);
    }
    assert_eq!(world.refused(1, create(80, 0)), Error::LimitReached);
    // A result counts until somebody has asked for it.
    world.ok(1, stop(new));
    assert_eq!(world.refused(1, create(80, 0)), Error::LimitReached);
    world.ok(1, wait(ended));
    assert_eq!(world.child(1), 129);
    assert_eq!(world.refused(1, create(80, 0)), Error::LimitReached);
}

#[test]
fn numbers_end_at_48_bits() {
    let mut world = World::new();
    world.programs.next_number = ProgramNumber::MAX;
    assert_eq!(world.child(1), ProgramNumber::MAX);
    assert_eq!(world.refused(1, create(80, 0)), Error::LimitReached);
}

#[test]
fn a_program_has_16_names() {
    let mut world = World::new();
    let new = world.child(1);
    for index in 0..16 {
        world.ok(1, allow(new, Permission::Connect, &format!("n{index}")));
    }
    let more = allow(new, Permission::Connect, "more");
    assert_eq!(world.refused(1, more), Error::LimitReached);
    // This is no new name.
    world.ok(1, allow(new, Permission::Offer, "n15"));
    world.ok(1, begin(new));
    world.ok(new, offer("n15"));
}

#[test]
fn a_program_has_32_objects() {
    let mut world = World::new();
    for _ in 0..32 {
        world.ok(1, NOTIFICATION);
    }
    assert_eq!(world.refused(1, NOTIFICATION), Error::LimitReached);
}

#[test]
fn a_program_offers_4_services() {
    let mut world = World::new();
    for text in ["a", "b", "c", "d"] {
        world.ok(1, offer(text));
    }
    assert_eq!(world.refused(1, offer("e")), Error::LimitReached);
    assert_eq!(world.refused(1, offer("a")), Error::AlreadyExists);
}

#[test]
fn a_program_is_connected_with_32_servers_that_live() {
    let mut world = World::new();
    let names: Vec<_> = (0..33).map(|index| format!("s{index}")).collect();
    let servers: Vec<_> = names.iter().map(|text| world.server(text)).collect();
    for text in &names[..32] {
        world.ok(1, connect(text));
    }
    assert_eq!(world.refused(1, connect(&names[32])), Error::LimitReached);
    let later = world.refused(1, connect_later(&names[32]));
    assert_eq!(later, Error::LimitReached);
    // The page makes no exception for a server that is among the 32.
    assert_eq!(world.refused(1, connect(&names[5])), Error::LimitReached);
    // That there is no such service counts first.
    assert_eq!(world.refused(1, connect("none")), Error::NotFound);

    world.ok(1, stop(servers[7]));
    world.ok(1, connect(&names[32]));
}

#[test]
fn a_waiting_client_hears_that_it_has_too_many_servers() {
    let mut world = World::new();
    for index in 0..32 {
        let text = format!("s{index}");
        world.server(&text);
        world.ok(1, connect(&text));
    }
    let late = world.spawn(1, &[(Permission::Offer, "late")]);
    world.kept(1, connect_later("late"));
    world.ok(late, offer("late"));
    let answer = world.answer_to(1, &connect_later("late"));
    assert_eq!(answer, Some(Err(Error::LimitReached)));
}

#[test]
fn a_program_watches_128_with_those_that_have_ended() {
    let mut world = World::new();
    let ended: Vec<u64> = (0..127)
        .map(|_| {
            let child = world.spawn(1, &[]);
            world.ok(1, Request::Watch { program: child });
            world.ok(1, stop(child));
            world.ok(1, wait(child));
            child
        })
        .collect();
    let [last, one_more] = [world.spawn(1, &[]), world.spawn(1, &[])];
    world.ok(1, Request::Watch { program: last });
    let watch = Request::Watch { program: one_more };
    assert_eq!(world.refused(1, watch), Error::LimitReached);
    // Asking twice changes nothing, also here.
    world.ok(1, Request::Watch { program: last });
    // A program that does not run counts before the limit.
    let missing = Request::Watch { program: ended[0] };
    assert_eq!(world.refused(1, missing), Error::NotFound);
    world.ok(1, stop(last));
    assert_eq!(world.refused(1, watch), Error::LimitReached);

    let program = Some(number(ended[0]));
    let next = world.ok(1, Request::NextGone);
    assert_eq!(next, Answer::NextGone { program });
    world.ok(1, watch);
    let mut rest = ended[1..].to_vec();
    rest.push(last);
    assert_eq!(world.news(1), rest);
}

#[test]
fn the_most_work_for_one_message() {
    let mut world = World::new();
    let names = [(Permission::Connect, "programs"), (Permission::Offer, "x")];
    let creator = world.spawn(1, &names);
    let clients: Vec<u64> = (0..125).map(|_| world.child(creator)).collect();
    world.ok(creator, offer("x"));
    assert_eq!(clients.len(), 125);
    world.ok(1, stop(creator));
    // Everything that `creator` has made is gone, with 3 actions and the end of the memory
    // for each.
    assert_eq!(world.machine.threads.len(), 1);
    let events = world.answers.events.borrow().len();
    assert_eq!(events, 126 * 4 + 1);

    let mut world = World::new();
    for _ in 0..126 {
        let client = world.spawn(1, &[(Permission::Connect, "late")]);
        world.kept(client, connect_later("late"));
    }
    world.ok(1, offer("late"));
    assert_eq!(world.last.len(), 127);
}

#[test]
fn the_size_in_the_comment_is_right() {
    let size = size_of::<Programs>() / 1024;
    assert!((220..=240).contains(&size), "{size} KiB");
}
