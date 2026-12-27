//! Copies of programs and signals, as the stand-in for the root program carries them out.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use core::num::NonZeroU64;

use protocol::memory::{Access, Address, CHOICE_START, Limit, SharedAccess};
use protocol::programs::{
    self, Ending, PortRange, Priority, Recipients, Signal, SignalSet, StartAddress,
};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::root::{Root, RootCalls};
use runtime::slots::FreeSlots;
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, StandIn};

use crate::common::{name, number};

type Stand = StandIn<RootStandIn>;

const PAGE: u64 = 4096;

const fn failure(error: Error) -> Failure {
    Failure::Error(error)
}

const NOT_FOUND: Failure = failure(Error::NotFound);
const NOT_ALLOWED: Failure = failure(Error::NotAllowed);
const GONE: Failure = failure(Error::Gone);

fn as_program(stand_in: &Stand, program: ProgramNumber) -> Root<Client<'_, RootStandIn>> {
    Root::with_calls(stand_in.client(program.get()))
}

fn at(address: u64) -> Address {
    Address::new(address).unwrap()
}

fn start() -> StartAddress {
    StartAddress::new(0x40_0000).unwrap()
}

fn priority() -> Priority {
    Priority::new(5).unwrap()
}

fn signal(number: u64) -> Signal {
    Signal::new(number).unwrap()
}

fn set(numbers: &[u64]) -> SignalSet {
    let signals = numbers.iter().map(|number| signal(*number));
    signals.fold(SignalSet::EMPTY, SignalSet::with)
}

const fn to(program: ProgramNumber) -> Recipients {
    Recipients::Program(program.get())
}

/// Starts a program with `create` and `begin`.
fn run<C: RootCalls>(root: &Root<C>, limit: u64) -> ProgramNumber {
    let limit = Limit::new(limit).unwrap();
    let program = root.create(limit, priority(), false).unwrap();
    root.begin(program, start(), 0).unwrap();
    program
}

fn here<C: RootCalls>(root: &Root<C>) -> ProgramNumber {
    root.create_here(priority(), false).unwrap()
}

/// Copies the caller completely.
fn copy<C: RootCalls>(root: &Root<C>) -> ProgramNumber {
    let (copy, mut next) = root.copy(None).unwrap();
    while let Some(address) = next {
        next = root.copy(Some((copy, address))).unwrap().1;
    }
    copy
}

fn used<C: RootCalls>(root: &Root<C>) -> u64 {
    root.usage().unwrap().used
}

#[test]
fn only_a_program_with_copies_can_pass_it_on() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    let limit = Limit::new(200).unwrap();
    let program = root.create(limit, priority(), false).unwrap();
    assert!(!stand_in.server().has_copies(program));
    assert_eq!(root.allow_copies(number(13)), Err(NOT_FOUND));
    stand_in.server().forbid_copies(number(12));
    assert_eq!(root.allow_copies(program), Err(NOT_ALLOWED));
    let other = as_program(&stand_in, number(13));
    assert_eq!(other.allow_copies(program), Err(NOT_FOUND));
    let second = other.create(limit, priority(), false).unwrap();
    other.allow_copies(second).unwrap();
    other.allow_copies(second).unwrap();
    other.begin(second, start(), 0).unwrap();
    assert_eq!(other.allow_copies(second), Err(NOT_ALLOWED));
    assert!(as_program(&stand_in, second).copy(None).is_ok());
}

