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
fn ends<T>(run: impl FnOnce(&mut dyn FnMut(u64)) -> T) -> Vec<u64> {
    let mut ended = Vec::new();
    run(&mut |stream| ended.push(stream));
    ended
}

/// The server hears of the end of every program.
fn known(_: ProgramNumber) -> Result<bool, Error> {
    Ok(true)
}

/// A program that does not run, or that no client has created.
const UNKNOWN: u64 = 7;

#[test]
fn the_example_of_the_page_works() {
    let (shell, ls, other) = (number(20), number(31), number(32));
    let mut users = Users::<()>::new();
    users.add(shell, 5).unwrap();
    users.let_in(shell, ls, 5, known).unwrap();
    // The admission keeps the stream.
    users.close(shell, 5, none).unwrap();
    assert!(!users.uses(shell, 5) && !users.uses(ls, 5));
    assert!(users.has_waiting(ls) && !users.has_waiting(other));
    users.carry_out(ls, Some(shell), none);
    assert!(users.uses(ls, 5) && !users.has_waiting(ls));
    assert_eq!(ends(|ended| users.forget(ls, ended)), [5]);
    users.take_back(shell, 31, none);
}

/// "It ends with that program, and with the one that is admitted."
#[test]
fn an_admission_ends_with_the_program_that_was_admitted() {
    let (shell, ls) = (number(20), number(31));
    let mut users = Users::new();
    users.add(shell, 5).unwrap();
    users.let_in(shell, ls, 5, known).unwrap();
    users.let_into(shell, ls, "view", known).unwrap();
    assert_eq!(ends(|ended| users.close(shell, 5, ended).unwrap()), []);
    // It has never sent a request.
    assert_eq!(ends(|ended| users.forget(ls, ended)), [5]);
    assert!(!users.has_waiting(ls));
}

#[test]
fn an_admission_that_could_never_count_is_not_kept() {
    let (shell, other) = (number(20), number(31));
    let mut users = Users::new();
    users.add(shell, 5).unwrap();
    assert_eq!(users.let_in(shell, other, 5, |_| Ok(false)), Ok(()));
    assert_eq!(users.let_into(shell, other, "view", |_| Ok(false)), Ok(()));
    assert!(!users.has_waiting(other));
    let full = |_| Err(Error::LimitReached);
    assert_eq!(
        users.let_in(shell, other, 5, full),
        Err(Error::LimitReached)
    );
    assert_eq!(
        users.let_into(shell, other, "view", full),
        Err(Error::LimitReached)
    );
    assert!(!users.has_waiting(other));
    // The stream has one user, and not two.
    assert_eq!(ends(|ended| users.close(shell, 5, ended).unwrap()), [5]);
}

#[test]
fn only_the_creator_counts() {
    let mut users = Users::new();
    let (creator, stranger, program) = (number(20), number(21), number(31));
    users.add(creator, 1).unwrap();
    users.add(stranger, 2).unwrap();
    for (by, stream, view) in [(creator, 1, "right"), (stranger, 2, "wrong")] {
        users.let_in(by, program, stream, known).unwrap();
        users.let_into(by, program, view, known).unwrap();
        users.close(by, stream, none).unwrap();
    }
    let mut view = None;
    let ended = ends(|ended| view = users.carry_out(program, Some(creator), ended));
    assert_eq!((ended, view), (vec![2], Some("right")));
    assert!(users.uses(program, 1) && !users.uses(program, 2));
    // `init` has no creator.
    users.let_in(program, number(1), 1, known).unwrap();
    assert_eq!(users.carry_out(number(1), None, none), None);
    assert!(!users.uses(number(1), 1));
}

#[test]
fn errors_are_those_of_the_page() {
    let mut users = Users::new();
    let (a, b) = (number(20), number(21));
    let oneself = Err(Error::InvalidArgument(Argument::Word2));
    assert_eq!(users.let_in(a, a, 1, known), oneself);
    assert_eq!(users.let_in(a, b, 1, known), Err(Error::NotFound));
    assert_eq!(users.close(a, 1, none), Err(Error::NotFound));

    for stream in 1..=64 {
        assert_eq!(users.add(a, stream), Ok(()));
    }
    assert_eq!(users.add(a, 65), Err(Error::LimitReached));
    // One that it has already is no new one.
    assert_eq!(users.add(a, 64), Ok(()));
    assert_eq!(users.check_room(a), Err(Error::LimitReached));
    assert_eq!(users.check_room(b), Ok(()));

    // 256 admissions, of both kinds together.
    for program in [b, number(22), number(24), number(25)] {
        for stream in 1..=63 {
            assert_eq!(users.let_in(a, program, stream, known), Ok(()));
        }
        assert_eq!(users.let_into(a, program, 1, known), Ok(()));
    }
    assert_eq!(users.let_in(a, b, 64, known), Err(Error::LimitReached));
    assert_eq!(
        users.let_into(a, number(23), 1, known),
        Err(Error::LimitReached)
    );
    // The same ones again are no new ones, and the second view replaces the first.
    assert_eq!(users.let_in(a, b, 63, known), Ok(()));
    assert_eq!(users.let_into(a, b, 2, known), Ok(()));
    assert_eq!(users.carry_out(b, Some(a), none), Some(2));
    assert_eq!(users.let_in(a, b, 64, known), Ok(()));
}

