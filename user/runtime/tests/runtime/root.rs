//! Asking the root program: what is split, and what is undone.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use abi::SlotName;
use protocol::memory::{self, Access, Address, CHOICE_START, MAP_END, MAP_START, SharedAccess};
use protocol::programs::{self, Ending, Permission, PortRange, Priority, StartAddress};
use protocol::{Argument, Error, Failure, Name, ProgramNumber};
use runtime::either::Either;
use runtime::root::{Root, RootCalls};
use runtime::slots::FreeSlots;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::{LIMIT, RootStandIn};

const PAGE: u64 = 4096;
/// The largest range of one request, in bytes.
const MIB: u64 = 1 << 20;

fn number(program: u64) -> ProgramNumber {
    ProgramNumber::new(program).unwrap()
}

fn address(address: u64) -> Address {
    Address::new(address).unwrap()
}

fn name(text: &str) -> Name {
    Name::new(text).unwrap()
}

const fn failure(error: Error) -> Failure {
    Failure::Error(error)
}

/// What a request for memory names: its operation, the address or 0, and the Pages.
fn memory_requests(stand_in: &StandIn<RootStandIn>) -> Vec<(&'static str, u64, u64)> {
    let server = stand_in.server();
    let requests = server.requests().iter();
    requests
        .filter_map(|(_, request)| match request {
            Either::First(memory::Request::Map { place, .. }) => Some(match place {
                memory::Place::Any(pages) => ("map", 0, pages.get()),
                memory::Place::At(range) => ("map", range.address().get(), range.pages().get()),
            }),
            Either::First(memory::Request::Unmap { range }) => {
                Some(("unmap", range.address().get(), range.pages().get()))
            }
            _ => None,
        })
        .collect()
}

fn used(root: &Root<impl RootCalls>) -> u64 {
    root.usage().unwrap().used
}

#[test]
fn a_large_range_takes_several_requests() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(12));
    let memory = root.map(600, Access::ReadWrite).unwrap();
    assert_eq!(
        (memory.address().get(), memory.pages()),
        (CHOICE_START, 600)
    );
    assert_eq!(memory.size(), 600 * 4096);
    let last = 600 * PAGE - 5;
    assert_eq!(memory.write(last, b"locOS"), Ok(()));
    let mut copy = [0; 5];
    assert_eq!(memory.read(last, &mut copy), Ok(()));
    assert_eq!(&copy, b"locOS");
    assert_eq!(used(&root), 680);
    assert_eq!(root.unmap(memory), Ok(()));
    assert_eq!(used(&root), 80);

    let expected = [
        ("map", 0, 256),
        ("map", CHOICE_START + MIB, 256),
        ("map", CHOICE_START + 2 * MIB, 88),
        ("unmap", CHOICE_START, 256),
        ("unmap", CHOICE_START + MIB, 256),
        ("unmap", CHOICE_START + 2 * MIB, 88),
    ];
    assert_eq!(memory_requests(&stand_in), expected);
}

#[test]
fn ranges_that_fit_take_one_request() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(12));
    for pages in [1, 255, 256] {
        let memory = root.map(pages, Access::ReadWrite).unwrap();
        assert_eq!(memory.pages(), pages);
        root.unmap(memory).unwrap();
    }
    assert_eq!(memory_requests(&stand_in).len(), 6);
}

#[test]
fn if_a_later_piece_fails_the_others_are_undone() {
    for error in [Error::LimitReached, Error::OutOfMemory] {
        let stand_in = StandIn::root();
        let root = Root::with_calls(stand_in.client(12));
        // The third piece fails.
        stand_in.server().refuse_after(2, error);
        let result = root.map(1000, Access::ReadWrite);
        assert_eq!(result.unwrap_err(), failure(error));
        assert_eq!(used(&root), 80);
        let expected = [
            ("map", 0, 256),
            ("map", CHOICE_START + MIB, 256),
            ("map", CHOICE_START + 2 * MIB, 256),
            // The last one first.
            ("unmap", CHOICE_START + MIB, 256),
            ("unmap", CHOICE_START, 256),
        ];
        assert_eq!(memory_requests(&stand_in), expected);
    }
}

#[test]
fn the_real_limit_undoes_a_large_range_too() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(12));
    let most = LIMIT - 80;
    let result = root.map(most + 1, Access::ReadWrite);
    assert_eq!(result.unwrap_err(), failure(Error::LimitReached));
    assert_eq!(used(&root), 80);
    let memory = root.map(most, Access::ReadWrite).unwrap();
    assert_eq!((memory.pages(), used(&root)), (most, LIMIT));
}

