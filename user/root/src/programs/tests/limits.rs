//! What happens at each limit. The random sequences rarely get there.

use std::format;

use super::super::{Program, Programs, Sizes, Storage};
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
fn places_can_run_out_before_everything_else() {
    // RAM and limits for 40 programs, but places for 8. So `LimitReached` can only mean that
    // there is no place, and both others would come only after that.
    let narrow = Computer {
        places: 8,
        ..COMPUTER
    };
    let mut world = World::on(narrow);
    let full = |world: &mut World| {
        // Nobody can create anything, whoever asks and however small it is.
        let (used, _) = world.usage(1);
        assert!(COMPUTER.given - used > 1000 && world.seen().free > 1000);
        let error = world.refused(1, create(80, 0));
        assert_eq!(error, Error::LimitReached);
    };
    let creator = world.spawn_with(1, 1000);
    let own = world.spawn_with(creator, 500);
    let below = world.spawn_with(own, 100);
    let ended = world.spawn(1, &[]);
    world.exit(ended, 0);
    let news = [(); 3].map(|()| world.child(1));
    full(&mut world);
    assert_eq!(world.refused(creator, create(80, 0)), Error::LimitReached);
    // What the caller may not do counts first.
    assert_eq!(world.refused(creator, create(80, 11)), Error::NotAllowed);

    // A result takes a place until somebody has asked for it.
    world.ok(1, stop(news[0]));
    full(&mut world);
    world.ok(1, wait(ended));
    world.child(1);
    full(&mut world);
    world.ok(1, wait(news[0]));
    world.child(1);
    full(&mut world);

    // A program further down has its place until it is cleaned up, and no result. The first
    // one of the family keeps its own.
    world.is_patient = false;
    world.ok(creator, stop(own));
    while world.seen().memory.contains(&below) {
        full(&mut world);
        world.step();
    }
    world.settle();
    world.child(1);
    full(&mut world);
    world.ok(creator, wait(own));
    world.child_with(creator, 80);
    full(&mut world);
}

#[test]
fn numbers_end_at_48_bits() {
    let mut world = World::new();
    // The highest number belongs to the root program's own Thread.
    assert_eq!(super::super::CLEANER.get(), ProgramNumber::MAX);
    world.subject.set_next_number(ProgramNumber::MAX - 1);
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
fn a_program_watches_256_with_those_that_have_ended() {
    let mut world = World::new();
    let ended: Vec<u64> = (0..255)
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

#[test]
fn storage_of_a_wrong_size_is_refused() {
    for places in [0, 4097] {
        assert_eq!(Sizes::new(places), None);
    }
    let sizes = Sizes::new(2).unwrap();
    for wrong in 0..6 {
        let less = |part: usize, size: usize| if part == wrong { size - 1 } else { size };
        let is_right = Programs::new(Storage {
            programs: &mut std::vec![Program::EMPTY; less(0, sizes.programs)],
            numbers: &mut std::vec![0; less(1, sizes.numbers)],
            services: &mut std::vec![0; less(2, sizes.services)],
            waiting: &mut std::vec![0; less(3, sizes.waiting)],
            groups: &mut std::vec![0; less(4, sizes.groups)],
        })
        .is_some();
        assert_eq!(is_right, wrong == 5);
    }
}

/// `docs/design/root.md` gives this number.
#[test]
fn notes_are_small() {
    let size = size_of::<Program>();
    assert!((7 * 1024..=9 * 1024).contains(&size), "{size}");
}
