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
    // The highest number belongs to the root program's own Thread.
    assert_eq!(super::super::CLEANER.get(), ProgramNumber::MAX);
    world.programs.next_number = ProgramNumber::MAX - 1;
    assert_eq!(world.child(1), ProgramNumber::MAX - 1);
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
fn storage_of_a_wrong_size_is_refused() {
    for places in [0, 4097] {
        assert_eq!(Sizes::new(places), None);
    }
    let sizes = Sizes::new(2).unwrap();
    for wrong in 0..5 {
        let less = |part: usize, size: usize| if part == wrong { size - 1 } else { size };
        let is_right = Programs::new(Storage {
            programs: &mut std::vec![Program::EMPTY; less(0, sizes.programs)],
            numbers: &mut std::vec![0; less(1, sizes.numbers)],
            services: &mut std::vec![0; less(2, sizes.services)],
            waiting: &mut std::vec![0; less(3, sizes.waiting)],
        })
        .is_some();
        assert_eq!(is_right, wrong == 4);
    }
}

/// `docs/design/root.md` gives this number.
#[test]
fn notes_are_small() {
    let size = size_of::<Program>();
    assert!((3 * 1024..=5 * 1024).contains(&size), "{size}");
}
