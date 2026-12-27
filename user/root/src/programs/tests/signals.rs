//! `docs/spec/copies.md`: signals, groups and `wait_now`.

use protocol::Argument;

use super::*;

const WAIT_NOW: u64 = 61;
const HANDLE: u64 = 62;
const SEND_SIGNAL: u64 = 63;
const NEXT_SIGNAL: u64 = 64;
const SET_GROUP: u64 = 65;
const GROUP_OF: u64 = 66;

fn invalid(argument: Argument) -> Error {
    Error::InvalidArgument(argument)
}

fn signalled(signal: u64) -> Ending {
    Ending::Signalled(Signal::new(signal).unwrap())
}

/// Sends any words as an operation. An error must have changed nothing.
fn send(
    world: &mut World,
    program: u64,
    operation: u64,
    words: [u64; 4],
) -> Result<[u64; 4], Error> {
    let before = (world.subject.notes(), world.seen());
    let answer = world.send(program, 0x2_0000 + operation, words);
    match Error::decode(&answer) {
        Some(error) => {
            assert_eq!((world.subject.notes(), world.seen()), before, "{words:x?}");
            Err(error)
        }
        None => Ok(answer.words),
    }
}

/// Fetches the lowest signal of this set.
fn fetch(world: &mut World, program: u64, of: &[u64]) -> (u64, SignalSet) {
    match world.ok(program, next_signal(of)) {
        Answer::NextSignal { signal, others } => (signal.map_or(0, Signal::get), others),
        other => panic!("{other:?}"),
    }
}

/// How many programs a signal has found.
fn count(world: &mut World, from: u64, to: Recipients, signal: u64) -> u64 {
    match world.ok(from, send_signal(to, signal)) {
        Answer::SendSignal { programs } => programs,
        other => panic!("{other:?}"),
    }
}

/// A program of `init` that has another one in a pot of its own.
fn shell_and_tool(world: &mut World) -> (u64, u64) {
    let shell = world.unix(3000);
    let tool = world.child_with(shell, 1500);
    world.ok(shell, allow_copies(tool));
    world.ok(shell, begin(tool));
    (shell, tool)
}

// What a signal does.

#[test]
fn a_signal_that_is_handled_waits() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    let handled = [1, 2, 15, 64];
    world.ok(tool, handle(0, &handled));
    let heard = world.listen_with(tool, tool);
    for (index, signal) in [15, 64, 1, 2].into_iter().enumerate() {
        world.signal_to(shell, tool, signal);
        assert_eq!(world.signals(), [heard], "{signal}");
        assert_eq!(world.note(tool).unwrap()[0], 2);
        let so_far = &[15, 64, 1, 2][..=index];
        assert_eq!(world.waiting(tool), set_of(so_far));
    }
    // The same number waits already, so nothing is added.
    world.signal_to(shell, tool, 15);
    assert_eq!(world.waiting(tool), set_of(&handled));

    // The lowest one of the set, and all others that wait.
    assert_eq!(
        fetch(&mut world, tool, &[64, 15, 3]),
        (15, set_of(&[1, 2, 64]))
    );
    assert_eq!(fetch(&mut world, tool, &[3, 15]), (0, set_of(&[1, 2, 64])));
    assert_eq!(fetch(&mut world, tool, &[]), (0, set_of(&[1, 2, 64])));
    assert_eq!(fetch(&mut world, tool, &handled), (1, set_of(&[2, 64])));
    assert_eq!(fetch(&mut world, tool, &handled), (2, set_of(&[64])));
    assert_eq!(fetch(&mut world, tool, &handled), (64, SignalSet::EMPTY));
    assert_eq!(fetch(&mut world, tool, &handled), (0, SignalSet::EMPTY));
    // It can come again.
    world.signal_to(shell, tool, 15);
    assert_eq!(fetch(&mut world, tool, &handled), (15, SignalSet::EMPTY));
}

