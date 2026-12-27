//! Asking the root program: what is split, and what is undone.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::cell::Cell;

use abi::SlotName;
use protocol::memory::{
    self, Access, Address, CHOICE_START, DeviceAccess, DeviceAddress, DeviceRange, Limit, MAP_END,
    MAP_START, Pages, SharedAccess,
};
use protocol::pci::Place;
use protocol::programs::{
    self, Amount, Ending, Interrupt, PciArea, Permission, PortRange, PowerOff, Priority,
    ProgramState, Screen, StartAddress,
};
use protocol::{Argument, Error, Failure, ProgramNumber};
use runtime::buffer::OutsideBuffer;
use runtime::either::Either;
use runtime::kernel;
use runtime::root::{MarkError, Root, RootCalls};
use runtime::slots::FreeSlots;
use runtime::stand_in::StandIn;
use runtime::stand_in::root::{LIMIT, RootStandIn};

use crate::common::{name, number};

const PAGE: u64 = 4096;
/// The largest range of one request, in bytes.
const MIB: u64 = 1 << 20;

fn address(address: u64) -> Address {
    Address::new(address).unwrap()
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
    assert_eq!(memory.write(last, b"Hyle!"), Ok(()));
    let mut copy = [0; 5];
    assert_eq!(memory.read(last, &mut copy), Ok(()));
    assert_eq!(&copy, b"Hyle!");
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
struct AlignedPages([u8; 130 * 4096]);

/// Pages of which each is filled with its own number.
fn numbered() -> Box<AlignedPages> {
    let mut pages = Box::new(AlignedPages([0; 130 * 4096]));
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
    assert_eq!(
        root.versions().map(|(a, b)| (a.get(), b.get())),
        Ok((3, 10))
    );
}

#[test]
fn objects_and_services_go_into_free_slots() {
    let stand_in = StandIn::root();
    let [server, client] = [7, 12].map(|n| Root::with_calls(stand_in.client(n)));
    let mut slots = FreeSlots::new();
    assert_eq!(server.make_notification(&mut slots), Ok(SlotName::own(10)));
    assert_eq!(server.make_reply(&mut slots), Ok(SlotName::own(11)));
    assert_eq!(
        server.offer(name("echo"), &mut slots),
        Ok(SlotName::own(12))
    );
    // A failure uses up no slot.
    let again = server.offer(name("echo"), &mut slots);
    assert_eq!(again, Err(failure(Error::AlreadyExists)));
    assert_eq!(slots.count(), 230);

    let mut slots = FreeSlots::new();
    let missing = client.connect(name("other"), &mut slots);
    assert_eq!(missing.unwrap_err(), failure(Error::NotFound));
    let connection = client.connect(name("echo"), &mut slots).unwrap();
    assert_eq!(connection.server(), Some(number(7)));
    assert_eq!(connection.slot(), SlotName::own(10));
    let later = client.connect_later(name("echo"), &mut slots).unwrap();
    assert_eq!(
        (later.server(), later.slot()),
        (Some(number(7)), SlotName::own(11))
    );
    assert_eq!(client.connection().server(), None);

    slots.delete(&mut stand_in.client(12), connection.slot());
    assert_eq!(slots.take(), Some(SlotName::own(10)));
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
    assert_eq!(first, Ok(SlotName::own(10)));
    // A second list does not know that slot 10 is in use.
    let mut slots = FreeSlots::new();
    assert_eq!(root.make_reply(&mut slots), Err(Failure::Malformed));
    assert_eq!(root.make_reply(&mut slots), Ok(SlotName::own(11)));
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

#[test]
fn only_init_gives_more_ports_and_only_after_the_first() {
    let stand_in = StandIn::root();
    let [init, other] = [1, 7].map(|n| Root::with_calls(stand_in.client(n)));
    let limit = memory::Limit::new(80).unwrap();
    let priority = Priority::new(5).unwrap();
    let [first, second] = [init, other].map(|root| root.create(limit, priority, false).unwrap());
    let ports = [0xcf9, 0x604, 0x704, 0xb2, 0x80].map(|port| PortRange::new(port, 1).unwrap());
    // Before the question whether there are ports already.
    let not_allowed = other.give_more_ports(second, ports[1]);
    assert_eq!(not_allowed, Err(failure(Error::NotAllowed)));
    let not_found = Err(failure(Error::NotFound));
    assert_eq!(other.give_more_ports(first, ports[1]), not_found);
    assert_eq!(init.give_more_ports(first, ports[1]), not_found);
    init.give_ports(first, ports[0]).unwrap();
    assert!(stand_in.server().more_ports(first).is_empty());
    for more in &ports[1..4] {
        assert_eq!(init.give_more_ports(first, *more), Ok(()));
    }
    let one_too_many = init.give_more_ports(first, ports[4]);
    assert_eq!(one_too_many, Err(failure(Error::LimitReached)));
    assert_eq!(stand_in.server().ports(first), Some(ports[0]));
    assert_eq!(stand_in.server().more_ports(first), &ports[1..4]);
    assert!(stand_in.server().more_ports(second).is_empty());
}

#[test]
fn only_init_hears_how_to_switch_off() {
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    assert_eq!(init.power_off(), Ok(None));
    let power_off = PowerOff::from_words([0x604, 0, 0x2_00b2, 0]);
    assert!(power_off.is_some());
    stand_in.server().set_power_off(power_off);
    assert_eq!(init.power_off(), Ok(power_off));
    let other = Root::with_calls(stand_in.client(2));
    assert_eq!(other.power_off(), Err(failure(Error::NotAllowed)));
}

#[test]
fn only_init_hears_from_which_disk_hyle_has_started() {
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    assert_eq!(init.boot_disk(), Ok([0; 2]));
    stand_in.server().set_boot_disk([1, u64::MAX]);
    assert_eq!(init.boot_disk(), Ok([1, u64::MAX]));
    let other = Root::with_calls(stand_in.client(2));
    assert_eq!(other.boot_disk(), Err(failure(Error::NotAllowed)));
}

#[test]
fn only_init_reads_what_the_kernel_has_written() {
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    assert_eq!(init.kernel_text(0), Ok((0, [0; 24])));
    let text = "hyle: a line of the kernel\n";
    stand_in.server().set_kernel_text(text);
    let mut found = Vec::new();
    loop {
        let (length, bytes) = init.kernel_text(found.len() as u64).unwrap();
        if length == 0 {
            break;
        }
        assert!(bytes[length..].iter().all(|byte| *byte == 0));
        found.extend_from_slice(&bytes[..length]);
    }
    assert_eq!(found, text.as_bytes());
    assert_eq!(init.kernel_text(2048), Ok((0, [0; 24])));
    let too_far = Err(failure(Error::InvalidArgument(Argument::Word1)));
    let other = Root::with_calls(stand_in.client(2));
    assert_eq!(init.kernel_text(2049), too_far);
    assert_eq!(other.kernel_text(2049), too_far);
    assert_eq!(other.kernel_text(0), Err(failure(Error::NotAllowed)));
}

#[test]
fn the_last_words_lie_in_ten_registers() {
    let words = kernel::last_words(&"0123456789".repeat(9));
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    assert_eq!(bytes, "0123456789".repeat(8).as_bytes());
    assert_eq!(kernel::last_words(""), [0; 10]);
    // What the kernel cannot draw, and nothing that would end the text.
    let [first, ..] = kernel::last_words("a\0\n\u{e9}~ ");
    assert_eq!(&first.to_le_bytes(), b"a????~ \0");
}

#[test]
fn only_init_gives_interrupts_and_only_four() {
    let stand_in = StandIn::root();
    let [init, other] = [1, 7].map(|n| Root::with_calls(stand_in.client(n)));
    let limit = memory::Limit::new(80).unwrap();
    let priority = Priority::new(5).unwrap();
    let [first, second] = [init, other].map(|root| root.create(limit, priority, false).unwrap());
    let interrupt = |number| Interrupt::new(number).unwrap();
    let refused = |error| Err(failure(error));
    let result = other.give_interrupt(second, interrupt(1));
    assert_eq!(result, refused(Error::NotAllowed));
    let result = other.give_interrupt(first, interrupt(1));
    assert_eq!(result, refused(Error::NotFound));
    let numbers = [12, 1, 176, 0].map(interrupt);
    for number in numbers {
        assert_eq!(init.give_interrupt(first, number), Ok(()));
        let twice = init.give_interrupt(first, number);
        assert_eq!(twice, refused(Error::AlreadyExists));
    }
    let fifth = init.give_interrupt(first, interrupt(2));
    assert_eq!(fifth, refused(Error::LimitReached));
    assert_eq!(stand_in.server().interrupts(first), numbers);
    assert!(stand_in.server().interrupts(second).is_empty());
    // A program that has begun gets none, also if there is room.
    let third = init.create(limit, priority, false).unwrap();
    init.begin(third, StartAddress::new(0x40_0000).unwrap(), 0)
        .unwrap();
    let late = init.give_interrupt(third, interrupt(1));
    assert_eq!(late, refused(Error::NotAllowed));
}

#[test]
fn only_init_gives_shares_and_a_family_uses_the_same_one() {
    let stand_in = StandIn::root();
    let [init, other] = [1, 7].map(|n| Root::with_calls(stand_in.client(n)));
    let limit = memory::Limit::new(1000).unwrap();
    let small = memory::Limit::new(100).unwrap();
    let priority = Priority::new(5).unwrap();
    let start = StartAddress::new(0x40_0000).unwrap();
    let amount = |amount| Amount::new(amount).unwrap();
    let refused = |error| Err(failure(error));
    let first = init.create(limit, priority, false).unwrap();
    let foreign = other.create(limit, priority, false).unwrap();
    let time = |program| {
        let time = init.time_of(program).unwrap()?;
        Some((time.owner, time.amount.get(), time.nanoseconds))
    };

    let result = other.give_share(foreign, amount(1));
    assert_eq!(result, refused(Error::NotAllowed));
    let result = init.give_share(foreign, amount(1));
    assert_eq!(result, refused(Error::NotFound));
    assert_eq!(time(first), Some((number(1), 20, 0)));
    assert_eq!(init.give_share(first, amount(900)), Ok(()));
    let twice = init.give_share(first, amount(1000));
    assert_eq!(twice, refused(Error::AlreadyExists));
    init.begin(first, start, 0).unwrap();
    let late = init.give_share(first, amount(1));
    assert_eq!(late, refused(Error::NotAllowed));

    let shell = Root::with_calls(stand_in.client(first.get()));
    let tool = shell.create(small, priority, false).unwrap();
    stand_in.server().run(tool, 5);
    stand_in.server().run(first, 6);
    assert_eq!(time(tool), Some((first, 900, 11)));
    assert_eq!(time(first), Some((first, 900, 11)));
    let blind = shell.time_of(first);
    assert_eq!(blind, Err(failure(Error::NotAllowed)));
    assert_eq!(init.time_of(number(77)), Err(failure(Error::NotFound)));

    let next = init.create(small, priority, false).unwrap();
    let result = init.give_share(next, amount(21));
    assert_eq!(result, refused(Error::LimitReached));
    assert_eq!(stand_in.server().time(next), None);
    init.stop(first).unwrap();
    assert_eq!(time(first), None);
    assert_eq!(init.give_share(next, amount(920)), Ok(()));
    assert_eq!(stand_in.server().time(next), Some(amount(920)));
}

#[test]
fn programs_of_an_untrusted_one_are_untrusted_too() {
    let stand_in = StandIn::root();
    let [init, other] = [1, 7].map(|n| Root::with_calls(stand_in.client(n)));
    let small = Limit::new(100).unwrap();
    let start = StartAddress::new(0x40_0000).unwrap();
    let create = |root: &Root<_>, limit: u64| {
        let limit = Limit::new(limit).unwrap();
        root.create(limit, Priority::new(5).unwrap(), false)
            .unwrap()
    };
    let refused = |error| Err(MarkError::Failed(failure(error)));
    let (first, second) = (create(&init, 1000), create(&init, 100));
    assert_eq!(init.is_untrusted(first), Ok(false));
    assert_eq!(other.mark_untrusted(first), refused(Error::NotFound));
    assert_eq!(init.mark_untrusted(first), Ok(()));
    assert_eq!(init.mark_untrusted(first), Ok(()));
    init.begin(first, start, 0).unwrap();
    init.begin(second, start, 0).unwrap();
    assert_eq!(init.mark_untrusted(second), refused(Error::NotAllowed));

    let shell = Root::with_calls(stand_in.client(first.get()));
    let below = shell.create(small, Priority::new(5).unwrap(), false);
    let below = below.unwrap();
    let marks = [first, below, second, ProgramNumber::INIT];
    let marks = marks.map(|program| init.is_untrusted(program).unwrap());
    assert_eq!(marks, [true, true, false, false]);
    assert!(stand_in.server().is_untrusted(below));
    assert!(!stand_in.server().is_untrusted(second));
    let blind = shell.is_untrusted(below);
    assert_eq!(blind, Err(failure(Error::NotAllowed)));
    let missing = init.is_untrusted(number(77));
    assert_eq!(missing, Err(failure(Error::NotFound)));

    // It has its mark as long as somebody can ask for its result.
    init.stop(first).unwrap();
    assert_eq!(init.is_untrusted(first), Ok(true));
    init.wait(first).unwrap();
    let gone = init.is_untrusted(first);
    assert_eq!(gone, Err(failure(Error::NotFound)));
}

/// The root program answers `NotFound` in both cases, but the caller can tell them apart.
#[test]
fn missing_protection_is_an_error_of_its_own() {
    let stand_in = StandIn::root();
    stand_in.server().lack_protection();
    let [init, other] = [1, 7].map(|n| Root::with_calls(stand_in.client(n)));
    let create = |root: &Root<_>| {
        let limit = Limit::new(100).unwrap();
        root.create(limit, Priority::new(5).unwrap(), false)
            .unwrap()
    };
    let (own, foreign) = (create(&init), create(&other));
    let not_found = Err(MarkError::Failed(failure(Error::NotFound)));
    assert_eq!(init.mark_untrusted(own), Err(MarkError::NoProtection));
    assert_eq!(init.mark_untrusted(foreign), not_found);
    assert_eq!(init.mark_untrusted(number(77)), not_found);
    assert_eq!(init.is_untrusted(own), Ok(false));
    // It is still new, and nobody waits for it.
    let start = StartAddress::new(0x40_0000).unwrap();
    init.begin(own, start, 0).unwrap();
    let late = init.mark_untrusted(own);
    assert_eq!(late, Err(MarkError::Failed(failure(Error::NotAllowed))));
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

#[test]
fn nobody_connects_to_a_service_of_its_own() {
    let stand_in = StandIn::root();
    let [server, client] = [7, 12].map(|n| Root::with_calls(stand_in.client(n)));
    let mut slots = FreeSlots::new();
    server.offer(name("echo"), &mut slots).unwrap();
    let not_allowed = failure(Error::NotAllowed);
    let refused = server.connect(name("echo"), &mut slots);
    assert_eq!(refused.unwrap_err(), not_allowed);
    let refused = server.connect_later(name("echo"), &mut slots);
    assert_eq!(refused.unwrap_err(), not_allowed);
    // Others can, and it can connect to others.
    let mut others = FreeSlots::new();
    client.offer(name("other"), &mut others).unwrap();
    assert!(client.connect(name("echo"), &mut others).is_ok());
    assert!(server.connect(name("other"), &mut slots).is_ok());
}

/// "A program of a client counts here from its `create` on, also when it is New."
#[test]
fn a_new_program_can_be_watched() {
    let stand_in = StandIn::root();
    let [server, creator] = [7, 12].map(|n| Root::with_calls(stand_in.client(n)));
    server.listen(stand_in.notification()).unwrap();
    let limit = memory::Limit::new(100).unwrap();
    let new = || {
        let priority = Priority::new(5).unwrap();
        creator.create(limit, priority, false).unwrap()
    };
    let (first, second) = (new(), new());
    for program in [first, second] {
        assert_eq!(server.watch(program), Ok(()));
    }
    creator.stop(second).unwrap();
    assert_eq!(server.next_gone(), Ok(Some(second)));
    assert_eq!(server.watch(second), Err(failure(Error::NotFound)));
    // It also ends with its creator.
    stand_in.end(12);
    assert_eq!(server.next_gone(), Ok(Some(first)));
    assert_eq!(server.next_gone(), Ok(None));
}

#[test]
fn a_program_watches_256_others_at_most() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(7));
    let full = Err(failure(Error::LimitReached));
    for program in 101..=356 {
        assert_eq!(root.watch(number(program)), Ok(()), "{program}");
    }
    assert_eq!(root.watch(number(400)), full);
    // Asking twice changes nothing, also now.
    assert_eq!(root.watch(number(101)), Ok(()));
    // Those that have ended count until somebody has asked for them.
    stand_in.end(101);
    assert_eq!(root.watch(number(400)), full);
    // This error comes first.
    assert_eq!(root.watch(number(101)), Err(failure(Error::NotFound)));
    assert_eq!(root.next_gone(), Ok(Some(number(101))));
    assert_eq!(root.watch(number(400)), Ok(()));
    assert_eq!(root.watch(number(401)), full);
    root.unwatch(number(102)).unwrap();
    assert_eq!(root.watch(number(401)), Ok(()));
    // Everybody has a limit of its own.
    let other = Root::with_calls(stand_in.client(8));
    assert_eq!(other.watch(number(402)), Ok(()));
}

/// Starts a program without a file.
fn run<C: RootCalls>(root: &Root<C>, limit: u64) -> ProgramNumber {
    let limit = memory::Limit::new(limit).unwrap();
    let priority = Priority::new(5).unwrap();
    let program = root.create(limit, priority, false).unwrap();
    let start = StartAddress::new(0x40_0000).unwrap();
    root.begin(program, start, 0).unwrap();
    program
}

#[test]
fn the_program_that_ended_first_comes_first() {
    let stand_in = StandIn::root();
    let root = Root::with_calls(stand_in.client(1));
    let [first, second, third] = [(); 3].map(|()| run(&root, 80));
    stand_in.end(third.get());
    root.stop(first).unwrap();
    stand_in.end(second.get());
    // Stopping it again does not make it younger.
    root.stop(third).unwrap();
    let exited = Ending::Exited { code: 0 };
    assert_eq!(root.wait_for_any(), Ok((third, exited)));
    assert_eq!(root.wait_for_any(), Ok((first, Ending::Stopped)));
    assert_eq!(root.wait_for_any(), Ok((second, exited)));
    assert_eq!(root.wait_for_any(), Err(failure(Error::NotFound)));
}

/// Another program can wait with the capability of one that ends.
#[test]
fn a_kept_request_of_a_stopped_program_gets_gone() {
    let gone = Some(Err(failure(Error::Gone)));
    let later = programs::Request::ConnectLater { name: name("echo") };
    let any = programs::Request::Wait { program: None };

    // It is stopped itself.
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    let program = run(&init, 80);
    let waiting = stand_in.client(program.get()).begin(later);
    let bystander = stand_in.client(12).begin(later);
    assert!(waiting.result().is_none());
    init.stop(program).unwrap();
    assert_eq!(waiting.result(), gone);
    assert!(bystander.result().is_none());

    // It ends with its family. The parent waits for the child, and the child for a service.
    let parent = run(&init, 1000);
    let child = run(&Root::with_calls(stand_in.client(parent.get())), 80);
    let parent_waits = stand_in.client(parent.get()).begin(any);
    let child_waits = stand_in.client(child.get()).begin(later);
    init.stop(parent).unwrap();
    assert_eq!(parent_waits.result(), gone);
    assert_eq!(child_waits.result(), gone);

    // The service comes for whoever still waits.
    let server = Root::with_calls(stand_in.client(7));
    server.offer(name("echo"), &mut FreeSlots::new()).unwrap();
    assert!(matches!(bystander.result(), Some(Ok(_))));
}

#[test]
fn programs_have_names_and_can_look_at_others() {
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    let limit = Limit::new(100).unwrap();
    let new = || {
        init.create(limit, Priority::new(5).unwrap(), false)
            .unwrap()
    };
    let (first, second) = (new(), new());
    init.set_name(first, name("shell/1")).unwrap();
    init.allow_inspect(first).unwrap();
    let start = StartAddress::new(0x40_0000).unwrap();
    init.begin(first, start, 0).unwrap();
    assert_eq!(
        init.set_name(first, name("late")),
        Err(failure(Error::NotAllowed))
    );

    let shell = Root::with_calls(stand_in.client(first.get()));
    let mut found = Vec::new();
    let mut last = 0;
    while let Some(note) = shell.next_program(last).unwrap() {
        last = note.program.get();
        found.push((last, note.state, note.creator));
    }
    let creator = Some(ProgramNumber::INIT);
    let expected = [
        (1, ProgramState::Running, None),
        (first.get(), ProgramState::Running, creator),
        (second.get(), ProgramState::New, creator),
    ];
    assert_eq!(found, expected);
    assert_eq!(shell.name_of(first), Ok(Some(name("shell/1"))));
    assert_eq!(shell.name_of(second), Ok(None));
    assert_eq!(shell.name_of(number(77)), Err(failure(Error::NotFound)));
    let overview = shell.overview().unwrap();
    assert_eq!(overview.programs, 3);
    assert!(overview.free < overview.pages);

    init.begin(second, start, 0).unwrap();
    let other = Root::with_calls(stand_in.client(second.get()));
    assert_eq!(other.next_program(0), Err(failure(Error::NotAllowed)));
    assert_eq!(other.name_of(first), Err(failure(Error::NotAllowed)));
    assert_eq!(other.overview(), Err(failure(Error::NotAllowed)));
    // Everybody may ask this.
    assert!(other.clock_rate().unwrap().is_steady);
    assert_eq!(other.creator(first), Ok(creator));
    assert_eq!(other.creator(ProgramNumber::INIT), Ok(None));
}

#[test]
fn the_memory_of_a_device_takes_several_requests() {
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    let program = init.create(Limit::new(100).unwrap(), Priority::new(5).unwrap(), false);
    let program = program.unwrap();
    let range = |address, pages| {
        let address = DeviceAddress::new(address).unwrap();
        DeviceRange::new(address, pages).unwrap()
    };
    let screen = range(0x8000_0000, 1_000);
    init.give_memory(program, screen).unwrap();
    assert_eq!(stand_in.server().devices(program), [screen]);
    init.begin(program, StartAddress::new(0x40_0000).unwrap(), 0)
        .unwrap();

    let root = Root::with_calls(stand_in.client(program.get()));
    let combine = DeviceAccess::Combine;
    // One Page more than it may use. What was mapped before is undone.
    let more = root.map_device(range(0x8000_0000, 1_001), combine);
    assert_eq!(more.unwrap_err(), failure(Error::NotAllowed));
    let before = stand_in.server().requests().len();
    let memory = root.map_device(screen, combine).unwrap();
    assert_eq!(stand_in.server().requests().len(), before + 4);
    assert_eq!(memory.size(), 4_096_000);
    assert_eq!(memory.write(4_095_995, b"Hyle!"), Ok(()));
    memory.finish();
    assert_eq!(memory.write(4_095_996, b"Hyle!"), Err(OutsideBuffer));
    // It counts for nobody.
    assert_eq!(root.usage().unwrap().used, 80);
    let again = root.map_device(range(0x8000_1000, 1), combine);
    assert_eq!(again.unwrap_err(), failure(Error::AlreadyExists));
    let before = stand_in.server().requests().len();
    assert_eq!(root.unmap_device(memory), Ok(()));
    assert_eq!(stand_in.server().requests().len(), before + 4);
    let _again = root.map_device(screen, combine).unwrap();

    // Once the program has ended, another one can have it.
    let limit = Limit::new(100).unwrap();
    let next = init
        .create(limit, Priority::new(5).unwrap(), false)
        .unwrap();
    let taken = init.give_memory(next, screen);
    assert_eq!(taken, Err(failure(Error::AlreadyExists)));
    stand_in.end(program.get());
    assert_eq!(init.give_memory(next, screen), Ok(()));
}

#[test]
fn ram_for_a_device_stays_until_the_device_is_off() {
    for is_limited in [false, true] {
        use_ram_for_a_device(is_limited);
    }
}

fn use_ram_for_a_device(is_limited: bool) {
    let stand_in = StandIn::root();
    stand_in.server().limit_devices(is_limited);
    let init = Root::with_calls(stand_in.client(1));
    let create = || {
        let limit = Limit::new(100).unwrap();
        init.create(limit, Priority::new(5).unwrap(), false)
            .unwrap()
    };
    let start = StartAddress::new(0x40_0000).unwrap();
    let pages = |count| Pages::new(count).unwrap();
    let (driver, other) = (create(), create());
    assert_eq!(init.give_device(driver, Place(24)), Ok(is_limited));
    let twice = init.give_device(driver, Place(25));
    assert_eq!(twice, Err(failure(Error::AlreadyExists)));
    let taken = init.give_device(other, Place(24));
    assert_eq!(taken, Err(failure(Error::AlreadyExists)));
    let interrupt = Interrupt::new(128).unwrap();
    init.give_interrupt(driver, interrupt).unwrap();
    init.give_interrupt(other, interrupt).unwrap();
    init.begin(driver, start, 0).unwrap();
    init.begin(other, start, 0).unwrap();
    let late = init.give_device(other, Place(25));
    assert_eq!(late, Err(failure(Error::NotAllowed)));

    let other = Root::with_calls(stand_in.client(other.get()));
    let refused = other.device_pages(pages(1));
    assert_eq!(refused.unwrap_err(), failure(Error::NotAllowed));
    let refused = other.interrupt_message(128);
    assert_eq!(refused, Err(failure(Error::NotAllowed)));

    let root = Root::with_calls(stand_in.client(driver.get()));
    assert_eq!(root.interrupt_message(128), Ok((0xfee0_0000, 128)));
    let refused = root.interrupt_message(129);
    assert_eq!(refused, Err(failure(Error::NotAllowed)));
    let too_many = root.device_pages(pages(5));
    let word_1 = Error::InvalidArgument(Argument::Word1);
    assert_eq!(too_many.unwrap_err(), failure(word_1));
    for number in [127, 176, 177] {
        assert_eq!(root.interrupt_message(number), Err(failure(word_1)));
    }
    let memory = root.device_pages(pages(4)).unwrap();
    assert_eq!((memory.size(), root.usage().unwrap().used), (0x4000, 96));

    // Both sides see what the other one writes.
    memory.write_word(0x3ffc, 0x0403_0201_u32).unwrap();
    memory.keep_order();
    let device = memory.device().get();
    let seen = |place| stand_in.server().device_pages(device + place);
    let last = seen(0x3ffc).unwrap();
    assert!(last.iter().map(Cell::get).eq([1, 2, 3, 4]));
    last[3].set(9);
    assert_eq!(memory.read_word::<u8>(0x3fff), Ok(9));
    assert_eq!(memory.read_word::<u64>(0x3ff8), Ok(0x0903_0201 << 32));
    assert!(seen(0x4000).is_none());

    // Only whole numbers at multiples of their size.
    assert_eq!(memory.read_word::<u32>(0x3ffe), Err(OutsideBuffer));
    assert_eq!(memory.read_word::<u16>(1), Err(OutsideBuffer));
    assert_eq!(memory.write_word(0x4000, 1_u8), Err(OutsideBuffer));

    root.unmap_device_pages(memory).unwrap();
    assert_eq!(root.usage().unwrap().used, 92);
    // Without a limit, the device can still write here.
    assert_eq!(seen(0).is_some(), !is_limited);
    let second = root.device_pages(pages(1)).unwrap();
    let place = second.device().get();
    assert!(stand_in.server().device_pages(place).is_some());
    let is_off = init.device_is_off(driver);
    assert_eq!(is_off, Err(failure(Error::NotAllowed)));
    stand_in.end(driver.get());
    init.wait(driver).unwrap();
    let is_off = other.device_is_off(driver);
    assert_eq!(is_off, Err(failure(Error::NotAllowed)));
    let is_there = stand_in.server().device_pages(place).is_some();
    assert_eq!(is_there, !is_limited);
    let left = if is_limited { 0 } else { 5 };
    assert_eq!(init.device_is_off(driver), Ok(left));
    assert!(seen(0).is_none() && stand_in.server().device_pages(place).is_none());
    let twice = init.device_is_off(driver);
    assert_eq!(twice, Err(failure(Error::NotFound)));
}

#[test]
fn only_init_hears_where_the_pci_devices_are() {
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    assert_eq!(init.pci_area(), Ok(None));
    let area = Some(PciArea::from_words([0xb000_0000, 0, 256]).unwrap());
    stand_in.server().set_pci_area(area);
    assert_eq!(init.pci_area(), Ok(area));
    let other = Root::with_calls(stand_in.client(2));
    assert_eq!(other.pci_area(), Err(failure(Error::NotAllowed)));
}

#[test]
fn only_init_hears_about_the_screen() {
    let stand_in = StandIn::root();
    let init = Root::with_calls(stand_in.client(1));
    assert_eq!(init.screen(), Ok(None));
    let words = [
        0x8000_0000,
        0x0320_0000_0500,
        0x0020_0000_1400,
        0x0800_0808_0810,
    ];
    let screen = Screen::from_words(words);
    stand_in.server().set_screen(screen);
    assert_eq!(init.screen(), Ok(screen));
    let other = Root::with_calls(stand_in.client(7));
    assert_eq!(other.screen(), Err(failure(Error::NotAllowed)));
}

#[test]
fn a_refusal_can_be_for_one_program_only() {
    let stand_in = StandIn::root();
    let [first, second] = [5, 6].map(|number| Root::with_calls(stand_in.client(number)));
    let number = ProgramNumber::new(6).unwrap();
    let error = Error::OutOfMemory;
    stand_in.server().refuse_program_after(number, 1, error);
    assert!(first.usage().is_ok());
    assert!(second.usage().is_ok());
    assert!(first.usage().is_ok());
    assert_eq!(second.usage().map(drop), Err(failure(error)));
    assert!(second.usage().is_ok());
}

/// The next stand-in of a Thread can get memory that was in use, and it is full of zeros.
#[test]
fn memory_can_be_used_by_the_next_stand_in() {
    let mut places = Vec::new();
    for _ in 0..3 {
        let stand_in = StandIn::root();
        let root = Root::with_calls(stand_in.client(12));
        let memory = root.map(3, Access::ReadWrite).unwrap();
        let mut bytes = [1; 3 * 4_096];
        memory.read(0, &mut bytes).unwrap();
        assert_eq!(bytes, [0; 3 * 4_096]);
        memory.write(0, &[7; 3 * 4_096]).unwrap();
        places.push(memory.start());
        drop(memory);
        stand_in.server().give_memory_back();
    }
    assert_eq!(places, [places[0]; 3]);
}

/// The page of `may_connect`, as far as the stand-in knows programs.
#[test]
fn a_server_asks_which_names_a_client_may_use() {
    let stand_in = StandIn::root();
    let [open, closed] = ["network", "network-listen"].map(name);
    let connect = |name| (name, Permission::Connect);
    let offer = |name| (name, Permission::Offer);
    let not_allowed = Err(failure(Error::NotAllowed));
    let not_found = Err(failure(Error::NotFound));
    stand_in
        .server()
        .allow_only(number(7), &[offer(open), offer(closed)]);
    stand_in
        .server()
        .allow_only(number(12), &[connect(open), offer(closed)]);
    let server = Root::with_calls(stand_in.client(7));
    let client = Root::with_calls(stand_in.client(12));
    for _ in 0..2 {
        assert_eq!(server.may_connect(number(12), open), Ok(true));
        // Offering a name is not connecting to it.
        assert_eq!(server.may_connect(number(12), closed), Ok(false));
    }
    // `init`, and a program about which nobody has said anything.
    assert_eq!(server.may_connect(ProgramNumber::INIT, closed), Ok(true));
    assert_eq!(server.may_connect(number(13), closed), Ok(true));
    // The name counts before the program.
    assert_eq!(server.may_connect(number(12), name("log")), not_allowed);
    assert_eq!(client.may_connect(number(13), open), not_allowed);
    assert_eq!(client.may_connect(number(13), name("12/a")), Ok(true));
    assert_eq!(server.may_connect(number(12), name("7/a")), Ok(false));
    assert_eq!(client.may_connect(number(13), name("7/a")), not_allowed);

    // A program that `create` has made.
    let init = Root::with_calls(stand_in.client(1));
    let (limit, priority) = (Limit::new(100).unwrap(), Priority::new(5).unwrap());
    let program = init.create(limit, priority, false).unwrap();
    init.allow(program, Permission::Connect, closed).unwrap();
    assert_eq!(server.may_connect(program, closed), not_found);
    let start = StartAddress::new(0x40_0000).unwrap();
    init.begin(program, start, 0).unwrap();
    assert_eq!(server.may_connect(program, closed), Ok(true));
    assert_eq!(server.may_connect(program, open), Ok(false));
    stand_in.end(12);
    assert_eq!(server.may_connect(number(12), open), not_found);
    assert_eq!(server.may_connect(number(12), name("log")), not_allowed);

    // The same limits hold for the services themselves.
    let request = programs::Request::Offer { name: name("log") };
    let refused = stand_in.client(7).ask(request);
    assert_eq!(refused, Err(failure(Error::NotAllowed)));
    let request = programs::Request::Connect { name: open };
    let refused = stand_in.client(7).ask(request);
    assert_eq!(refused, Err(failure(Error::NotAllowed)));
}
