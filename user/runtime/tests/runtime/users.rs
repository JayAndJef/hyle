//! Who uses which stream, against `docs/spec/streams.md`.
#![expect(clippy::panic, reason = "a test fails by panicking")]

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use protocol::{Argument, Error, ProgramNumber};
use runtime::clients::Clients;
use runtime::root::Root;
use runtime::stand_in::StandIn;
use runtime::users::Users;

use crate::common::number;

/// Fails if a stream ends.
fn none(stream: u64) {
    panic!("stream {stream} has ended");
}

/// Collects the streams that end.
fn ends(run: impl FnOnce(&mut dyn FnMut(u64))) -> Vec<u64> {
    let mut ended = Vec::new();
    run(&mut |stream| ended.push(stream));
    ended
}

#[test]
fn the_example_of_the_page_works() {
    let (shell, ls, other) = (number(20), number(31), number(32));
    let mut users = Users::<()>::new();
    users.add(shell, 5).unwrap();
    users.let_in(shell, ls, 5).unwrap();
    // The admission keeps the stream.
    users.close(shell, 5, none).unwrap();
    assert!(!users.uses(shell, 5) && !users.uses(ls, 5));
    assert!(users.has_waiting(ls) && !users.has_waiting(other));
    users.carry_out(ls, Some(shell), none);
    assert!(users.uses(ls, 5) && !users.has_waiting(ls));
    assert_eq!(ends(|ended| users.forget(ls, ended)), [5]);
    users.take_back(shell, 31, none);
}

#[test]
fn only_the_creator_counts() {
    let mut users = Users::new();
    let (creator, stranger, program) = (number(20), number(21), number(31));
    users.add(creator, 1).unwrap();
    users.add(stranger, 2).unwrap();
    for (by, stream, view) in [(creator, 1, "right"), (stranger, 2, "wrong")] {
        users.let_in(by, program, stream).unwrap();
        users.let_into(by, program, view).unwrap();
        users.close(by, stream, none).unwrap();
    }
    let mut view = None;
    let ended = ends(|ended| view = users.carry_out(program, Some(creator), ended));
    assert_eq!((ended, view), (vec![2], Some("right")));
    assert!(users.uses(program, 1) && !users.uses(program, 2));
    // `init` has no creator.
    users.let_in(program, number(1), 1).unwrap();
    assert_eq!(users.carry_out(number(1), None, none), None);
    assert!(!users.uses(number(1), 1));
}

#[test]
fn errors_are_those_of_the_page() {
    let mut users = Users::new();
    let (a, b) = (number(20), number(21));
    let oneself = Err(Error::InvalidArgument(Argument::Word2));
    assert_eq!(users.let_in(a, a, 1), oneself);
    assert_eq!(users.let_in(a, b, 1), Err(Error::NotFound));
    assert_eq!(users.close(a, 1, none), Err(Error::NotFound));

    for stream in 1..=32 {
        assert_eq!(users.add(a, stream), Ok(()));
    }
    assert_eq!(users.add(a, 33), Err(Error::LimitReached));
    // One that it has already is no new one.
    assert_eq!(users.add(a, 32), Ok(()));
    assert_eq!(users.check_room(a), Err(Error::LimitReached));
    assert_eq!(users.check_room(b), Ok(()));

    // 64 admissions, of both kinds together.
    for program in [b, number(22)] {
        for stream in 1..=31 {
            assert_eq!(users.let_in(a, program, stream), Ok(()));
        }
        assert_eq!(users.let_into(a, program, 1), Ok(()));
    }
    assert_eq!(users.let_in(a, b, 32), Err(Error::LimitReached));
    assert_eq!(users.let_into(a, number(23), 1), Err(Error::LimitReached));
    // The same ones again are no new ones, and the second view replaces the first.
    assert_eq!(users.let_in(a, b, 31), Ok(()));
    assert_eq!(users.let_into(a, b, 2), Ok(()));
    assert_eq!(users.carry_out(b, Some(a), none), Some(2));
    assert_eq!(users.let_in(a, b, 32), Ok(()));
}