#[test]
fn a_program_without_copies_or_a_fixed_one_cannot_be_copied() {
    let stand_in = StandIn::root();
    let init = as_program(&stand_in, ProgramNumber::INIT);
    // `init`, and whoever it gives something.
    assert_eq!(init.copy(None), Err(NOT_ALLOWED));
    let limit = Limit::new(200).unwrap();
    let program = init.create(limit, priority(), false).unwrap();
    init.allow_copies(program).unwrap();
    let ports = PortRange::new(0x3f8, 8).unwrap();
    init.give_ports(program, ports).unwrap();
    init.begin(program, start(), 0).unwrap();
    let driver = as_program(&stand_in, program);
    assert_eq!(driver.create_here(priority(), false), Err(NOT_ALLOWED));
    // It can still send signals, and say which ones it handles.
    assert_eq!(driver.handle(set(&[2]), None), Ok(SignalSet::EMPTY));

    let server = as_program(&stand_in, number(7));
    server.offer(name("echo"), &mut FreeSlots::new()).unwrap();
    assert_eq!(server.copy(None), Err(NOT_ALLOWED));
    stand_in.server().fix(number(12));
    assert_eq!(
        as_program(&stand_in, number(12)).copy(None),
        Err(NOT_ALLOWED)
    );
    stand_in.server().forbid_copies(number(13));
    let plain = as_program(&stand_in, number(13));
    assert_eq!(plain.copy(None), Err(NOT_ALLOWED));
    assert_eq!(plain.create_here(priority(), false), Err(NOT_ALLOWED));
    assert_eq!(plain.handle(set(&[2]), None), Err(NOT_ALLOWED));
    assert_eq!(plain.set_group(None, None), Err(NOT_ALLOWED));
    // These need no permission.
    assert_eq!(plain.send_signal(Recipients::Pot, None), Ok(0));
    assert_eq!(plain.next_signal(set(&[2])), Ok((None, SignalSet::EMPTY)));
    assert!(plain.group_of(None).is_ok());
}

#[test]
fn a_pot_shares_one_limit() {
    let stand_in = StandIn::root();
    let shell = as_program(&stand_in, number(20));
    stand_in
        .server()
        .set_limit(number(20), Limit::new(20_000).unwrap());
    let limit = Limit::new(16_384).unwrap();
    let bash = shell.create(limit, priority(), false).unwrap();
    shell.allow_copies(bash).unwrap();
    shell.begin(bash, start(), 0).unwrap();
    let bash = as_program(&stand_in, bash);
    let _memory = bash.map(500, Access::ReadWrite).unwrap();
    assert_eq!(used(&bash), 580);
    let child = copy(&bash);
    let copied = as_program(&stand_in, child);
    assert_eq!(used(&bash), 1160);
    assert_eq!(used(&shell), 80 + 16_384);
    assert_eq!(bash.stop(child), Ok(()));
    assert_eq!(used(&bash), 660);
    assert_eq!(bash.wait(child), Ok(Ending::Stopped));
    assert_eq!(used(&bash), 580);
    assert_eq!(copied.usage().unwrap_err(), GONE);

    // What a program of a pot starts with `create` counts for the pot, as `given`.
    let child = copy(&bash);
    bash.begin(child, start(), 0).unwrap();
    let child = as_program(&stand_in, child);
    run(&child, 100);
    let usage = bash.usage().unwrap();
    assert_eq!((usage.used, usage.given), (1260, 100));
    assert_eq!(usage.limit.get(), 16_384);
    assert_eq!(child.usage().unwrap(), usage);
    // One can use up what the others leave.
    let rest = Limit::new(16_384 - 1260).unwrap();
    child.create(rest, priority(), false).unwrap();
    let full = bash.map(1, Access::Read).unwrap_err();
    assert_eq!(full, failure(Error::LimitReached));
    let none = bash.create_here(priority(), false);
    assert_eq!(none, Err(failure(Error::OutOfMemory)));
    assert_eq!(bash.copy(None), Err(failure(Error::OutOfMemory)));
}

#[test]
fn a_pot_has_64_programs_at_most() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    stand_in
        .server()
        .set_limit(number(12), Limit::new(20_000).unwrap());
    let programs: Vec<_> = (1..64).map(|_| here(&root)).collect();
    let full = failure(Error::LimitReached);
    assert_eq!(root.create_here(priority(), false), Err(full));
    assert_eq!(root.copy(None), Err(full));
    // An ended one counts until somebody has asked.
    root.stop(programs[0]).unwrap();
    assert_eq!(root.copy(None), Err(full));
    root.wait(programs[0]).unwrap();
    assert!(root.copy(None).is_ok());
}