/// The words of the messages themselves.
#[test]
fn a_set_has_one_bit_for_each_signal() {
    let mut world = World::new();
    let program = world.unix(1000);
    let all = u64::MAX;
    // Bit 8 stands for signal 9, and is never set.
    let answer = send(&mut world, program, HANDLE, [all, 0, 0, 0]);
    assert_eq!(answer, Ok([0; 4]));
    let answer = send(&mut world, program, HANDLE, [1 << 8 | 1 << 63, 0, 0, 0]);
    assert_eq!(answer, Ok([all & !(1 << 8), 0, 0, 0]));
    let answer = send(&mut world, program, SEND_SIGNAL, [program, 64, 0, 0]);
    assert_eq!(answer, Ok([1, 0, 0, 0]));
    let answer = send(&mut world, program, NEXT_SIGNAL, [0; 4]);
    assert_eq!(answer, Ok([0, 1 << 63, 0, 0]));
    let answer = send(&mut world, program, NEXT_SIGNAL, [all, 0, 0, 0]);
    assert_eq!(answer, Ok([64, 0, 0, 0]));
    let answer = send(&mut world, program, HANDLE, [0; 4]);
    assert_eq!(answer, Ok([1 << 63, 0, 0, 0]));
}

#[test]
fn a_signal_that_is_not_handled_ends_the_program_and_its_family() {
    for signal in [1, 2, 8, 9, 10, 16, 18, 64] {
        let mut world = World::new();
        let (shell, tool) = shell_and_tool(&mut world);
        let copy = world.fork(tool);
        let below = world.spawn(copy, &[]);
        world.ok(tool, handle(0, &[3, 9]));
        world.signal_to(shell, tool, signal);
        for gone in [copy, below] {
            assert_eq!(world.note(gone), None);
        }
        let words = send(&mut world, shell, WAIT_NOW, [tool, 0, 0, 0]);
        assert_eq!(words, Ok([tool, 3 + 256 * signal, 0, 0]));
    }
}

/// `wait` returns the same as `wait_now`.
#[test]
fn wait_returns_the_signal_too() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    world.kept(shell, wait(tool));
    // `init` cannot reach the program, but its creator can send in between with a borrower.
    let copy = world.fork(tool);
    world.signal_to(copy, tool, 6);
    assert_eq!(world.result(shell, &wait(tool)), (tool, signalled(6)));
}

#[test]
fn an_older_end_counts_and_not_a_later_signal() {
    let mut world = World::in_steps();
    let (shell, tool) = shell_and_tool(&mut world);
    world.map(tool, 256);
    world.exit(tool, 5);
    // It is Ending, is found, and ignores the signal.
    world.signal_to(shell, tool, 9);
    world.signal_to(shell, tool, 2);
    world.settle();
    world.signal_to(shell, tool, 9);
    assert_eq!(world.how(shell, tool), Ending::Exited { code: 5 });
    let gone = send_signal(Recipients::Program(tool), 9);
    assert_eq!(world.refused(shell, gone), Error::NotFound);
}

#[test]
fn a_program_can_send_a_signal_to_itself() {
    let mut world = World::new();
    let program = world.unix(1000);
    world.ok(program, handle(0, &[5]));
    world.signal_to(program, program, 5);
    assert_eq!(world.waiting(program), set_of(&[5]));
    // It is found with and without a signal.
    world.signal_to(program, program, 0);
    // One that it does not handle: no answer, but for a borrower of the capability.
    let request = send_signal(Recipients::Program(program), 6);
    assert_eq!(world.ask(program, request), Some(Err(Error::Gone)));
    assert_eq!(world.how(1, program), signalled(6));
}

/// Without any permission, a program handles nothing, and all others can still send.
#[test]
fn signals_need_no_permission() {
    let mut world = World::new();
    let plain = world.spawn_large(1, 500, &[]);
    let below = world.spawn(plain, &[]);
    assert_eq!(world.waiting(plain), SignalSet::EMPTY);
    world.signal_to(plain, below, 0);
    world.signal_to(plain, below, 15);
    assert_eq!(world.how(plain, below), signalled(15));
    world.signal_to(plain, plain, 0);
    world.signal_to(1, plain, 1);
    assert_eq!(world.how(1, plain), signalled(1));
}

/// `init` is a program like all others here.
#[test]
fn init_can_end_by_its_own_signal() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    world.ok(1, handle(0, &[3]));
    world.signal_to(1, 1, 3);
    assert_eq!(world.waiting(1), set_of(&[3]));
    let to_init = send_signal(Recipients::Program(1), 3);
    assert_eq!(world.refused(child, to_init), Error::NotFound);
    world.ask(1, send_signal(Recipients::Program(1), 4));
    assert_eq!(world.subject.init_ending(), Some(signalled(4)));
    assert!(world.seen().memory.is_empty());
}

// Programs that are New.