#[test]
fn without_room_an_admission_is_forgotten() {
    let mut users = Users::<()>::new();
    let (a, b) = (number(20), number(21));
    for stream in 1..=64 {
        users.add(b, stream).unwrap();
    }
    users.add(a, 70).unwrap();
    users.add(a, 5).unwrap();
    users.let_in(a, b, 70, known).unwrap();
    users.let_in(a, b, 5, known).unwrap();
    users.close(a, 70, none).unwrap();
    assert_eq!(
        ends(|ended| assert_eq!(users.carry_out(b, Some(a), ended), None)),
        [70]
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
    users
        .let_into(number(20), number(31), "view", known)
        .unwrap();
    users
        .let_into(number(31), number(32), "other", known)
        .unwrap();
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
            < 64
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
    let program = 1_u64..8;
    let stream = 1_u64..80;
    let step = prop_oneof![
        6 => (program.clone(), stream.clone()).prop_map(|(a, s)| Step::Add(a, s)),
        2 => (program.clone(), stream.clone()).prop_map(|(a, s)| Step::Close(a, s)),
        12 => (program.clone(), program.clone(), stream.clone()).prop_map(|(a, b, s)| Step::Admit(a, b, s)),
        2 => (program.clone(), program.clone(), any::<u8>())
            .prop_map(|(a, b, v)| Step::AdmitTo(a, b, v)),
        1 => (program.clone(), 0_u64..9).prop_map(|(a, b)| Step::TakeBack(a, b)),
        1 => (program.clone(), program.clone()).prop_map(|(a, b)| Step::CarryOut(a, b)),
        1 => program.clone().prop_map(Step::Forget),
    ];
    // Single steps would rarely reach 64 streams, and never 256 admissions.
    let adds = (program.clone(), stream.clone(), 1_u64..80).prop_map(|(a, first, count)| {
        (first..80.min(first + count))
            .map(|s| Step::Add(a, s))
            .collect()
    });
    let lets_in = (program.clone(), program, 1_u64..80)
        .prop_map(|(a, b, count)| (1..count).map(|s| Step::Admit(a, b, s)).collect());
    let steps = prop_oneof![
        3 => prop::collection::vec(step, 1..10),
        1 => adds,
        1 => lets_in,
    ];
    prop::collection::vec(steps, 0..80).prop_map(|parts| parts.concat())
}

proptest! {
    #[test]
    fn it_follows_the_rules(steps in steps()) {
        let of = |program| ProgramNumber::new(program).unwrap();
        let watch = |program: ProgramNumber| Ok(program.get() != UNKNOWN);
        let (mut users, mut model) = (Users::new(), Model::default());
        for step in steps {
            let before: Vec<_> = (0..81).filter(|stream| model.exists(*stream)).collect();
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
                    } else if !model.waiting.contains(&(program, by, stream)) && model.given(by) == 256 {
                        Err(Error::LimitReached)
                    } else {
                        if program != UNKNOWN {
                            model.waiting.insert((program, by, stream));
                        }
                        Ok(())
                    };
                    prop_assert_eq!(users.let_in(of(by), of(program), stream, watch), expected);
                }
                Step::AdmitTo(by, program, view) => {
                    let is_right = model.views.contains_key(&(program, by)) || model.given(by) < 256;
                    if is_right && program != UNKNOWN {
                        model.views.insert((program, by), view);
                    }
                    let expected = if is_right { Ok(()) } else { Err(Error::LimitReached) };
                    prop_assert_eq!(users.let_into(of(by), of(program), view, watch), expected);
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
                    model.waiting.retain(|(to, from, _)| ![*to, *from].contains(&program));
                    model.views.retain(|(to, from), _| ![*to, *from].contains(&program));
                    users.forget(of(program), &mut end);
                }
            }
            // Each stream ends exactly when its last user is gone, and only once.
            let expected: Vec<_> = before.into_iter().filter(|stream| !model.exists(*stream)).collect();
            ended.sort_unstable();
            prop_assert_eq!(ended, expected);
            for program in 1..8 {
                let waits = model.waiting.iter().any(|(to, ..)| *to == program)
                    || model.views.keys().any(|(to, _)| *to == program);
                prop_assert_eq!(users.has_waiting(of(program)), waits);
                for stream in 1..80 {
                    let uses = model.uses.contains(&(program, stream));
                    prop_assert_eq!(users.uses(of(program), stream), uses);
                }
            }
        }
    }
}

/// Otherwise the server watches programs that never become clients, until it can watch no more.
#[test]
fn it_says_for_whom_nothing_waits_any_more() {
    let [shell, other, ls, wc] = [20, 21, 31, 32].map(|number| ProgramNumber::new(number).unwrap());
    let mut users: Users = Users::new();
    users.add(shell, 5).unwrap();
    users.add(other, 5).unwrap();
    users.let_in(shell, ls, 5, known).unwrap();
    users.let_in(other, ls, 5, known).unwrap();
    users.let_in(shell, wc, 5, known).unwrap();

    assert_eq!(users.take_back(shell, ls.get(), |_| {}), []);
    assert_eq!(users.take_back(shell, ls.get(), |_| {}), []);
    assert_eq!(users.take_back(other, ls.get(), |_| {}), [ls]);
    assert_eq!(users.take_back(other, 0, |_| {}), []);

    // What waits for a program that has ended does not count.
    users.let_in(other, shell, 5, known).unwrap();
    assert_eq!(users.forget(shell, |_| {}), [wc]);
}