#[test]
fn without_room_an_admission_is_forgotten() {
    let mut users = Users::<()>::new();
    let (a, b) = (number(20), number(21));
    for stream in 1..=32 {
        users.add(b, stream).unwrap();
    }
    users.add(a, 40).unwrap();
    users.add(a, 5).unwrap();
    users.let_in(a, b, 40).unwrap();
    users.let_in(a, b, 5).unwrap();
    users.close(a, 40, none).unwrap();
    assert_eq!(
        ends(|ended| assert_eq!(users.carry_out(b, Some(a), ended), None)),
        [40]
    );
    assert!(users.uses(b, 5) && !users.has_waiting(b));
}

#[test]
fn a_server_asks_who_the_creator_is() {
    let root = StandIn::root();
    root.server().set_creator(number(31), number(20));
    let notification = root.notification();
    let mut clients: Clients<(), 1, _> =
        Clients::new(Root::with_calls(root.client(7)), notification).unwrap();
    let mut users = Users::new();
    users.let_into(number(20), number(31), "view").unwrap();
    users.let_into(number(31), number(32), "other").unwrap();
    // Without anything that waits, it asks nobody.
    let before = root.server().requests().len();
    assert_eq!(users.arrive(number(33), &mut clients, none), Ok(None));
    assert_eq!(root.server().requests().len(), before);

    assert_eq!(
        users.arrive(number(31), &mut clients, none),
        Ok(Some("view"))
    );
    assert!(clients.find(number(31)).is_some());
    // There is room for one client only, and the admission stays.
    let full = users.arrive(number(32), &mut clients, none);
    assert_eq!(full, Err(Error::LimitReached));
    assert!(users.has_waiting(number(32)));
}

/// The rules of the page in their simplest form.
#[derive(Default)]
struct Model {
    uses: BTreeSet<(u64, u64)>,
    /// By program, giver and stream.
    waiting: BTreeSet<(u64, u64, u64)>,
    views: BTreeMap<(u64, u64), u8>,
}

impl Model {
    fn exists(&self, stream: u64) -> bool {
        self.uses.iter().any(|(_, other)| *other == stream)
            || self.waiting.iter().any(|(.., other)| *other == stream)
    }

    fn room(&self, program: u64) -> bool {
        self.uses
            .iter()
            .filter(|(user, _)| *user == program)
            .count()
            < 32
    }