#[test]
fn signals_for_a_new_program_wait_until_its_begin() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    let new = world.copy(tool);
    let here = world.here(tool);
    world.ok(tool, handle(here, &[4, 30]));
    for signal in [30, 4, 17] {
        world.signal_to(shell, here, signal);
        world.signal_to(tool, new, signal);
    }
    assert_eq!(world.note(here).unwrap()[0], 1);
    assert_eq!(world.note(new).unwrap()[0], 1);
    // All that it handles go on waiting, and 17 is lost.
    world.ok(tool, begin(here));
    assert_eq!(world.waiting(here), set_of(&[4, 30]));
    // The other one handles none, and ends by the lowest one.
    assert_eq!(world.ok(tool, begin(new)), Answer::Begin);
    assert_eq!(world.how(tool, new), signalled(4));
}

#[test]
fn a_new_program_that_ends_at_its_begin_never_runs() {
    let mut world = World::in_steps();
    let program = world.unix(1000);
    let new = world.here(program);
    world.signal_to(program, new, 5);
    assert_eq!(world.ok(program, begin(new)), Answer::Begin);
    let threads = world.seen().threads;
    assert!(
        threads
            .get(&new)
            .is_none_or(|thread| thread.started.is_none())
    );
    world.settle();
    assert_eq!(world.how(program, new), signalled(5));
}

#[test]
fn signal_9_ends_a_new_program_at_once() {
    let mut world = World::new();
    let program = world.unix(3000);
    world.map(program, 256);
    world.map(program, 256);
    let (partial, next) = world.copy_part(program, COPY);
    assert_ne!(next, 0);
    let here = world.here(program);
    let own_pot = world.child(program);
    world.ok(program, handle(here, &[9, 1]));
    for new in [partial, here, own_pot] {
        world.signal_to(program, new, 9);
        assert_eq!(world.how(program, new), signalled(9));
    }
}

#[test]
fn handle_for_a_new_program_ends_nothing() {
    let mut world = World::new();
    let program = world.unix(1000);
    let new = world.here(program);
    world.ok(program, handle(new, &[5, 6]));
    world.signal_to(program, new, 5);
    // The set replaces the older one, and the signal goes on waiting.
    let before = set_of(&[5, 6]);
    let answer = world.ok(program, handle(new, &[]));
    assert_eq!(answer, Answer::Handle { before });
    world.ok(program, handle(new, &[5]));
    world.ok(program, begin(new));
    assert_eq!(world.waiting(new), set_of(&[5]));
}

/// No signal for a group gets lost while a copy is being made.
#[test]
fn a_copy_gets_only_signals_from_after_its_first_part() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    world.map(tool, 256);
    world.map(tool, 100);
    world.ok(tool, handle(0, &[2, 3, 4]));
    world.signal_to(shell, tool, 2);
    let (copy, next) = world.copy_part(tool, COPY);
    assert_ne!(next, 0);
    assert_eq!(count(&mut world, shell, Recipients::Group(tool), 3), 2);
    let mut next = next;
    while next != 0 {
        (_, next) = world.copy_part(tool, copy_on(copy, next));
    }
    assert_eq!(count(&mut world, shell, Recipients::Group(tool), 4), 2);
    world.ok(tool, begin(copy));
    assert_eq!(world.waiting(copy), set_of(&[3, 4]));
    assert_eq!(world.waiting(tool), set_of(&[2, 3, 4]));
}

// Signal 17.

#[test]
fn the_root_program_sends_17_when_a_program_is_ended() {
    let ends: [fn(&mut World, u64, u64); 5] = [
        |world, _, child| world.exit(child, 0),
        |world, _, child| world.crash(child),
        |world, creator, child| {
            world.ok(creator, stop(child));
        },
        |world, creator, child| world.signal_to(creator, child, 9),
        |world, creator, child| {
            // It sees this only in its own signals.
            world.signal_to(creator, child, 17);
            world.exit(child, 1);
        },
    ];
    for handles in [false, true] {
        for end in ends {
            let mut world = World::new();
            let above = world.unix(3000);
            let creator = world.fork(above);
            let handled: &[u64] = if handles { &[17] } else { &[] };
            world.ok(creator, handle(0, handled));
            let children = [
                world.fork(creator),
                world.here(creator),
                world.spawn(creator, &[]),
            ];
            world.ok(creator, begin(children[1]));
            let over = world.listen_with(above, above);
            let heard = world.listen_with(creator, creator);
            for child in children {
                world.start_over();
                end(&mut world, creator, child);
                // Handled or not, the Notification is signalled, and only that of the creator.
                let signals = world.signals();
                assert!(!signals.is_empty() && signals.iter().all(|to| *to == heard));
                assert!(!signals.contains(&over));
                assert_eq!(world.waiting(creator), set_of(handled));
                assert_eq!(fetch(&mut world, creator, &[17]).1, SignalSet::EMPTY);
            }
        }
    }
}