#[test]
fn a_copy_has_the_same_contents_in_its_own_pages() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    let owner = as_program(&stand_in, number(7));
    let lent = owner.map(1, Access::ReadWrite).unwrap();
    let share = owner.share(&lent, SharedAccess::ReadWrite, number(12));
    let borrowed = root
        .map_shared(share.unwrap(), Some(at(0x5000_0000)))
        .unwrap();
    let memory = root.map(300, Access::ReadWrite).unwrap();
    memory.write(299 * 4096, b"Hyle").unwrap();
    let code = root.map_at(at(0x6000_0000), 1, Access::Read).unwrap();
    let shared = root.share(&code, SharedAccess::Read, number(7)).unwrap();
    assert!(shared > 0);
    root.handle(set(&[2]), None).unwrap();
    root.send_signal(to(number(12)), Some(signal(2))).unwrap();

    let (child, next) = root.copy(None).unwrap();
    // 256 Pages in the order of their addresses, and here the code comes first.
    let next = next.unwrap();
    assert_eq!(next.get(), CHOICE_START + 255 * PAGE);
    let wrong = NonZeroU64::new(next.get() + PAGE).unwrap();
    let refused = root.copy(Some((child, wrong)));
    let argument = Error::InvalidArgument(Argument::Word2);
    assert_eq!(refused, Err(failure(argument)));
    // An incomplete copy takes no other request.
    assert_eq!(root.begin(child, start(), 0), Err(NOT_ALLOWED));
    assert_eq!(root.allow_copies(child), Err(NOT_ALLOWED));
    assert_eq!(root.set_name(child, name("x")), Err(NOT_ALLOWED));
    assert_eq!(root.wait(child), Err(NOT_ALLOWED));
    assert_eq!(root.handle(set(&[3]), Some(child)), Ok(set(&[2])));
    assert_eq!(root.set_group(Some(child), None), Ok(()));
    // What is written before its Page is copied is in the copy.
    memory.write(299 * 4096, b"late").unwrap();
    assert_eq!(root.copy(Some((child, next))), Ok((child, None)));
    assert_eq!(root.copy(Some((child, next))), Err(NOT_ALLOWED));
    assert_eq!(root.copy(Some((number(999), next))), Err(NOT_FOUND));

    {
        let server = stand_in.server();
        let last = CHOICE_START + 299 * PAGE;
        let (bytes, access) = server.page(child, last).unwrap();
        assert_eq!((&bytes[..4], access), (&b"late"[..], Access::ReadWrite));
        let (_, access) = server.page(child, code.address().get()).unwrap();
        assert_eq!(access, Access::Read);
        assert!(server.page(child, borrowed.address().get()).is_none());
        assert!(server.has_copies(child));
        // Signals from before the copy do not wait at it.
        assert_eq!(server.waiting_signals(child), SignalSet::EMPTY);
        assert_eq!(server.handled_signals(child), set(&[3]));
    }
    memory.write(299 * 4096, b"mine").unwrap();
    let server = stand_in.server();
    let (bytes, _) = server.page(child, CHOICE_START + 299 * PAGE).unwrap();
    assert_eq!(&bytes[..4], b"late");
}

#[test]
fn a_copy_fails_without_room_only_when_it_copies_nothing() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    stand_in
        .server()
        .set_limit(number(12), Limit::new(80 + 300 + 100).unwrap());
    let _memory = root.map(300, Access::ReadWrite).unwrap();
    let (child, next) = root.copy(None).unwrap();
    let next = next.unwrap();
    assert_eq!(used(&root), 480);
    let full = failure(Error::OutOfMemory);
    assert_eq!(root.copy(Some((child, next))), Err(full));
    // The copy stays as it is.
    stand_in
        .server()
        .set_limit(number(12), Limit::new(760).unwrap());
    // Again at most 256 in one request.
    let (_, next) = root.copy(Some((child, next))).unwrap();
    assert_eq!(root.copy(Some((child, next.unwrap()))), Ok((child, None)));
}