    fn given(&self, by: u64) -> usize {
        self.waiting
            .iter()
            .filter(|(_, other, _)| *other == by)
            .count()
            + self.views.keys().filter(|(_, other)| *other == by).count()
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Add(u64, u64),
    Close(u64, u64),
    Admit(u64, u64, u64),
    AdmitTo(u64, u64, u8),
    TakeBack(u64, u64),
    CarryOut(u64, u64),
    Forget(u64),
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    // Few programs, so that they meet, and enough streams to reach the limits.
    let program = 1_u64..5;
    let stream = 1_u64..40;
    let step = prop_oneof![
        6 => (program.clone(), stream.clone()).prop_map(|(a, s)| Step::Add(a, s)),
        2 => (program.clone(), stream.clone()).prop_map(|(a, s)| Step::Close(a, s)),
        12 => (program.clone(), program.clone(), stream).prop_map(|(a, b, s)| Step::Admit(a, b, s)),
        2 => (program.clone(), program.clone(), any::<u8>())
            .prop_map(|(a, b, v)| Step::AdmitTo(a, b, v)),
        1 => (program.clone(), 0_u64..6).prop_map(|(a, b)| Step::TakeBack(a, b)),
        1 => (program.clone(), program.clone()).prop_map(|(a, b)| Step::CarryOut(a, b)),
        1 => program.prop_map(Step::Forget),
    ];
    prop::collection::vec(step, 0..500)
}

proptest! {
    #[test]
    fn it_follows_the_rules(steps in steps()) {
        let of = |program| ProgramNumber::new(program).unwrap();
        let (mut users, mut model) = (Users::new(), Model::default());
        for step in steps {
            let before: Vec<_> = (0..41).filter(|stream| model.exists(*stream)).collect();
            let mut ended = Vec::new();
            let mut end = |stream| ended.push(stream);
            match step {
                Step::Add(program, stream) => {
                    let is_right = model.uses.contains(&(program, stream)) || model.room(program);
                    if is_right {
                        model.uses.insert((program, stream));
                    }
                    let expected = if is_right { Ok(()) } else { Err(Error::LimitReached) };
                    prop_assert_eq!(users.add(of(program), stream), expected);
                }
                Step::Close(program, stream) => {
                    let is_right = model.uses.remove(&(program, stream));
                    let expected = if is_right { Ok(()) } else { Err(Error::NotFound) };
                    prop_assert_eq!(users.close(of(program), stream, &mut end), expected);
                }
                Step::Admit(by, program, stream) => {
                    let expected = if by == program {
                        Err(Error::InvalidArgument(Argument::Word2))
                    } else if !model.uses.contains(&(by, stream)) {
                        Err(Error::NotFound)
                    } else if !model.waiting.contains(&(program, by, stream)) && model.given(by) == 64 {
                        Err(Error::LimitReached)
                    } else {
                        model.waiting.insert((program, by, stream));
                        Ok(())
                    };
                    prop_assert_eq!(users.let_in(of(by), of(program), stream), expected);
                }
                Step::AdmitTo(by, program, view) => {
                    let is_right = model.views.contains_key(&(program, by)) || model.given(by) < 64;
                    if is_right {
                        model.views.insert((program, by), view);
                    }
                    let expected = if is_right { Ok(()) } else { Err(Error::LimitReached) };
                    prop_assert_eq!(users.let_into(of(by), of(program), view), expected);
                }
                Step::TakeBack(by, program) => {
                    model.waiting.retain(|(to, from, _)| (*to, *from) != (program, by));
                    model.views.remove(&(program, by));
                    users.take_back(of(by), program, &mut end);
                }
                Step::CarryOut(program, creator) => {
                    let given: Vec<_> = model.waiting.iter().copied()
                        .filter(|(to, from, _)| (*to, *from) == (program, creator)).collect();
                    for (.., stream) in given {
                        if model.uses.contains(&(program, stream)) || model.room(program) {
                            model.uses.insert((program, stream));
                        }
                    }
                    let view = model.views.get(&(program, creator)).copied();
                    model.waiting.retain(|(to, ..)| *to != program);
                    model.views.retain(|(to, _), _| *to != program);
                    let found = users.carry_out(of(program), Some(of(creator)), &mut end);
                    prop_assert_eq!(found, view);
                }
                Step::Forget(program) => {
                    model.uses.retain(|(user, _)| *user != program);
                    model.waiting.retain(|(to, from, _)| *to != program && *from != program);
                    model.views.retain(|(to, from), _| *to != program && *from != program);
                    users.forget(of(program), &mut end);
                }
            }
            // Each stream ends exactly when its last user is gone, and only once.
            let expected: Vec<_> = before.into_iter().filter(|stream| !model.exists(*stream)).collect();
            ended.sort_unstable();
            prop_assert_eq!(ended, expected);
            for program in 1..5 {
                let waits = model.waiting.iter().any(|(to, ..)| *to == program)
                    || model.views.keys().any(|(to, _)| *to == program);
                prop_assert_eq!(users.has_waiting(of(program)), waits);
                for stream in 1..40 {
                    let uses = model.uses.contains(&(program, stream));
                    prop_assert_eq!(users.uses(of(program), stream), uses);
                }
            }
        }
    }
}
