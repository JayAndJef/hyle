//! `Fake` refuses what the kernel refuses. Without that, the other tests would prove less.

use protocol::memory::Access;
use root::fake::Fake;
use root::machine::{Borrowed, Chunk, Contents, Frame, Machine, Parts};

use crate::world::at;

/// An address that needs PageTables of its own.
const A: u64 = 0x2000_0000_0000;

/// Chunk 0 is in quarters, and chunks 1 to 4 are in halves. Program 1 has an AddressSpace,
/// three PageTables for `A`, the CapTable for what is kept for it, and the Pages in the frames
/// 0 and 1, which are not mapped.
fn start() -> Fake {
    let mut fake = Fake::new(8, 1);
    fake.split(Chunk(0), Parts::Quarters);
    for chunk in 1..5 {
        fake.split(Chunk(chunk), Parts::Halves);
    }
    fake.make_kept_table(Frame(12), at(1));
    fake.make_address_space(Frame(4), at(1));
    for table in [6, 8, 10] {
        fake.map_table(Frame(table), at(1), A);
    }
    fake.make_page(Frame(0), Contents::Empty);
    fake.make_page(Frame(1), Contents::Archive(0));
    fake
}

/// The first borrowed Page of program 1.
const FIRST: Borrowed = Borrowed {
    place: root::machine::Place::FIRST,
    room: Frame(14),
    range: 0,
    page: 0,
};

/// Writes one test for each action that must be refused, with a part of the message.
macro_rules! refused {
    ($($name:ident, $message:literal, $action:expr;)*) => {$(
        #[test]
        #[should_panic(expected = $message)]
        fn $name() {
            let action: fn(&mut Fake) = $action;
            action(&mut start());
        }
    )*};
}