/// Only the result counts, not those further down. And only when all of the family is gone.
#[test]
fn signal_17_comes_once_for_a_whole_family() {
    let mut world = World::in_steps();
    let shell = world.unix(3000);
    let first = world.fork(shell);
    let second = world.fork(first);
    world.fork(second);
    world.map(second, 256);
    world.ok(shell, handle(0, &[17]));
    world.ok(first, handle(0, &[17]));
    let heard = world.listen_with(shell, shell);
    let below = world.listen_with(first, first);
    world.ok(shell, stop(first));
    let mut signals = world.signals();
    loop {
        let is_ended = world.note(first).unwrap()[0] == 4;
        assert_eq!(world.waiting(shell) != SignalSet::EMPTY, is_ended);
        assert_eq!(world.ask(shell, wait_now(99)), Some(Err(Error::NotFound)));
        let has_more = world.step();
        signals.extend(world.signals());
        if !has_more {
            break;
        }
    }
    assert_eq!(signals, [heard]);
    assert!(!signals.contains(&below));
    assert_eq!(world.waiting(shell), set_of(&[17]));
}

#[test]
fn signal_17_never_ends_a_program() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    // From another program too.
    world.signal_to(shell, tool, 17);
    assert_eq!(world.waiting(tool), SignalSet::EMPTY);
    world.ok(tool, handle(0, &[17, 5]));
    world.signal_to(shell, tool, 17);
    world.signal_to(shell, tool, 5);
    assert_eq!(world.waiting(tool), set_of(&[5, 17]));
    // It is lost here too, and the other one stays.
    world.ok(tool, handle(0, &[5]));
    assert_eq!(world.waiting(tool), set_of(&[5]));
    world.ok(tool, handle(0, &[5, 17]));
    assert_eq!(world.waiting(tool), set_of(&[5]));
}

// Who may send.

#[test]
fn signals_go_to_the_own_pot_and_to_pots_that_the_caller_has_begun() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    let shell_copy = world.fork(shell);
    let copy = world.fork(tool);
    let here = world.here(copy);
    let below = world.spawn(copy, &[]);
    let stranger = world.unix(500);
    let everybody = [1, shell, shell_copy, tool, copy, here, below, stranger];
    // Who may send to whom.
    let allowed: [(u64, &[u64]); 7] = [
        (1, &[1, shell, shell_copy, stranger]),
        (shell, &[shell, shell_copy, tool, copy, here]),
        // It has not created the first program of that pot, only another one of its pot has.
        (shell_copy, &[shell, shell_copy]),
        (tool, &[tool, copy, here]),
        (copy, &[tool, copy, here, below]),
        (below, &[below]),
        (stranger, &[stranger]),
    ];
    for (who, others) in allowed {
        for other in everybody {
            let (to_one, to_group) = (Recipients::Program(other), Recipients::Group(other));
            if others.contains(&other) {
                assert_eq!(count(&mut world, who, to_one, 0), 1, "{who} {other}");
                let (group, first) = world.group(who, other);
                assert!([tool, shell, here, 1, below, stranger].contains(&group));
                assert_eq!(world.group(who, first).1, first);
            } else {
                for signal in [0, 9] {
                    let error = world.refused(who, send_signal(to_one, signal));
                    assert_eq!(error, Error::NotFound, "{who} {other}");
                    let error = world.refused(who, send_signal(to_group, signal));
                    assert_eq!(error, Error::NotFound, "{who} {other}");
                }
                assert_eq!(world.refused(who, group_of(other)), Error::NotFound);
            }
        }
        for nobody in [0, 99, u64::MAX] {
            let to = send_signal(Recipients::Program(nobody), 0);
            assert_eq!(world.refused(who, to), Error::NotFound);
            let to = send_signal(Recipients::Group(nobody), 0);
            assert_eq!(world.refused(who, to), Error::NotFound);
        }
    }
}

#[test]
fn an_untrusted_program_can_end_a_trusted_one_in_its_pot() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    let bad = world.copy(tool);
    world.ok(tool, mark_untrusted(bad));
    world.ok(tool, begin(bad));
    // Outside of the pot, it reaches nobody.
    let to_shell = send_signal(Recipients::Program(shell), 9);
    assert_eq!(world.refused(bad, to_shell), Error::NotFound);
    // It ends with the family of the other one.
    world.ask(bad, send_signal(Recipients::Program(tool), 9));
    assert_eq!(world.how(shell, tool), signalled(9));
    assert_eq!(world.note(bad), None);
}