#[test]
fn become_replaces_the_contents_and_keeps_the_program() {
    let stand_in = StandIn::root();
    let shell = as_program(&stand_in, number(20));
    let bash = shell
        .create(Limit::new(1000).unwrap(), priority(), false)
        .unwrap();
    shell.allow_copies(bash).unwrap();
    shell.set_name(bash, name("bash")).unwrap();
    shell.allow_inspect(bash).ok();
    shell.begin(bash, start(), 0).unwrap();
    let root = as_program(&stand_in, bash);
    let _memory = root.map(10, Access::ReadWrite).unwrap();
    let child = run(&root, 100);
    let new = here(&root);
    let code = [7; 4096];
    root.fill(new, at(0x40_0000), &code, Access::ReadExecute)
        .unwrap();

    let argument = Error::InvalidArgument(Argument::Word2);
    let nobody = root.become_program(number(999), start(), 0, SignalSet::EMPTY);
    assert_eq!(nobody, NOT_FOUND);
    let other_pot = root
        .create(Limit::new(100).unwrap(), priority(), false)
        .unwrap();
    let refused = root.become_program(other_pot, start(), 0, SignalSet::EMPTY);
    assert_eq!(refused, NOT_ALLOWED);
    let refused = root.become_program(child, start(), 0, SignalSet::EMPTY);
    assert_eq!(refused, NOT_ALLOWED);
    assert_ne!(nobody, failure(argument));

    let done = root.become_program(new, start(), 42, set(&[9, 17]));
    assert_eq!(done, GONE);
    {
        let server = stand_in.server();
        assert_eq!(server.start_of(bash), Some((start(), 42)));
        assert_eq!(server.handled_signals(bash), set(&[17]));
        let (bytes, access) = server.page(bash, 0x40_0000).unwrap();
        assert_eq!((bytes, access), (&code[..], Access::ReadExecute));
    }
    assert_eq!(used(&root), 80 + 1 + 100 + 100);
    assert_eq!(root.stop(new), Err(NOT_FOUND));
    assert_eq!(root.stop(child), Ok(()));
}

#[test]
fn become_ends_by_a_signal_that_the_new_contents_do_not_handle() {
    let stand_in = StandIn::root();
    let shell = as_program(&stand_in, number(20));
    let program = run(&shell, 500);
    stand_in.server().set_creator(program, number(20));
    let root = as_program(&stand_in, program);
    // It has no permission yet.
    assert_eq!(root.create_here(priority(), false), Err(NOT_ALLOWED));
    let original = as_program(&stand_in, number(12));
    original.handle(set(&[2, 3]), None).unwrap();
    let new = here(&original);
    original
        .send_signal(to(number(12)), Some(signal(3)))
        .unwrap();
    original
        .send_signal(to(number(12)), Some(signal(2)))
        .unwrap();
    let done = original.become_program(new, start(), 0, set(&[3]));
    assert_eq!(done, GONE);
    assert_eq!(original.usage().unwrap_err(), GONE);
}

#[test]
fn wait_now_never_waits_and_can_keep_the_result() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    assert_eq!(root.wait_now(None, false), Err(NOT_FOUND));
    assert_eq!(root.wait_now(Some(number(13)), false), Err(NOT_FOUND));
    let limit = Limit::new(100).unwrap();
    let new = root.create(limit, priority(), false).unwrap();
    assert_eq!(root.wait_now(Some(new), false), Err(NOT_ALLOWED));
    root.begin(new, start(), 0).unwrap();
    assert_eq!(root.wait_now(Some(new), true), Ok(None));
    assert_eq!(root.wait_now(None, false), Ok(None));
    let refused = stand_in.client(12).ask(programs::Request::WaitNow {
        program: None,
        keep: false,
    });
    assert_eq!(refused, Err(failure(Error::NotYet)));
    stand_in.end(new.get());
    let ended = Ok(Some((new, Ending::Exited { code: 0 })));
    assert_eq!(root.wait_now(None, true), ended);
    assert_eq!(root.wait_now(Some(new), false), ended);
    assert_eq!(root.wait_now(Some(new), false), Err(NOT_FOUND));
}

