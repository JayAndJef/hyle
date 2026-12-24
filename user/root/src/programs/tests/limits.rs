//! What happens at each limit. The random sequences rarely get there.

use std::format;

use super::*;

#[test]
fn there_are_at_most_4096_programs_in_all_states() {
    // The limit of `init` would be enough for more, and most of these need no RAM any more.
    let mut world = World::on(computer(1000, 5000 * 80));
    world.is_checked = false;
    let ended = world.spawn_with(1, 80);
    world.ok(1, stop(ended));
    let new = world.child_with(1, 80);
    for _ in 0..4093 {
        let child = world.child_with(1, 80);
        world.ok(1, stop(child));
    }
    world.is_checked = true;
    assert_eq!(world.refused(1, create(80, 0)), Error::LimitReached);
    // A result counts until somebody has asked for it.
    world.ok(1, stop(new));
    assert_eq!(world.refused(1, create(80, 0)), Error::LimitReached);
    world.ok(1, wait(ended));
    assert_eq!(world.child_with(1, 80), 4097);
    assert_eq!(world.refused(1, create(80, 0)), Error::LimitReached);
}

#[test]
fn numbers_end_at_48_bits() {
    let mut world = World::new();
    world.subject.set_next_number(ProgramNumber::MAX);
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
    // One of the 32 needs no more room.
    world.ok(1, connect(&names[5]));
    world.ok(1, connect_later(&names[5]));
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
            world.ok(1, watch(child));
            world.ok(1, stop(child));
            world.ok(1, wait(child));
            child
        })
        .collect();
    let [last, one_more] = [world.spawn(1, &[]), world.spawn(1, &[])];
    world.ok(1, watch(last));
    assert_eq!(world.refused(1, watch(one_more)), Error::LimitReached);
    // Asking twice changes nothing, also here.
    world.ok(1, watch(last));
    // A program that does not run counts before the limit.
    assert_eq!(world.refused(1, watch(ended[0])), Error::NotFound);
    world.ok(1, stop(last));
    assert_eq!(world.refused(1, watch(one_more)), Error::LimitReached);

    let program = Some(number(ended[0]));
    let next = world.ok(1, Request::NextGone);
    assert_eq!(next, Answer::NextGone { program });
    world.ok(1, watch(one_more));
    let mut rest = ended[1..].to_vec();
    rest.push(last);
    assert_eq!(world.news(1), rest);
}