#[test]
fn a_large_range_goes_around_what_is_in_the_way() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(12));
    // Behind a hole of 300 Pages, so the first piece fits there, but not the second one.
    let obstacle = CHOICE_START + 300 * PAGE;
    let _obstacle = root.map_at(address(obstacle), 1, Access::Read).unwrap();
    let memory = root.map(512, Access::ReadWrite).unwrap();
    assert_eq!(memory.address().get(), CHOICE_START + 2 * MIB);
    assert_eq!(used(&root), 80 + 1 + 512);
    // A small one still finds the hole.
    let small = root.map(256, Access::ReadWrite).unwrap();
    assert_eq!(small.address().get(), CHOICE_START);
}

#[test]
fn a_range_at_a_certain_address_does_not_move() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(12));
    let start = 0x5000_0000;
    let _obstacle = root.map_at(address(start + 400 * PAGE), 1, Access::Read);
    let result = root.map_at(address(start), 600, Access::ReadWrite);
    assert_eq!(result.unwrap_err(), failure(Error::AlreadyExists));
    assert_eq!(used(&root), 81);
    let memory = root
        .map_at(address(start), 400, Access::ReadExecute)
        .unwrap();
    assert_eq!((memory.address().get(), memory.pages()), (start, 400));
    // Nobody may write there.
    assert!(memory.write(0, &[1]).is_err());
    assert!(memory.read(0, &mut [0]).is_ok());
}

#[test]
fn impossible_sizes_and_addresses_send_no_request() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(12));
    let wrong = |argument| failure(Error::InvalidArgument(argument));
    let all = (MAP_END - MAP_START) / PAGE;
    for pages in [0, all + 1, u64::MAX] {
        let result = root.map(pages, Access::Read);
        assert_eq!(result.unwrap_err(), wrong(Argument::Word2), "{pages}");
    }
    let last = address(MAP_END - PAGE);
    for (pages, argument) in [
        (0, Argument::Word2),
        (u64::MAX, Argument::Word2),
        (2, Argument::Word1),
        (1 << 51, Argument::Word1),
    ] {
        let result = root.map_at(last, pages, Access::Read);
        assert_eq!(result.unwrap_err(), wrong(argument), "{pages}");
    }
    assert_eq!(stand_in.server().requests().len(), 0);
}

#[test]
fn two_programs_share_memory() {
    let stand_in = StandIn::root();
    let [owner, other, stranger] = [7, 12, 13].map(|n| Root::with_calls(stand_in.client(n)));
    let memory = owner.map(2, Access::ReadWrite).unwrap();
    let share = owner.share(&memory, SharedAccess::ReadWrite, number(12));
    let share = share.unwrap();
    let error = stranger.map_shared(share, None).unwrap_err();
    assert_eq!(error, failure(Error::NotFound));
    let shared = other.map_shared(share, None).unwrap();
    assert_eq!((shared.pages(), shared.access()), (2, Access::ReadWrite));
    shared.write(5000, b"42").unwrap();
    let mut copy = [0; 2];
    memory.read(5000, &mut copy).unwrap();
    assert_eq!(&copy, b"42");
    let error = other.map_shared(share, None).unwrap_err();
    assert_eq!(error, failure(Error::AlreadyExists));

    // Only for reading.
    let share = owner.share(&memory, SharedAccess::Read, number(12));
    let shared = other.map_shared(share.unwrap(), None).unwrap();
    assert!(shared.write(0, &[1]).is_err());

    // One request has one number, so a larger range cannot be shared at once.
    let large = owner.map(257, Access::ReadWrite).unwrap();
    let error = owner.share(&large, SharedAccess::Read, number(12));
    let wrong = Error::InvalidArgument(Argument::Word2);
    assert_eq!(error, Err(failure(wrong)));
}

#[repr(align(4096))]
struct Pages([u8; 130 * 4096]);

/// Pages of which each is filled with its own number.
fn numbered() -> Box<Pages> {
    let mut pages = Box::new(Pages([0; 130 * 4096]));
    for (page, number) in pages.0.chunks_mut(4096).zip(1..) {
        page.fill(number);
    }
    pages
}

#[test]
fn fill_copies_64_pages_at_a_time() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(1));
    let limit = memory::Limit::new(300).unwrap();
    let program = root
        .create(limit, Priority::new(5).unwrap(), false)
        .unwrap();
    let source = numbered();
    let start = 0x40_0000;
    let result = root.fill(program, address(start), &source.0, Access::ReadExecute);
    assert_eq!(result, Ok(()));
    let server = stand_in.server();
    // `create`, and 64 + 64 + 2 Pages.
    assert_eq!(server.requests().len(), 4);
    for (index, expected) in (0..130).zip(1..) {
        let page = server.page(program, start + index * PAGE);
        assert_eq!(page, Some((&[expected; 4096][..], Access::ReadExecute)));
    }
    assert_eq!(server.page(program, start + 130 * PAGE), None);
}