#[test]
fn a_signal_for_all_in_the_pot_leaves_out_the_caller() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    assert_eq!(count(&mut world, tool, Recipients::Pot, 9), 0);
    let copy = world.fork(tool);
    let here = world.here(copy);
    let ended = world.fork(tool);
    world.exit(ended, 0);
    let below = world.spawn(copy, &[]);
    assert_eq!(count(&mut world, tool, Recipients::Pot, 0), 3);
    // The New one waits for its `begin`, the Ended one ignores it, and others hear nothing.
    world.ok(copy, handle(0, &[5]));
    assert_eq!(count(&mut world, tool, Recipients::Pot, 5), 3);
    assert_eq!(world.waiting(copy), set_of(&[5]));
    assert_eq!(world.note(here).unwrap()[0], 1);
    assert_eq!(world.note(below).unwrap()[0], 2);
    assert_eq!(world.how(tool, ended), Ending::Exited { code: 0 });
    // One in the pot ends all, also the first program, which has created it.
    world.ok(tool, handle(0, &[]));
    let answer = world.ask(copy, send_signal(Recipients::Pot, 7));
    // It goes on until its turn comes, so it gets its answer.
    assert_eq!(answer, Some(Ok(Answer::SendSignal { programs: 2 })));
    assert_eq!(world.how(shell, tool), signalled(7));
    assert_eq!(world.note(copy), None);
}

#[test]
fn send_signal_has_its_errors_in_order() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    let cases = [
        ([99, 65, 3, 1], invalid(Argument::Unused)),
        ([99, 65, 3, 0], invalid(Argument::Word2)),
        ([99, u64::MAX, 2, 0], invalid(Argument::Word2)),
        ([99, 64, 3, 0], invalid(Argument::Word3)),
        ([99, 64, u64::MAX, 0], invalid(Argument::Word3)),
        ([99, 64, 2, 0], invalid(Argument::Word1)),
        ([tool, 0, 2, 0], invalid(Argument::Word1)),
        ([99, 64, 0, 0], Error::NotFound),
        ([0, 64, 0, 0], Error::NotFound),
        ([99, 64, 1, 0], Error::NotFound),
        ([0, 64, 1, 0], Error::NotFound),
        ([1, 64, 1, 0], Error::NotFound),
    ];
    for (words, expected) in cases {
        let found = send(&mut world, shell, SEND_SIGNAL, words);
        assert_eq!(found, Err(expected), "{words:x?}");
    }
    assert_eq!(world.note(tool).unwrap()[0], 2);
}

// `handle`.

#[test]
fn a_waiting_signal_that_is_not_in_the_new_set_ends_the_program() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    world.ok(tool, handle(0, &[3, 4, 5, 17]));
    for signal in [17, 5, 4, 3] {
        world.signal_to(shell, tool, signal);
    }
    // The lowest one that is not in the set, and it gets no answer.
    let answer = world.ask(tool, handle(0, &[3]));
    assert_eq!(answer, Some(Err(Error::Gone)));
    assert_eq!(world.how(shell, tool), signalled(4));
}

#[test]
fn handle_has_its_errors_in_order() {
    let mut world = World::new();
    let plain = world.spawn_large(1, 500, &[]);
    let of_plain = world.child(plain);
    let program = world.unix(2000);
    let begun = world.fork(program);
    let ended = world.fork(program);
    world.exit(ended, 0);
    let below = world.here(begun);
    let cases = [
        (plain, [2, 99, 1, 0], invalid(Argument::Unused)),
        (plain, [2, 0, 0, 0], Error::NotAllowed),
        (plain, [2, 99, 0, 0], Error::NotAllowed),
        (plain, [2, of_plain, 0, 0], Error::NotAllowed),
        (program, [2, 99, 0, 0], Error::NotFound),
        (program, [2, of_plain, 0, 0], Error::NotFound),
        (program, [2, below, 0, 0], Error::NotFound),
        // The caller itself is 0, and it has not created itself.
        (program, [2, program, 0, 0], Error::NotFound),
        (program, [2, begun, 0, 0], Error::NotAllowed),
        (program, [2, ended, 0, 0], Error::NotAllowed),
    ];
    for (who, words, expected) in cases {
        let found = send(&mut world, who, HANDLE, words);
        assert_eq!(found, Err(expected), "{who} {words:?}");
    }
    // A program from `create` handles signals too.
    let own_pot = world.child(program);
    world.ok(program, handle(own_pot, &[2]));
    world.ok(program, begin(own_pot));
    world.signal_to(program, own_pot, 2);
    assert_eq!(world.waiting(own_pot), set_of(&[2]));
}