refused! {
    split_twice, "Chunk(0) is Split", |fake| fake.split(Chunk(0), Parts::Halves);
    split_a_cap_table, "Chunk(5) is CapTable", |fake| {
        fake.make_cap_table(Chunk(5), at(1));
        fake.split(Chunk(5), Parts::Halves);
    };
    no_such_chunk, "no such chunk", |fake| fake.split(Chunk(8), Parts::Halves);
    join_a_free_chunk, "is free already", |fake| fake.join(Chunk(5));
    join_with_a_page, "is still in use", |fake| fake.join(Chunk(0));
    clear_half_a_block, "no block starts", |fake| fake.clear(Frame(7));
    clear_in_a_free_chunk, "no block starts", |fake| fake.clear(Frame(24));
    reuse_without_clearing, "is still Page", |fake| fake.make_page(Frame(0), Contents::Empty);
    a_page_in_halves, "wrong size", |fake| fake.make_page(Frame(14), Contents::Empty);
    a_table_in_quarters, "wrong size", |fake| fake.map_table(Frame(2), at(1), 0);
    a_copy_of_nothing, "is no Page", |fake| fake.make_page(Frame(2), Contents::CopyOf(Frame(3)));
    behind_the_archive, "the archive ends", |fake| fake.make_page(Frame(2), Contents::Archive(1));
    a_second_cap_table, "has a CapTable already", |fake| {
        fake.make_cap_table(Chunk(5), at(1));
        fake.make_cap_table(Chunk(6), at(1));
    };
    a_second_address_space, "has an AddressSpace already", |fake| {
        fake.make_address_space(Frame(14), at(1));
    };
    a_table_too_many, "all three PageTables exist", |fake| fake.map_table(Frame(14), at(1), A);
    a_table_for_nobody, "has no AddressSpace", |fake| fake.map_table(Frame(14), at(2), A);
    map_nothing, "is no Page", |fake| fake.map_page(Frame(2), at(1), A, Access::Read);
    map_twice, "AlreadyMapped", |fake| {
        fake.map_page(Frame(0), at(1), A, Access::Read);
        fake.map_page(Frame(0), at(1), A + 4096, Access::Read);
    };
    map_two_pages, "AddressInUse", |fake| {
        fake.map_page(Frame(0), at(1), A, Access::Read);
        fake.map_page(Frame(1), at(1), A, Access::Read);
    };
    map_without_tables, "NoPageTable", |fake| {
        fake.map_page(Frame(0), at(1), A + (1 << 21), Access::Read);
    };
    map_in_the_middle, "InvalidAddress", |fake| {
        fake.map_page(Frame(0), at(1), A + 8, Access::Read);
    };
    map_too_high, "InvalidAddress", |fake| {
        fake.map_page(Frame(0), at(1), 0x7fff_ffff_f000, Access::Read);
    };
    a_table_with_a_page, "still mapped in the PageTable", |fake| {
        fake.map_page(Frame(0), at(1), A, Access::Read);
        fake.clear(Frame(10));
    };
    a_table_with_a_table, "still mapped in the PageTable", |fake| fake.clear(Frame(6));
    a_space_with_tables, "still mapped in the AddressSpace", |fake| fake.clear(Frame(4));
    borrow_without_room, "no room", |fake| {
        fake.map_borrowed(Frame(0), FIRST, A, Access::Read);
    };
    a_room_in_quarters, "wrong size", |fake| fake.make_borrowed(Frame(2), at(1), 0, 0);
    the_same_room_twice, "exists already", |fake| {
        fake.split(Chunk(5), Parts::Halves);
        fake.make_borrowed(Frame(14), at(1), 0, 0);
        fake.make_borrowed(Frame(20), at(1), 0, 0);
    };
    borrow_in_the_wrong_room, "no room", |fake| {
        let to = Borrowed { place: at(1), page: 127, ..FIRST };
        fake.make_borrowed(Frame(14), at(1), 0, 0);
        fake.map_borrowed(Frame(0), to, A, Access::Read);
    };
    a_space_without_a_slot, "EmptySlot", |fake| fake.make_address_space(Frame(14), at(2));
    a_cap_table_without_a_slot, "EmptySlot", |fake| fake.make_cap_table(Chunk(5), at(2));
    a_second_kept_table, "has a table for this", |fake| fake.make_kept_table(Frame(14), at(1));
    clear_the_slots_first, "are still there", |fake| fake.clear(Frame(12));
    borrow_twice, "AlreadyMapped", |fake| {
        let to = Borrowed { place: at(1), ..FIRST };
        fake.make_borrowed(Frame(14), at(1), 0, 0);
        fake.map_borrowed(Frame(0), to, A, Access::Read);
        fake.map_borrowed(Frame(1), to, A + 4096, Access::Read);
    };
}

#[test]
fn clearing_a_page_or_a_room_ends_the_mappings() {
    let mut fake = start();
    fake.map_page(Frame(0), at(1), A, Access::ReadWrite);
    fake.make_borrowed(Frame(14), at(1), 0, 0);
    let to = Borrowed {
        place: at(1),
        room: Frame(14),
        range: 0,
        page: 126,
    };
    fake.map_borrowed(Frame(0), to, A + 4096, Access::Read);
    assert!(fake.write(at(1), A, 5));
    assert!(!fake.write(at(1), A + 4096, 6));
    assert_eq!(fake.read(at(1), A + 4096), Some(5));
    // The capability is gone, and the Page stays.
    fake.clear(Frame(14));
    assert_eq!(fake.read(at(1), A + 4096), None);
    assert_eq!(fake.read(at(1), A), Some(5));
    // The Page is gone, and with it all copies.
    fake.make_borrowed(Frame(14), at(1), 0, 0);
    fake.map_borrowed(Frame(0), to, A + 4096, Access::Read);
    fake.clear(Frame(0));
    assert_eq!(fake.mapped(at(1)).count(), 0);
    fake.make_page(Frame(0), Contents::Empty);
    fake.map_page(Frame(0), at(1), A, Access::Read);
    assert_eq!(fake.read(at(1), A), Some(0));
}