#[test]
fn fill_refuses_what_no_request_can_say() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(1));
    let source = numbered();
    let fill = |at, source: &[u8]| root.fill(number(1000), address(at), source, Access::Read);
    let wrong = |argument| Err(failure(Error::InvalidArgument(argument)));
    assert_eq!(fill(0x40_0000, &[]), wrong(Argument::Word4));
    assert_eq!(fill(0x40_0000, &source.0[..5000]), wrong(Argument::Word4));
    assert_eq!(
        fill(MAP_END - PAGE, &source.0[..8192]),
        wrong(Argument::Word2)
    );
    assert_eq!(stand_in.server().requests().len(), 0);
}

#[test]
fn a_program_lives_and_ends() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(1));
    let limit = memory::Limit::new(80).unwrap();
    let create = || {
        root.create(limit, Priority::new(5).unwrap(), false)
            .unwrap()
    };
    let [first, second] = [create(), create()];
    assert_eq!(root.wait_for_any(), Err(failure(Error::NotFound)));
    assert_eq!(root.wait(first), Err(failure(Error::NotAllowed)));
    root.allow(first, Permission::Connect, name("echo"))
        .unwrap();
    let start = StartAddress::new(0x40_0000).unwrap();
    root.begin(first, start, 3).unwrap();
    assert_eq!(root.begin(first, start, 3), Err(failure(Error::NotAllowed)));
    let child = stand_in.client(first.get());
    let ended = child.ask(programs::Request::Exit { code: 9 });
    assert_eq!(ended, Err(failure(Error::Gone)));
    root.stop(second).unwrap();
    assert_eq!(root.wait_for_any(), Ok((first, Ending::Exited { code: 9 })));
    assert_eq!(root.wait(second), Ok(Ending::Stopped));
    assert_eq!(root.wait(second), Err(failure(Error::NotFound)));
    assert_eq!(root.versions().map(|(a, b)| (a.get(), b.get())), Ok((1, 1)));
}

#[test]
fn objects_and_services_go_into_free_slots() {
    let stand_in = StandIn::root();
    let [server, client] = [7, 12].map(|n| Root::with_calls(stand_in.client(n)));
    let mut slots = FreeSlots::new();
    assert_eq!(server.make_notification(&mut slots), Ok(SlotName::own(3)));
    assert_eq!(server.make_reply(&mut slots), Ok(SlotName::own(4)));
    assert_eq!(server.offer(name("echo"), &mut slots), Ok(SlotName::own(5)));
    // A failure uses up no slot.
    let again = server.offer(name("echo"), &mut slots);
    assert_eq!(again, Err(failure(Error::AlreadyExists)));
    assert_eq!(slots.count(), 249);

    let mut slots = FreeSlots::new();
    let missing = client.connect(name("other"), &mut slots);
    assert_eq!(missing.unwrap_err(), failure(Error::NotFound));
    let connection = client.connect(name("echo"), &mut slots).unwrap();
    assert_eq!(connection.server(), Some(number(7)));
    assert_eq!(connection.slot(), SlotName::own(3));
    let later = client.connect_later(name("echo"), &mut slots).unwrap();
    assert_eq!(
        (later.server(), later.slot()),
        (Some(number(7)), SlotName::own(4))
    );
    assert_eq!(client.connection().server(), None);

    slots.delete(&mut stand_in.client(12), connection.slot());
    assert_eq!(slots.take(), Some(SlotName::own(3)));
}

#[test]
fn without_a_free_slot_nothing_is_asked() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(7));
    let mut slots = FreeSlots::new();
    while slots.take().is_some() {}
    let error = Err(failure(Error::LimitReached));
    assert_eq!(root.make_reply(&mut slots), error);
    assert_eq!(root.offer(name("echo"), &mut slots), error);
    assert_eq!(stand_in.server().requests().len(), 0);
}

#[test]
fn a_slot_that_is_not_empty_is_not_given_out_again() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(7));
    let first = root.make_reply(&mut FreeSlots::new());
    assert_eq!(first, Ok(SlotName::own(3)));
    // A second list does not know that slot 3 is in use.
    let mut slots = FreeSlots::new();
    assert_eq!(root.make_reply(&mut slots), Err(Failure::Malformed));
    assert_eq!(root.make_reply(&mut slots), Ok(SlotName::own(4)));
}