#[test]
fn next_signal_has_no_errors_of_its_own() {
    let mut world = World::new();
    let plain = world.spawn(1, &[]);
    for of in [0, 1, u64::MAX] {
        assert_eq!(
            send(&mut world, plain, NEXT_SIGNAL, [of, 0, 0, 0]),
            Ok([0; 4])
        );
    }
    let answer = send(&mut world, plain, NEXT_SIGNAL, [0, 1, 0, 0]);
    assert_eq!(answer, Err(invalid(Argument::Unused)));
}

// Groups.

#[test]
fn a_program_begins_in_its_group() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    assert_eq!(world.group(1, 0), (1, 1));
    assert_eq!(world.group(shell, 0), (shell, shell));
    assert_eq!(world.group(shell, tool), (tool, tool));
    let copy = world.copy(tool);
    let here = world.here(tool);
    assert_eq!(world.group(shell, copy), (tool, tool));
    assert_eq!(world.group(shell, here), (here, tool));
    world.ok(tool, set_group(copy, here));
    world.ok(tool, begin(copy));
    let below = world.copy(copy);
    assert_eq!(world.group(tool, below), (here, tool));
}

/// A shell makes one group for each line, and ends all programs of one.
#[test]
fn a_signal_goes_to_all_of_one_group() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    let line = [(); 3].map(|()| world.copy(tool));
    let other = world.fork(tool);
    world.ok(tool, set_group(line[0], 0));
    world.ok(tool, begin(line[0]));
    // The first one has ended before the others get into its group.
    world.exit(line[0], 0);
    for program in &line[1..] {
        world.ok(tool, set_group(*program, line[0]));
        world.ok(tool, begin(*program));
    }
    let group = Recipients::Group(line[0]);
    assert_eq!(count(&mut world, tool, group, 0), 3);
    assert_eq!(count(&mut world, shell, group, 0), 3);
    // The caller itself is left out.
    assert_eq!(count(&mut world, line[1], group, 0), 2);
    world.ok(tool, wait(line[0]));
    assert_eq!(count(&mut world, line[1], group, 0), 1);
    assert_eq!(count(&mut world, tool, group, 2), 2);
    for program in &line[1..] {
        assert_eq!(world.how(tool, *program), signalled(2));
    }
    assert_eq!(world.note(other).unwrap()[0], 2);
    // Nobody is in it any more.
    let to_group = send_signal(group, 0);
    assert_eq!(world.refused(tool, to_group), Error::NotFound);
    let own = Recipients::Group(tool);
    assert_eq!(count(&mut world, tool, own, 0), 1);
    world.ok(tool, stop(other));
    world.ok(tool, wait(other));
    // It is alone there.
    assert_eq!(count(&mut world, tool, own, 9), 0);
    assert_eq!(count(&mut world, shell, own, 0), 1);
}

/// The first one ends the second one along, before that gets its own signal.
#[test]
fn a_group_can_hold_a_creator_and_its_programs() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    let copy = world.fork(tool);
    let last = world.fork(copy);
    let friend = world.fork(tool);
    assert_eq!(count(&mut world, friend, Recipients::Group(tool), 0), 3);
    world.ok(tool, set_group(copy, 0));
    world.ok(copy, set_group(last, copy));
    assert_eq!(count(&mut world, shell, Recipients::Group(copy), 12), 2);
    assert_eq!(world.how(tool, copy), signalled(12));
    assert_eq!(world.note(last), None);
    assert_eq!(count(&mut world, shell, Recipients::Group(tool), 13), 2);
    assert_eq!(world.how(shell, tool), signalled(13));
}