#[test]
fn signals_wait_end_or_are_lost() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    let child = copy(&root);
    root.begin(child, start(), 0).unwrap();
    let other = as_program(&stand_in, child);
    other.handle(set(&[2, 5]), None).unwrap();
    // 17 never ends a program.
    assert_eq!(root.send_signal(to(child), Some(Signal::CHILD)), Ok(1));
    assert_eq!(root.send_signal(to(child), Some(signal(5))), Ok(1));
    assert_eq!(root.send_signal(to(child), Some(signal(2))), Ok(1));
    assert_eq!(root.send_signal(to(child), Some(signal(2))), Ok(1));
    assert_eq!(
        other.next_signal(SignalSet::EMPTY),
        Ok((None, set(&[2, 5])))
    );
    assert_eq!(
        other.next_signal(set(&[5, 7])),
        Ok((Some(signal(5)), set(&[2])))
    );
    assert_eq!(root.send_signal(to(child), None), Ok(1));
    assert_eq!(root.send_signal(to(child), Some(Signal::KILL)), Ok(1));
    let ended = Ending::Signalled(Signal::KILL);
    assert_eq!(root.wait_now(Some(child), true), Ok(Some((child, ended))));
    // It is still found, and ignores the signal.
    assert_eq!(root.send_signal(to(child), Some(signal(3))), Ok(1));
    assert_eq!(root.wait(child), Ok(ended));
    assert_eq!(root.send_signal(to(child), None), Err(NOT_FOUND));
}

#[test]
fn a_new_program_gets_its_signals_at_begin() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    let [first, second, third] = [(); 3].map(|()| here(&root));
    root.handle(set(&[3]), Some(first)).unwrap();
    for program in [first, second] {
        root.send_signal(to(program), Some(Signal::CHILD)).unwrap();
        root.send_signal(to(program), Some(signal(3))).unwrap();
    }
    root.begin(first, start(), 0).unwrap();
    assert_eq!(stand_in.server().waiting_signals(first), set(&[3]));
    // It never runs.
    assert_eq!(root.begin(second, start(), 0), Ok(()));
    let ended = Ending::Signalled(signal(3));
    assert_eq!(root.wait(second), Ok(ended));
    assert_eq!(stand_in.server().start_of(second), None);
    // Only 9 ends a new one at once.
    root.send_signal(to(third), Some(Signal::KILL)).unwrap();
    assert_eq!(root.wait(third), Ok(Ending::Signalled(Signal::KILL)));
}

#[test]
fn an_unhandled_signal_at_the_caller_ends_it() {
    let stand_in = StandIn::root();
    for way in [0, 1] {
        let program = number(12 + way);
        let root = as_program(&stand_in, program);
        if way == 0 {
            let sent = root.send_signal(to(program), Some(signal(2)));
            assert_eq!(sent, Err(GONE));
        } else {
            root.handle(set(&[2]), None).unwrap();
            root.send_signal(to(program), Some(signal(2))).unwrap();
            assert_eq!(root.handle(SignalSet::EMPTY, None), Err(GONE));
        }
        assert_eq!(root.usage().unwrap_err(), GONE);
    }
}

#[test]
fn handle_and_send_signal_check_in_order() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    assert_eq!(root.handle(set(&[2]), Some(number(13))), Err(NOT_FOUND));
    let child = here(&root);
    root.begin(child, start(), 0).unwrap();
    assert_eq!(root.handle(set(&[2]), Some(child)), Err(NOT_ALLOWED));
    assert_eq!(root.send_signal(to(number(99)), None), Err(NOT_FOUND));
    let group = Recipients::Group(99);
    assert_eq!(root.send_signal(group, None), Err(NOT_FOUND));
    // A program may send to a pot whose first program it has created, but not back.
    let apart = run(&root, 100);
    assert_eq!(root.send_signal(to(apart), None), Ok(1));
    let apart = as_program(&stand_in, apart);
    assert_eq!(apart.send_signal(to(number(12)), None), Err(NOT_FOUND));
    assert_eq!(apart.group_of(Some(number(12))), Err(NOT_FOUND));
}

#[test]
fn signals_go_to_groups_and_pots() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    let [first, second] = [(); 2].map(|()| here(&root));
    root.set_group(Some(second), Some(first)).unwrap();
    let group = Recipients::Group(first.get());
    assert_eq!(root.send_signal(group, None), Ok(2));
    assert_eq!(root.send_signal(Recipients::Pot, None), Ok(2));
    // The caller is left out, and alone in its group there is nobody.
    let own = Recipients::Group(12);
    assert_eq!(root.send_signal(own, Some(signal(2))), Ok(0));
    assert_eq!(root.send_signal(group, Some(signal(2))), Ok(2));
    for program in [first, second] {
        assert_eq!(stand_in.server().waiting_signals(program), set(&[2]));
    }
}