#[test]
fn a_program_hears_of_ended_programs_in_order() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(7));
    let notification = stand_in.notification();
    root.listen(notification).unwrap();
    assert_eq!(stand_in.signals(notification), 1);
    for program in [12, 13, 14] {
        root.watch(number(program)).unwrap();
    }
    root.watch(number(13)).unwrap();
    assert_eq!(root.next_gone(), Ok(None));
    stand_in.end(13);
    stand_in.end(12);
    assert_eq!(stand_in.signals(notification), 3);
    assert_eq!(root.next_gone(), Ok(Some(number(13))));
    assert_eq!(root.next_gone(), Ok(Some(number(12))));
    assert_eq!(root.next_gone(), Ok(None));
    assert_eq!(root.watch(number(13)), Err(failure(Error::NotFound)));
}

#[test]
fn a_program_can_stop_watching() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(7));
    root.listen(stand_in.notification()).unwrap();
    for program in [12, 13, 14] {
        root.watch(number(program)).unwrap();
    }
    assert_eq!(stand_in.server().watched(number(7)).len(), 3);
    root.unwatch(number(12)).unwrap();
    stand_in.end(12);
    stand_in.end(13);
    stand_in.end(14);
    // Also if it has ended already.
    root.unwatch(number(13)).unwrap();
    // Nobody watches this one, and nothing happens.
    root.unwatch(number(99)).unwrap();
    assert_eq!(root.next_gone(), Ok(Some(number(14))));
    assert_eq!(root.next_gone(), Ok(None));
    assert!(stand_in.server().watched(number(7)).is_empty());
}

#[test]
fn only_init_gives_ports_and_only_once() {
    let stand_in = StandIn::root();
    let [init, other] = [1, 7].map(|n| Root::with_calls(stand_in.client(n)));
    let limit = memory::Limit::new(80).unwrap();
    let priority = Priority::new(5).unwrap();
    let [first, second] = [init, other].map(|root| root.create(limit, priority, false).unwrap());
    let ports = PortRange::new(0x3f8, 8).unwrap();
    assert_eq!(
        other.give_ports(second, ports),
        Err(failure(Error::NotAllowed))
    );
    assert_eq!(
        other.give_ports(first, ports),
        Err(failure(Error::NotFound))
    );
    assert_eq!(init.give_ports(first, ports), Ok(()));
    assert_eq!(
        init.give_ports(first, ports),
        Err(failure(Error::AlreadyExists))
    );
    assert_eq!(stand_in.server().ports(first), Some(ports));
    assert_eq!(stand_in.server().ports(second), None);
}

/// The example about limits in `docs/spec/process-server.md`.
#[test]
fn a_family_shares_one_limit_and_ends_together() {
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    let create = |root: &Root<_>, limit| {
        let limit = memory::Limit::new(limit).unwrap();
        root.create(limit, Priority::new(5).unwrap(), false)
    };
    let begin = |root: &Root<_>, program| {
        root.begin(program, StartAddress::new(0x40_0000).unwrap(), 0)
            .unwrap();
        Root::with_calls(stand_in.client(program.get()))
    };
    let given = |root: &Root<_>| {
        let usage = root.usage().unwrap();
        assert_eq!(usage.used, 80 + usage.given);
        usage.given
    };
    let five = create(&init, 2000).unwrap();
    let five = begin(&init, five);
    assert_eq!(given(&five), 0);
    let six_number = create(&five, 1000).unwrap();
    assert_eq!(given(&five), 1000);
    let six = begin(&five, six_number);
    let seven_number = create(&six, 600).unwrap();
    let _ = begin(&six, seven_number);
    assert_eq!((given(&six), given(&five)), (600, 1000));
    // 6 has 320 left, and `map` cannot use what it has given away.
    assert_eq!(create(&six, 321), Err(failure(Error::LimitReached)));
    let refused = six.map(321, Access::Read).unwrap_err();
    assert_eq!(refused, failure(Error::LimitReached));

    init.listen(stand_in.notification()).unwrap();
    init.watch(seven_number).unwrap();
    five.stop(six_number).unwrap();
    assert_eq!(init.next_gone(), Ok(Some(seven_number)));
    assert_eq!(given(&five), 80);
    assert_eq!(five.wait(six_number), Ok(Ending::Stopped));
    assert_eq!(given(&five), 0);
    // Nobody gets a result for 7.
    assert_eq!(five.wait(seven_number), Err(failure(Error::NotFound)));
}