#[test]
fn set_group_has_its_errors_in_order() {
    let mut world = World::in_steps();
    let plain = world.spawn_large(1, 500, &[]);
    let program = world.unix(3000);
    let own_pot = world.child(program);
    let copy = world.fork(program);
    let below = world.here(copy);
    let friend = world.here(program);
    let stranger = world.unix(500);
    let ended = world.fork(program);
    let ending = world.fork(program);
    world.exit(ended, 0);
    world.settle();
    world.exit(ending, 0);
    assert_eq!(world.note(ending).unwrap()[0], 3);

    let cases = [
        (plain, [99, 99, 0, 1], invalid(Argument::Unused)),
        (plain, [99, 99, 0, 0], Error::NotAllowed),
        (plain, [0, 0, 0, 0], Error::NotAllowed),
        (program, [99, 99, 0, 0], Error::NotFound),
        (program, [stranger, 99, 0, 0], Error::NotFound),
        // Its creator is in the same pot, but somebody else.
        (program, [below, 0, 0, 0], Error::NotFound),
        (copy, [program, 0, 0, 0], Error::NotFound),
        (copy, [friend, 0, 0, 0], Error::NotFound),
        (program, [ended, 0, 0, 0], Error::NotFound),
        (program, [ending, 0, 0, 0], Error::NotFound),
        // In another pot.
        (program, [own_pot, 0, 0, 0], Error::NotAllowed),
        (program, [own_pot, 99, 0, 0], Error::NotAllowed),
        // The first one of a pot stays in its group.
        (program, [0, friend, 0, 0], Error::NotAllowed),
        (program, [program, friend, 0, 0], Error::NotAllowed),
        // No such group in this pot.
        (program, [copy, 99, 0, 0], Error::NotAllowed),
        (program, [copy, stranger, 0, 0], Error::NotAllowed),
        (program, [copy, own_pot, 0, 0], Error::NotAllowed),
        (program, [copy, 1, 0, 0], Error::NotAllowed),
    ];
    for (who, words, expected) in cases {
        let found = send(&mut world, who, SET_GROUP, words);
        assert_eq!(found, Err(expected), "{who} {words:?}");
    }
    // The caller can name itself in both ways, and the group too.
    for words in [[0, 0, 0, 0], [program, program, 0, 0], [0, program, 0, 0]] {
        assert_eq!(send(&mut world, program, SET_GROUP, words), Ok([0; 4]));
    }
    for (words, group) in [
        ([0, 0, 0, 0], copy),
        ([copy, program, 0, 0], program),
        ([0, copy, 0, 0], copy),
        ([below, copy, 0, 0], copy),
        ([below, below, 0, 0], below),
        ([0, friend, 0, 0], friend),
    ] {
        assert_eq!(send(&mut world, copy, SET_GROUP, words), Ok([0; 4]));
        let moved = if words[0] == 0 { copy } else { words[0] };
        assert_eq!(world.group(program, moved).0, group, "{words:?}");
    }
}

/// A group is there as long as somebody is in it, also without the program with its number.
#[test]
fn a_group_lasts_until_nobody_counts_in_it() {
    let mut world = World::new();
    let program = world.unix(2000);
    let [first, second, third] = [(); 3].map(|()| world.fork(program));
    world.ok(program, set_group(first, 0));
    world.ok(program, set_group(second, first));
    // It leaves the group with its own number.
    world.ok(program, set_group(first, program));
    world.ok(program, set_group(third, first));
    world.ok(program, stop(first));
    world.ok(program, wait(first));
    assert_eq!(world.group(program, second), (first, program));
    assert_eq!(count(&mut world, program, Recipients::Group(first), 0), 2);
    world.ok(program, set_group(third, 0));
    // Nobody but itself is there, so it cannot get in again.
    let error = world.refused(program, set_group(second, first));
    assert_eq!(error, Error::NotAllowed);
    world.ok(program, set_group(second, third));
    let to_group = send_signal(Recipients::Group(first), 0);
    assert_eq!(world.refused(program, to_group), Error::NotFound);
    let error = world.refused(program, set_group(second, first));
    assert_eq!(error, Error::NotAllowed);
}

#[test]
fn group_of_answers_in_every_state() {
    let mut world = World::in_steps();
    let program = world.unix(2000);
    let copy = world.copy(program);
    let expected = (program, program);
    assert_eq!(world.group(program, copy), expected);
    world.ok(program, begin(copy));
    assert_eq!(world.group(program, copy), expected);
    world.ok(program, stop(copy));
    while world.note(copy).unwrap()[0] == 3 {
        assert_eq!(world.group(program, copy), expected);
        world.step();
    }
    assert_eq!(world.group(program, copy), expected);
    world.ok(program, wait(copy));
    assert_eq!(world.refused(program, group_of(copy)), Error::NotFound);
    let answer = send(&mut world, program, GROUP_OF, [program, 1, 0, 0]);
    assert_eq!(answer, Err(invalid(Argument::Unused)));
}

// `wait_now`.