#[test]
fn set_group_checks_in_order() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    let child = here(&root);
    let apart = run(&root, 100);
    let ended = here(&root);
    root.stop(ended).unwrap();
    assert_eq!(root.set_group(Some(number(99)), None), Err(NOT_FOUND));
    assert_eq!(root.set_group(Some(ended), None), Err(NOT_FOUND));
    assert_eq!(root.set_group(Some(apart), None), Err(NOT_ALLOWED));
    // The first program of the pot stays in its own group.
    assert_eq!(root.set_group(None, Some(child)), Err(NOT_ALLOWED));
    assert_eq!(root.set_group(Some(child), Some(apart)), Err(NOT_ALLOWED));
    // An ended program still counts for its group, also for the group of another one.
    root.set_group(Some(child), Some(number(12))).unwrap();
    assert_eq!(stand_in.server().group(child), Some(number(12)));
    let last = here(&root);
    assert_eq!(root.set_group(Some(last), Some(ended)), Ok(()));
    assert_eq!(root.group_of(Some(ended)), Ok((ended, number(12))));
    root.wait(ended).unwrap();
    assert_eq!(root.group_of(Some(ended)), Err(NOT_FOUND));
    assert_eq!(root.group_of(Some(last)), Ok((ended, number(12))));
}

#[test]
fn the_end_of_a_program_sends_17_to_its_creator() {
    let stand_in = StandIn::root();
    let root = as_program(&stand_in, number(12));
    let notification = stand_in.notification();
    root.listen(notification).unwrap();
    let signals = || stand_in.signals(notification);
    assert_eq!(signals(), 1);
    let child = run(&root, 100);
    // Not handled: lost, but the Notification is signalled.
    stand_in.end(child.get());
    assert_eq!(signals(), 2);
    assert_eq!(root.next_signal(set(&[17])), Ok((None, SignalSet::EMPTY)));
    root.handle(set(&[17]), None).unwrap();
    let child = run(&root, 100);
    root.stop(child).unwrap();
    assert_eq!(signals(), 3);
    let next = root.next_signal(set(&[17]));
    assert_eq!(next, Ok((Some(Signal::CHILD), SignalSet::EMPTY)));
}

/// The example at the end of `docs/spec/copies.md`, without the streams.
#[test]
fn the_example_of_the_page() {
    let stand_in = StandIn::root();
    let shell = as_program(&stand_in, number(20));
    stand_in
        .server()
        .set_limit(number(20), Limit::new(10_000).unwrap());
    let bash = shell
        .create(Limit::new(2000).unwrap(), priority(), false)
        .unwrap();
    shell.allow_copies(bash).unwrap();
    shell.begin(bash, start(), 0).unwrap();
    let root = as_program(&stand_in, bash);
    // 1
    root.handle(set(&[2, 17]), None).unwrap();
    root.listen(stand_in.notification()).unwrap();
    // 2 and 3
    let _memory = root.map(300, Access::ReadWrite).unwrap();
    let child = copy(&root);
    // 4
    root.begin(child, start(), 0).unwrap();
    // 6 and 7
    let sed = as_program(&stand_in, child);
    let new = here(&sed);
    let code = [1; 4096];
    sed.fill(new, at(0x40_0000), &code, Access::ReadExecute)
        .unwrap();
    assert_eq!(sed.become_program(new, start(), 0, set(&[17])), GONE);
    // 8
    let group = Recipients::Group(bash.get());
    assert_eq!(shell.send_signal(group, Some(signal(2))), Ok(2));
    // 9 to 12
    let all = set(&[2, 17]);
    let first = root.next_signal(all);
    assert_eq!(first, Ok((Some(signal(2)), set(&[17]))));
    let second = root.next_signal(all);
    assert_eq!(second, Ok((Some(Signal::CHILD), SignalSet::EMPTY)));
    let ended = Ending::Signalled(signal(2));
    assert_eq!(ended.words(), [515, 0, 0]);
    assert_eq!(root.wait_now(None, false), Ok(Some((child, ended))));
}