#[test]
fn wait_now_never_waits() {
    let mut world = World::in_steps();
    let (shell, tool) = shell_and_tool(&mut world);
    let other = world.spawn(shell, &[]);
    for program in [0, tool, other] {
        assert_eq!(world.refused(shell, wait_now(program)), Error::NotYet);
    }
    world.map(tool, 256);
    world.exit(tool, 8);
    // Not before all of it is gone.
    while world.note(tool).unwrap()[0] == 3 {
        assert_eq!(world.refused(shell, wait_now(tool)), Error::NotYet);
        assert_eq!(world.refused(shell, wait_now(0)), Error::NotYet);
        world.step();
    }
    assert_eq!(world.refused(shell, wait_now(other)), Error::NotYet);
    let words = send(&mut world, shell, WAIT_NOW, [0; 4]);
    assert_eq!(words, Ok([tool, 0, 8, 0]));
    assert_eq!(world.refused(shell, wait_now(tool)), Error::NotFound);
}

#[test]
fn wait_now_can_keep_the_result() {
    let mut world = World::new();
    let shell = world.unix(2000);
    let children = [(); 3].map(|()| world.spawn(shell, &[]));
    world.exit(children[1], 1);
    world.exit(children[0], 0);
    let usage = world.usage(shell);
    for _ in 0..3 {
        // The one that has ended first comes first, every time.
        let words = send(&mut world, shell, WAIT_NOW, [0, 1, 0, 0]);
        assert_eq!(words, Ok([children[1], 0, 1, 0]));
        let words = send(&mut world, shell, WAIT_NOW, [children[0], 1, 0, 0]);
        assert_eq!(words, Ok([children[0], 0, 0, 0]));
        assert_eq!(world.usage(shell), usage);
    }
    assert_eq!(world.how(shell, children[0]), Ending::Exited { code: 0 });
    let words = send(&mut world, shell, WAIT_NOW, [0, 1, 0, 0]);
    assert_eq!(words, Ok([children[1], 0, 1, 0]));
    // `wait` finds it too.
    world.ok(shell, wait(0));
    assert_eq!(world.refused(shell, wait_now(0)), Error::NotYet);
    assert_eq!(world.usage(shell).1, 100);
}

#[test]
fn wait_now_has_its_errors_in_order() {
    let mut world = World::new();
    let shell = world.unix(2000);
    let stranger = world.spawn(1, &[]);
    let cases = [
        ([99, 2, 1, 0], invalid(Argument::Unused)),
        ([99, 2, 0, 0], invalid(Argument::Word2)),
        ([0, u64::MAX, 0, 0], invalid(Argument::Word2)),
        ([0, 0, 0, 0], Error::NotFound),
        ([99, 1, 0, 0], Error::NotFound),
        ([stranger, 0, 0, 0], Error::NotFound),
        ([shell, 0, 0, 0], Error::NotFound),
    ];
    for (words, expected) in cases {
        let found = send(&mut world, shell, WAIT_NOW, words);
        assert_eq!(found, Err(expected), "{words:?}");
    }
    // One that is new would never end.
    let new = world.copy(shell);
    assert_eq!(world.refused(shell, wait_now(new)), Error::NotAllowed);
    assert_eq!(world.refused(shell, wait_now(0)), Error::NotFound);
    world.ok(shell, begin(new));
    assert_eq!(world.refused(shell, wait_now(new)), Error::NotYet);
    assert_eq!(world.refused(shell, wait_now(0)), Error::NotYet);
}

/// A program listens, and hears of both at one Notification.
#[test]
fn a_program_can_wait_for_ends_and_signals_at_the_same_time() {
    let mut world = World::new();
    let (shell, tool) = shell_and_tool(&mut world);
    world.ok(tool, handle(0, &[2]));
    let heard = world.listen_with(tool, tool);
    let copy = world.fork(tool);
    world.exit(copy, 3);
    assert_eq!(world.signals(), [heard]);
    assert_eq!(world.waiting(tool), SignalSet::EMPTY);
    assert_eq!(world.how(tool, copy), Ending::Exited { code: 3 });
    world.signal_to(shell, tool, 2);
    assert_eq!(world.signals(), [heard]);
    assert_eq!(fetch(&mut world, tool, &[2]).0, 2);
    // Without a Notification, everything else stays the same.
    world.subject.take_back(heard);
    world.signal_to(shell, tool, 2);
    assert!(world.signals().is_empty());
    assert_eq!(world.waiting(tool), set_of(&[2]));
}
