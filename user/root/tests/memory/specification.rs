//! What `docs/spec/memory-server.md` promises, sentence by sentence.
//!
//! After every request, `World` also checks all notes against the kernel on paper, and that
//! a request that has failed has changed nothing.

use protocol::common::DESCRIBE;
use protocol::memory::{
    ARCHIVE_START, CHOICE_START, DEVICE_PAGES, MAP, MAP_DEVICE, MAP_END, MAP_SHARED, MAP_START,
    PAGE_SIZE, SHARE, STACK_END, STACK_START, UNMAP, USAGE,
};
use protocol::{Argument, Error};
use root::fake::{ChunkState, Fake, Object};
use root::machine::Parts;

use crate::world::*;

/// The address where the server starts to choose.
const A: u64 = CHOICE_START;

/// The size of a Page.
const P: u64 = PAGE_SIZE;

/// How much memory one PageTable of each level covers.
const LEVEL_1: u64 = 512 * P;
const LEVEL_2: u64 = 512 * LEVEL_1;
const LEVEL_3: u64 = 512 * LEVEL_2;

/// What a failure because of a wrong argument looks like.
fn wrong(argument: Argument) -> Error {
    Error::InvalidArgument(argument)
}

/// Runs a test with one program, at place 7, and 4 MiB of RAM.
fn alone(limit: u64, test: impl FnOnce(&mut World)) {
    with_ram(256, |world| {
        world.create(7, limit).unwrap();
        test(world);
        world.end(7);
        world.assert_all_free();
    });
}

/// Runs a test with the programs 7, 12 and 13. Only 7 and 12 may share memory.
fn three(test: impl FnOnce(&mut World)) {
    with_ram(256, |world| {
        for index in [7, 12, 13] {
            world.create(index, PLENTY).unwrap();
        }
        world.befriend(7, 12);
        test(world);
        for index in [7, 12, 13] {
            world.end(index);
        }
        world.assert_all_free();
    });
}

/// Returns how many frames are free, without a block of 8 KiB that may be left over.
fn free_frames(world: &World) -> u64 {
    let halves = |&&chunk: &&ChunkState| chunk == ChunkState::Split(Parts::Halves);
    let halves = 2 * world.fake.chunks().iter().filter(halves).count();
    let in_use = |object: Object| {
        let is_table = matches!(object, Object::KeptTable(_) | Object::BorrowedRoom { .. });
        is_table || matches!(object, Object::AddressSpace(_) | Object::PageTable(_))
    };
    let used = world.fake.objects().filter(|(_, object)| in_use(*object));
    world.memory.free_pages() - 2 * (halves - used.count()) as u64
}

// The memory of a program.

#[test]
fn pages_come_at_the_first_use_and_are_empty() {
    alone(PLENTY, |world| {
        world.map(7, 0, 16, RW).unwrap();
        // Only the PageTables are there at once: three for the range, three for the stack.
        assert_eq!(world.fake.table_count(at(7)), 6);
        let pages = |fake: &Fake| fake.objects().filter(|(_, o)| *o == Object::Page).count();
        assert_eq!(pages(&world.fake), 0);
        assert_eq!(world.read(7, A + 3 * P), Some(0));
        assert_eq!(pages(&world.fake), 1);
        assert!(world.write(7, A + 3 * P, 42));
        assert_eq!(world.read(7, A + 3 * P), Some(42));
        // A new range at the same place has nothing of the old one.
        world.unmap(7, A, 16).unwrap();
        world.map(7, 0, 16, RW).unwrap();
        assert_eq!(world.read(7, A + 3 * P), Some(0));
    });
}

#[test]
fn a_first_use_never_fails_for_lack_of_ram() {
    with_ram(64, |world| {
        world.create(7, PLENTY).unwrap();
        let mut ranges = Vec::new();
        for pages in [16, 1] {
            loop {
                match world.map(7, 0, pages, RW) {
                    Ok(address) => ranges.push((address, pages)),
                    Err(error) => {
                        assert_eq!(error, Error::OutOfMemory);
                        break;
                    }
                }
            }
        }
        assert_eq!(free_frames(world), 0);
        for (address, pages) in ranges {
            for page in 0..pages {
                assert!(world.write(7, address + page * P, 1));
            }
        }
        for page in 0..64 {
            assert!(world.write(7, stack(page), 1));
        }
        world.end(7);
        world.assert_all_free();
    });
}

#[test]
fn map_fails_if_ram_is_free_only_in_pieces_that_are_too_small() {
    with_ram(64, |world| {
        world.create(7, PLENTY).unwrap();
        // The 8th block of 8 KiB, so that no other is left over.
        world.map(7, A, 1, RW).unwrap();
        while world.memory.free_pages() > 3 {
            world.map(7, 0, 1, RW).unwrap();
        }
        // Three frames are free. A PageTable would need two that belong together.
        assert_eq!(world.map(7, MAP_START, 1, RW), Err(Error::OutOfMemory));
        assert!(world.map(7, 0, 3, RW).is_ok());
        assert_eq!(world.map(7, 0, 1, RW), Err(Error::OutOfMemory));
    });
}

#[test]
fn a_forbidden_access_ends_the_program() {
    alone(PLENTY, |world| {
        for (access, address) in [(R, A), (RW, A + LEVEL_1), (RX, A + LEVEL_2)] {
            world.map(7, address, 1, access).unwrap();
            assert!(world.touch(7, address, R));
            assert!(world.touch(7, address + P - 1, access));
            assert_eq!(world.touch(7, address, RW), access == RW);
            assert_eq!(world.touch(7, address, RX), access == RX);
            // The neighbours are in no range.
            assert!(!world.touch(7, address + P, R));
            assert!(!world.touch(7, address - 1, R));
        }
        for address in [0, P, MAP_START, MAP_END, 1 << 47, 1 << 63, u64::MAX] {
            for access in [R, RW, RX] {
                assert!(!world.touch(7, address, access), "{address:#x}");
            }
        }
        // A program that does not exist.
        assert!(!world.touch(8, stack(0), R));
    });
}

#[test]
fn a_page_that_is_there_already_can_be_asked_for_again() {
    three(|world| {
        world.map(7, A, 1, RW).unwrap();
        let share = world.share(7, A, 1, RW, 12).unwrap();
        world.map_shared(12, share, A).unwrap();
        for index in [7, 12] {
            assert!(world.write(index, A, 5));
            let actions = world.fake.actions();
            let outcome = world.memory.fault(&mut world.fake, at(index), A, RW);
            assert_eq!(outcome, root::memory::Outcome::Continue);
            assert_eq!(world.fake.actions(), actions);
        }
    });
}

#[test]
fn access_is_1_3_or_5() {
    alone(PLENTY, |world| {
        for access in 0..=9 {
            let answer = world.ask(7, MAP, [0, 1, access, 0]);
            if [1, 3, 5].contains(&access) {
                assert!(answer.is_ok());
            } else {
                assert_eq!(answer, Err(wrong(Argument::Word3)));
            }
        }
    });
}

// Addresses.

#[test]
fn map_can_use_the_whole_part_that_is_free_for_it() {
    alone(PLENTY, |world| {
        assert_eq!(world.map(7, 0x1_0000, 1, RW), Ok(0x1_0000));
        assert_eq!(world.map(7, 0x6fff_ffff_f000, 1, RW), Ok(0x6fff_ffff_f000));
        for address in [0x1_0000, 0x6fff_ffff_f000] {
            assert!(world.write(7, address, 1));
        }
        for address in [
            0xf000,
            0x7000_0000_0000,
            STACK_START,
            ARCHIVE_START,
            1 << 47,
        ] {
            let answer = world.map(7, address, 1, RW);
            assert_eq!(answer, Err(wrong(Argument::Word1)));
        }
    });
}

#[test]
fn the_stack_has_64_pages_and_nothing_below() {
    alone(80, |world| {
        assert_eq!(
            (STACK_START, STACK_END),
            (0x7000_0000_1000, 0x7000_0004_1000)
        );
        for page in 0..64 {
            assert_eq!(world.read(7, stack(page)), Some(0));
            assert!(world.write(7, stack(page), page));
        }
        assert!(!world.touch(7, STACK_START - 1, RW));
        assert!(!world.touch(7, STACK_END, RW));
        assert!(!world.touch(7, STACK_START, RX));
        assert_eq!(world.used(7), 80);
    });
}

#[test]
fn only_init_has_the_archive_and_only_for_reading() {
    alone(PLENTY, |world| {
        let archive = 0x7800_0000_0000;
        assert_eq!(world.read(7, archive), None);
        let add = |world: &mut World, pages| {
            world.checked(|world| world.memory.add_archive(&mut world.fake, at(7), pages))
        };
        add(world, 3).unwrap();
        // 3 Pages and three PageTables.
        assert_eq!(world.used(7), 80 + 3 + 6);
        for page in [2, 0, 1] {
            let bytes = Fake::archive_bytes(u32::try_from(page).unwrap());
            assert_eq!(world.read(7, archive + page * P), Some(bytes));
        }
        assert!(!world.touch(7, archive, RW));
        assert!(!world.touch(7, archive, RX));
        assert!(!world.touch(7, archive + 3 * P, R));
        assert_eq!(add(world, 3), Err(Error::AlreadyExists));
    });
    with_ram(64, |world| {
        let add = |world: &mut World, pages| {
            world.checked(|world| world.memory.add_archive(&mut world.fake, at(0), pages))
        };
        assert_eq!(add(world, 1), Err(Error::Gone));
        world.create(0, 80 + 8).unwrap();
        assert_eq!(add(world, 3), Err(Error::LimitReached));
        assert_eq!(add(world, 2), Ok(()));
        world.end(0);
        world.create(0, PLENTY).unwrap();
        assert_eq!(add(world, 400), Err(Error::OutOfMemory));
        world.end(0);
        world.assert_all_free();
    });
}

#[test]
fn the_server_chooses_the_lowest_address_where_the_whole_range_is_free() {
    alone(PLENTY, |world| {
        // Ranges below do not count, and one that reaches into the part does.
        world.map(7, A - 3 * P, 2, RW).unwrap();
        assert_eq!(world.map(7, 0, 2, RW), Ok(A));
        world.map(7, A + 5 * P, 1, R).unwrap();
        assert_eq!(world.map(7, 0, 4, RX), Ok(A + 6 * P));
        assert_eq!(world.map(7, 0, 3, RX), Ok(A + 2 * P));
        world.unmap(7, A, 1).unwrap();
        assert_eq!(world.map(7, 0, 2, R), Ok(A + 10 * P));
        assert_eq!(world.map(7, 0, 1, R), Ok(A));
    });
    alone(PLENTY, |world| {
        world.map(7, A - P, 3, RW).unwrap();
        assert_eq!(world.map(7, 0, 1, R), Ok(A + 2 * P));
    });
}

// The limit.

#[test]
fn page_tables_count_twice_and_only_if_a_range_needs_them() {
    alone(PLENTY, |world| {
        assert_eq!(world.used(7), 80);
        // The first range needs one PageTable of each level.
        world.map(7, A, 1, RW).unwrap();
        assert_eq!(world.used(7), 80 + 1 + 6);
        world.map(7, A + LEVEL_1 - P, 1, RW).unwrap();
        assert_eq!(world.used(7), 80 + 2 + 6);
        // Each of the next ones needs one, two or three more.
        world.map(7, A + LEVEL_1, 1, RW).unwrap();
        assert_eq!(world.used(7), 80 + 3 + 8);
        world.map(7, A + LEVEL_2, 1, RW).unwrap();
        assert_eq!(world.used(7), 80 + 4 + 12);
        world.map(7, A + LEVEL_3, 1, RW).unwrap();
        assert_eq!(world.used(7), 80 + 5 + 18);
        assert_eq!(world.fake.table_count(at(7)), 3 + 9);

        // They count as long as a range needs them, whether or not a Page was used.
        assert!(world.write(7, A, 1));
        world.unmap(7, A, 1).unwrap();
        assert_eq!(world.used(7), 80 + 4 + 18);
        world.unmap(7, A + LEVEL_1 - P, 1).unwrap();
        assert_eq!(world.used(7), 80 + 3 + 16);
        world.unmap(7, A + LEVEL_1, 1).unwrap();
        assert_eq!(world.used(7), 80 + 2 + 12);
        world.unmap(7, A + LEVEL_2, 1).unwrap();
        assert_eq!(world.used(7), 80 + 1 + 6);
        world.unmap(7, A + LEVEL_3, 1).unwrap();
        assert_eq!(world.used(7), 80);
    });
}

#[test]
fn one_range_can_need_two_page_tables_of_each_level() {
    alone(PLENTY, |world| {
        let start = A + LEVEL_3 - 128 * P;
        world.map(7, start, 256, RW).unwrap();
        assert_eq!(world.used(7), 80 + 256 + 12);
        for page in [0, 127, 128, 255] {
            assert!(world.write(7, start + page * P, 1));
        }
        world.unmap(7, start + 128 * P, 128).unwrap();
        assert_eq!(world.used(7), 80 + 128 + 6);
    });
}

#[test]
fn the_limit_holds_for_every_kind_of_page() {
    alone(80 + 22, |world| {
        assert_eq!(world.map(7, 0, 17, RW), Err(Error::LimitReached));
        assert_eq!(world.map(7, 0, 16, RW), Ok(A));
        assert_eq!(world.ask(7, USAGE, [0; 4]), Ok([102, 102, 0, 0]));
        assert_eq!(world.map(7, 0, 1, RW), Err(Error::LimitReached));
        world.unmap(7, A, 1).unwrap();
        assert_eq!(world.map(7, 0, 1, RW), Ok(A));
    });
}

#[test]
fn shared_pages_count_for_their_owner_and_two_for_every_127() {
    for (pages, rooms) in [
        (1, 1),
        (63, 1),
        (126, 1),
        (127, 1),
        (128, 2),
        (254, 2),
        (255, 3),
        (256, 3),
    ] {
        three(|world| {
            world.map(7, A, 256, RW).unwrap();
            let before = world.used(7);
            let share = world.share(7, A, pages, RW, 12).unwrap();
            world.map_shared(12, share, A).unwrap();
            assert_eq!(world.used(7), before);
            assert_eq!(world.used(12), 80 + 2 * rooms + 6);
            for page in 0..pages {
                assert!(world.write(12, A + page * P, 1));
            }
            assert_eq!(world.used(12), 80 + 2 * rooms + 6);
            world.unmap(12, A, 1).unwrap();
            assert_eq!(world.used(12), 80);
        });
    }
}

#[test]
fn a_program_has_at_most_128_ranges() {
    alone(PLENTY, |world| {
        for index in 0..128 {
            world.map(7, A + 2 * index * P, 1, RW).unwrap();
        }
        assert_eq!(world.map(7, A + 1000 * P, 1, RW), Err(Error::LimitReached));
        assert_eq!(world.map(7, A + P, 1, R), Err(Error::LimitReached));
        // Neighbours with the same access are one range: at one side, then at both.
        world.map(7, A + 255 * P, 1, RW).unwrap();
        world.map(7, A + P, 1, RW).unwrap();
        world.map(7, A + 1000 * P, 1, RW).unwrap();
        assert_eq!(world.map(7, A + 2000 * P, 1, RW), Err(Error::LimitReached));
    });
}

#[test]
fn neighbours_with_another_access_are_two_ranges() {
    alone(PLENTY, |world| {
        for index in 0..128 {
            let access = if index % 2 == 0 { RW } else { R };
            world.map(7, A + index * P, 1, access).unwrap();
        }
        assert_eq!(world.map(7, 0, 1, RX), Err(Error::LimitReached));
    });
}

// The operations.

#[test]
fn describe_says_protocol_1_version_3() {
    alone(PLENTY, |world| {
        assert_eq!(world.ask(7, DESCRIBE, [0; 4]), Ok([1, 3, 0, 0]));
        assert_eq!(world.ask(7, 1, [0; 4]), Err(Error::UnknownOperation));
        for operation in [2, 15, 23] {
            assert_eq!(
                world.ask(7, operation, [0; 4]),
                Err(Error::UnknownOperation)
            );
        }
    });
}

#[test]
fn words_that_are_not_used_must_be_0() {
    alone(PLENTY, |world| {
        for (operation, unused) in [
            (DESCRIBE, 0),
            (MAP, 3),
            (UNMAP, 2),
            (UNMAP, 3),
            (SHARE, 3),
            (MAP_SHARED, 2),
            (MAP_SHARED, 3),
            (USAGE, 0),
            (USAGE, 3),
            (MAP_DEVICE, 3),
            (DEVICE_PAGES, 2),
            (DEVICE_PAGES, 3),
        ] {
            let mut words = [0; 4];
            words[unused] = 1;
            let answer = world.ask(7, operation, words);
            assert_eq!(answer, Err(wrong(Argument::Unused)));
        }
    });
}

#[test]
fn a_range_has_1_to_256_pages_at_a_multiple_of_4096() {
    alone(PLENTY, |world| {
        for operation in [MAP, UNMAP] {
            let access = if operation == MAP { 3 } else { 0 };
            let mut ask = |address, pages| world.ask(7, operation, [address, pages, access, 0]);
            assert!(ask(MAP_END - 256 * P, 256).is_ok());
            assert_eq!(ask(A, 0), Err(wrong(Argument::Word2)));
            assert_eq!(ask(A, 257), Err(wrong(Argument::Word2)));
            assert_eq!(ask(A, u64::MAX), Err(wrong(Argument::Word2)));
            assert_eq!(ask(A + 1, 0), Err(wrong(Argument::Word1)));
            // Each is right alone, but the end is too high.
            assert_eq!(ask(MAP_END - P, 2), Err(wrong(Argument::Word1)));
        }
        let mut share = |address, size| world.ask(7, SHARE, [address, size, 0, 0]);
        assert_eq!(share(A, 1 << 32), Err(wrong(Argument::Word2)));
        assert_eq!(share(A, 257 | 1 << 32), Err(wrong(Argument::Word2)));
        assert_eq!(share(0, 1 | 1 << 32), Err(wrong(Argument::Word1)));
        assert_eq!(share(MAP_END - P, 2 | 1 << 32), Err(wrong(Argument::Word1)));
    });
}

#[test]
fn the_example_of_map() {
    alone(PLENTY, |world| {
        let before = world.used(7);
        assert_eq!(world.map(7, 0, 16, RW), Ok(0x2000_0000_0000));
        assert_eq!(world.used(7), before + 22);
    });
}

#[test]
fn errors_of_map_in_order() {
    // Everything applies at once, and then one error after the other goes away.
    with_ram(64, |world| {
        world.create(7, 80 + 7).unwrap();
        world.map(7, A, 1, RW).unwrap();
        while world.create(20, PLENTY).is_ok() {
            // Leaves less than 80 Pages free.
            while world.map(20, 0, 1, RW).is_ok() {}
        }
        assert_eq!(free_frames(world), 0);
        let map = |world: &mut World, address, access| world.ask(7, MAP, [address, 1, access, 0]);
        assert_eq!(map(world, A, 7), Err(wrong(Argument::Word3)));
        assert_eq!(map(world, A, 3), Err(Error::AlreadyExists));
        assert_eq!(map(world, A + P, 3), Err(Error::LimitReached));
        assert_eq!(map(world, 0, 3), Err(Error::LimitReached));
        world.end(7);
        while world.map(20, 0, 1, RW).is_ok() {}
        assert_eq!(world.map(20, A + LEVEL_3, 1, RW), Err(Error::OutOfMemory));
        assert_eq!(world.map(20, 0, 256, RW), Err(Error::OutOfMemory));
    });
}

#[test]
fn a_part_that_is_in_use_is_enough_for_already_exists() {
    alone(PLENTY, |world| {
        world.map(7, A + 4 * P, 2, RW).unwrap();
        for (first, pages, is_free) in [
            (3, 1, true),
            (3, 2, false),
            (4, 1, false),
            (5, 1, false),
            (5, 9, false),
            (0, 20, false),
            (6, 1, true),
        ] {
            let answer = world.map(7, A + first * P, pages, R);
            let expected = if is_free {
                Ok(A + first * P)
            } else {
                Err(Error::AlreadyExists)
            };
            assert_eq!(answer, expected, "{first}, {pages}");
        }
    });
}

#[test]
fn unmap_skips_what_is_in_no_range() {
    alone(PLENTY, |world| {
        world.unmap(7, A, 256).unwrap();
        world.map(7, A + P, 2, RW).unwrap();
        world.map(7, A + 5 * P, 2, R).unwrap();
        world.map(7, A + 8 * P, 2, RW).unwrap();
        for page in [1, 2, 8, 9] {
            assert!(world.write(7, A + page * P, page));
        }
        for _ in 0..2 {
            world.unmap(7, A + 2 * P, 7).unwrap();
            assert_eq!(world.used(7), 80 + 2 + 6);
        }
        // What is left has kept its contents.
        assert_eq!(world.read(7, A + P), Some(1));
        assert_eq!(world.read(7, A + 9 * P), Some(9));
        for page in [0, 2, 5, 6, 8, 10] {
            assert_eq!(world.read(7, A + page * P), None);
        }
    });
}

#[test]
fn unmap_fails_if_it_would_make_too_many_ranges() {
    alone(PLENTY, |world| {
        world.map(7, A, 5, RW).unwrap();
        for index in 1..127 {
            world.map(7, A + 10 * index * P, 1, RW).unwrap();
        }
        // Splitting gives the 128th range.
        world.unmap(7, A + 2 * P, 1).unwrap();
        world.unmap(7, A + 10 * P, 1).unwrap();
        world.map(7, A + 5000 * P, 3, RW).unwrap();
        let used = world.used(7);
        assert_eq!(world.unmap(7, A + 5001 * P, 1), Err(Error::LimitReached));
        assert_eq!(world.used(7), used);
        // The ends of a range can go, and so can all of it.
        world.unmap(7, A + 5000 * P, 1).unwrap();
        world.unmap(7, A + 5002 * P, 1).unwrap();
        world.unmap(7, A + 5001 * P, 1).unwrap();
    });
}

#[test]
fn unmap_of_a_shared_page_ends_the_whole_share() {
    three(|world| {
        world.map(7, A, 8, RW).unwrap();
        let ends = world.share(7, A, 4, RW, 12).unwrap();
        let stays = world.share(7, A + 4 * P, 4, RW, 12).unwrap();
        world.map_shared(12, ends, A).unwrap();
        world.map_shared(12, stays, A + 4 * P).unwrap();
        for page in 0..8 {
            assert!(world.write(12, A + page * P, 10 + page));
        }
        world.unmap(7, A + 3 * P, 1).unwrap();
        // Program 7 has lost one Page, and program 12 all four.
        assert_eq!(world.read(7, A), Some(10));
        for page in 0..4 {
            assert!(world.fake.reach(at(12), A + page * P, R).is_none());
        }
        assert_eq!(world.read(12, A), None);
        assert_eq!(world.read(12, A + 4 * P), Some(14));
        assert_eq!(world.map_shared(12, ends, 0), Err(Error::NotFound));
    });
}

#[test]
fn unmap_of_a_borrowed_page_takes_the_whole_range() {
    three(|world| {
        world.map(7, A, 100, RW).unwrap();
        let share = world.share(7, A, 100, RW, 12).unwrap();
        world.map_shared(12, share, A + P).unwrap();
        assert!(world.write(12, A + P, 5));
        world.map(12, A, 1, RW).unwrap();
        // The request names the last Page of it, and nothing else.
        world.unmap(12, A + 100 * P, 1).unwrap();
        for page in 1..101 {
            assert!(!world.touch(12, A + page * P, R));
        }
        assert_eq!(world.used(12), 80 + 1 + 6);
        assert!(world.write(12, A, 1));
        // The other program keeps its memory.
        assert_eq!(world.read(7, A), Some(5));
        // The share still exists, so it can be mapped again.
        assert_eq!(world.map_shared(12, share, 0), Ok([A + P, 100, 3]));
        assert_eq!(world.read(12, A + P), Some(5));
    });
}

#[test]
fn both_programs_see_the_same_memory() {
    three(|world| {
        world.map(7, A, 3, RW).unwrap();
        let share = world.share(7, A + P, 2, RW, 12).unwrap();
        assert_eq!(
            world.map_shared(12, share, MAP_START),
            Ok([MAP_START, 2, 3])
        );
        // It does not matter who uses a Page first.
        assert!(world.write(12, MAP_START, 1));
        assert_eq!(world.read(7, A + P), Some(1));
        assert!(world.write(7, A + 2 * P, 2));
        assert_eq!(world.read(12, MAP_START + P), Some(2));
        assert!(world.write(12, MAP_START + P, 3));
        assert_eq!(world.read(7, A + 2 * P), Some(3));
        // Nothing else is shared.
        assert!(!world.touch(12, MAP_START + 2 * P, R));
        assert!(!world.touch(12, MAP_START - 1, R));
    });
}

#[test]
fn a_share_for_reading_cannot_be_written() {
    three(|world| {
        world.map(7, A, 1, RW).unwrap();
        let share = world.share(7, A, 1, R, 12).unwrap();
        assert_eq!(world.map_shared(12, share, A), Ok([A, 1, 1]));
        assert_eq!(world.read(12, A), Some(0));
        assert!(!world.touch(12, A, RW));
        assert!(!world.touch(12, A, RX));
    });
}

#[test]
fn errors_of_share_in_order() {
    three(|world| {
        let share = |world: &mut World, first: u64, pages: u64, access: u64, program: u64| {
            let words = [A + first * P, pages | access << 32, program, 0];
            world.ask(7, SHARE, words)
        };
        for access in [0, 2, 4, 5, 7] {
            let answer = share(world, 0, 1, access, 0);
            assert_eq!(answer, Err(wrong(Argument::Word2)));
        }
        // Page 0 is for reading, Pages 1 and 2 for both, and Page 3 is borrowed.
        world.map(7, A, 1, R).unwrap();
        world.map(7, A + P, 2, RW).unwrap();
        world.map(12, A, 1, RW).unwrap();
        let borrowed = world.share(12, A, 1, RW, 7).unwrap();
        world.map_shared(7, borrowed, A + 3 * P).unwrap();
        // Page 0 does not allow this either, but `NotFound` counts first.
        assert_eq!(share(world, 0, 4, 3, 0), Err(Error::NotFound));
        assert_eq!(share(world, 3, 1, 3, 0), Err(Error::NotFound));
        assert_eq!(share(world, 4, 1, 3, 0), Err(Error::NotFound));
        assert_eq!(share(world, 0, 3, 3, 0), Err(Error::NotAllowed));
        // Nobody has the number 0, program 13 is a stranger, and 7 is no client of itself.
        world.befriend(7, 7);
        for program in [0, 1013, 1007, 1050, u64::MAX] {
            assert_eq!(share(world, 0, 3, 1, program), Err(Error::NotFound));
        }
        // The Pages can be in several ranges.
        for _ in 0..128 {
            assert!(share(world, 0, 3, 1, 1012).is_ok());
        }
        assert_eq!(share(world, 0, 3, 1, 1013), Err(Error::NotFound));
        assert_eq!(share(world, 0, 3, 1, 1012), Err(Error::LimitReached));
        world.unmap(7, A, 1).unwrap();
        assert!(share(world, 1, 2, 3, 1012).is_ok());
    });
}

#[test]
fn a_program_can_be_named_that_has_no_memory() {
    alone(PLENTY, |world| {
        world.map(7, A, 1, RW).unwrap();
        world.befriend(7, 9);
        assert_eq!(world.share(7, A, 1, RW, 9), Err(Error::NotFound));
    });
}

#[test]
fn code_can_be_shared_for_reading() {
    three(|world| {
        world.map(7, A, 1, RX).unwrap();
        assert_eq!(world.share(7, A, 1, RW, 12), Err(Error::NotAllowed));
        assert!(world.share(7, A, 1, R, 12).is_ok());
    });
}

#[test]
fn the_same_pages_can_be_shared_several_times() {
    three(|world| {
        world.map(7, A, 2, RW).unwrap();
        let first = world.share(7, A, 2, RW, 12).unwrap();
        let second = world.share(7, A, 2, R, 12).unwrap();
        assert_ne!(first, second);
        world.map_shared(12, first, A).unwrap();
        world.map_shared(12, second, A + 2 * P).unwrap();
        assert!(world.write(12, A, 6));
        assert_eq!(world.read(12, A + 2 * P), Some(6));
        world.unmap(12, A, 1).unwrap();
        assert_eq!(world.read(12, A + 2 * P), Some(6));
    });
}

#[test]
fn numbers_of_shares_are_never_used_twice() {
    three(|world| {
        world.befriend(12, 13);
        let mut numbers = std::collections::BTreeSet::new();
        for _ in 0..5 {
            for index in [7, 12] {
                world.map(index, A, 1, RW).unwrap();
                let number = world.share(index, A, 1, RW, 19 - index).unwrap();
                assert!(numbers.insert(number));
                world.unmap(index, A, 1).unwrap();
                // Another program at the same place does not get them either.
                world.end(index);
                world.create(index, PLENTY).unwrap();
            }
        }
    });
}

#[test]
fn errors_of_map_shared_in_order() {
    three(|world| {
        world.map(7, A, 2, RW).unwrap();
        let share = world.share(7, A, 2, RW, 12).unwrap();
        let other = world.share(7, A, 2, RW, 12).unwrap();
        let unknown = [0, 7, share + 1, share + 128 * 100, share - 1, u64::MAX];
        for number in unknown {
            for address in [1, 0xf000, MAP_END, A + 1] {
                let answer = world.map_shared(12, number, address);
                assert_eq!(answer, Err(wrong(Argument::Word2)));
            }
            // The share does not exist, so it has no size either.
            assert_eq!(
                world.map_shared(12, number, MAP_END - P),
                Err(Error::NotFound)
            );
        }
        // It is not for this program, nor for its owner.
        assert_eq!(world.map_shared(13, share, 0), Err(Error::NotFound));
        assert_eq!(world.map_shared(7, share, 0), Err(Error::NotFound));

        world.map_shared(12, share, 0).unwrap();
        let too_high = world.map_shared(12, share, MAP_END - P);
        assert_eq!(too_high, Err(wrong(Argument::Word2)));
        assert_eq!(world.map_shared(12, share, 0), Err(Error::AlreadyExists));
        assert_eq!(
            world.map_shared(12, share, MAP_START),
            Err(Error::AlreadyExists)
        );
        assert_eq!(
            world.map_shared(12, other, A + P),
            Err(Error::AlreadyExists)
        );
        assert_eq!(
            world.map_shared(12, other, A - P),
            Err(Error::AlreadyExists)
        );
        assert_eq!(
            world.map_shared(12, other, MAP_END - 2 * P),
            Ok([MAP_END - 2 * P, 2, 3])
        );
    });
}

#[test]
fn a_program_borrows_at_most_32_ranges() {
    three(|world| {
        world.map(7, A, 1, RW).unwrap();
        let shares: Vec<_> = (0..34)
            .map(|_| world.share(7, A, 1, RW, 12).unwrap())
            .collect();
        for (share, index) in shares.iter().zip(0..32) {
            // They are neighbours, but never one range.
            let mapped = world.map_shared(12, *share, 0);
            assert_eq!(mapped, Ok([A + index * P, 1, 3]));
        }
        assert_eq!(world.used(12), 80 + 32 * 2 + 6);
        assert_eq!(
            world.map_shared(12, shares[0], 0),
            Err(Error::AlreadyExists)
        );
        assert_eq!(
            world.map_shared(12, shares[32], 0),
            Err(Error::LimitReached)
        );
        world.unmap(12, A + 7 * P, 1).unwrap();
        assert_eq!(world.map_shared(12, shares[33], 0), Ok([A + 7 * P, 1, 3]));
        assert_eq!(
            world.map_shared(12, shares[32], 0),
            Err(Error::LimitReached)
        );
    });
}

#[test]
fn borrowed_ranges_count_towards_the_128() {
    three(|world| {
        world.map(7, A, 1, RW).unwrap();
        let share = world.share(7, A, 1, RW, 12).unwrap();
        let other = world.share(7, A, 1, RW, 12).unwrap();
        world.map_shared(12, share, MAP_START).unwrap();
        for index in 0..127 {
            world.map(12, A + 2 * index * P, 1, RW).unwrap();
        }
        assert_eq!(world.map(12, 0, 1, R), Err(Error::LimitReached));
        // Between two others, so it would need no room if it could be joined.
        assert_eq!(world.map_shared(12, other, A + P), Err(Error::LimitReached));
        world.unmap(12, A, 1).unwrap();
        assert!(world.map_shared(12, other, A + P).is_ok());
    });
}

#[test]
fn map_shared_respects_the_limit_and_then_the_ram() {
    with_ram(96, |world| {
        world.befriend(7, 12);
        world.create(7, PLENTY).unwrap();
        world.create(12, 80 + 8).unwrap();
        world.map(7, A, 128, RW).unwrap();
        let small = world.share(7, A, 127, RW, 12).unwrap();
        let large = world.share(7, A, 128, RW, 12).unwrap();
        while world.map(7, 0, 1, RW).is_ok() {}
        assert_eq!(free_frames(world), 0);
        assert_eq!(world.map_shared(12, large, 0), Err(Error::LimitReached));
        assert_eq!(world.map_shared(12, small, 0), Err(Error::OutOfMemory));
        // The stack of program 7 is full of promises, but these frames come back.
        world.unmap(7, A + 128 * P, 48).unwrap();
        assert_eq!(world.map_shared(12, small, 0), Ok([A, 127, 3]));
    });
}

#[test]
fn a_write_after_the_end_of_a_share_gets_a_new_page() {
    three(|world| {
        world.map(7, A, 70, RW).unwrap();
        let share = world.share(7, A, 70, RW, 12).unwrap();
        world.map_shared(12, share, A).unwrap();
        assert!(world.write(12, A, 42));
        assert_eq!(world.used(12), 80 + 2 + 6);
        world.unmap(7, A + 69 * P, 1).unwrap();
        // The range counts as before.
        assert_eq!(world.used(12), 80 + 2 + 6);
        // Any other access ends the program.
        assert!(!world.touch(12, A, R));
        assert!(!world.touch(12, A, RX));
        assert!(world.touch(12, A, RW));
        assert_eq!(world.read(12, A), Some(0));
        assert_eq!(world.used(12), 80 + 2 + 6 + 1);
        assert!(world.write(12, A, 43));
        assert_eq!(world.read(12, A), Some(43));
        // The owner still has its own.
        assert_eq!(world.read(7, A), Some(42));
        assert!(!world.touch(12, A + P, R));

        // The range is still a borrowed one: its Pages can be neither shared nor copied.
        assert_eq!(world.share(12, A, 1, RW, 7), Err(Error::NotFound));
        let copy = world.fill(13, MAP_START, (12, A), 1, R);
        assert_eq!(copy, Err(Error::NotFound));
        // It is not joined, and a part takes all of it.
        world.map(12, A + 70 * P, 1, RW).unwrap();
        world.unmap(12, A + 5 * P, 1).unwrap();
        assert!(!world.touch(12, A, RW));
        assert_eq!(world.used(12), 80 + 1 + 6);
        assert!(world.write(12, A + 70 * P, 1));
    });
}

#[test]
fn a_range_after_the_end_of_its_share_stays_one_of_32() {
    three(|world| {
        world.map(7, A, 2, RW).unwrap();
        for index in 0..32 {
            let share = world.share(7, A, 1, RW, 12).unwrap();
            world.map_shared(12, share, A + index * P).unwrap();
        }
        world.unmap(7, A, 1).unwrap();
        let share = world.share(7, A + P, 1, RW, 12).unwrap();
        assert_eq!(world.map_shared(12, share, 0), Err(Error::LimitReached));
        assert!(world.write(12, A, 1));
        world.unmap(12, A, 1).unwrap();
        assert_eq!(world.map_shared(12, share, 0), Ok([A, 1, 3]));
    });
}

#[test]
fn a_new_page_needs_write_a_limit_and_ram() {
    three(|world| {
        world.map(7, A, 1, RW).unwrap();
        let share = world.share(7, A, 1, R, 12).unwrap();
        world.map_shared(12, share, A).unwrap();
        world.end(7);
        assert!(!world.touch(12, A, RW));
        world.create(7, PLENTY).unwrap();
    });
    with_ram(64, |world| {
        world.befriend(7, 12);
        world.create(7, PLENTY).unwrap();
        world.create(12, 80 + 9).unwrap();
        world.map(7, A, 2, RW).unwrap();
        let share = world.share(7, A, 2, RW, 12).unwrap();
        world.map_shared(12, share, A).unwrap();
        world.unmap(7, A, 2).unwrap();
        while world.map(7, 0, 1, RW).is_ok() {}
        assert_eq!(free_frames(world), 0);
        assert!(!world.touch(12, A, RW));
        world.unmap(7, A, 4).unwrap();
        // The first new Page fits into the limit, and the second one does not.
        assert!(world.write(12, A, 1));
        assert_eq!(world.used(12), 89);
        assert!(!world.touch(12, A + P, RW));
        assert!(world.write(12, A, 2));
    });
}

#[test]
fn the_example_at_the_end() {
    three(|world| {
        assert_eq!(world.map(7, 0, 1, RW), Ok(0x2000_0000_0000));
        let share = world.share(7, 0x2000_0000_0000, 1, RW, 12).unwrap();
        assert_eq!(world.map_shared(13, share, 0), Err(Error::NotFound));
        assert_eq!(world.map_shared(12, share, 0), Ok([0x2000_0000_0000, 1, 3]));
        assert!(world.write(12, 0x2000_0000_0000, 42));
        assert_eq!(world.read(7, 0x2000_0000_0000), Some(42));
        world.end(7);
        assert!(world.write(12, 0x2000_0000_0000, 43));
        assert_eq!(world.read(12, 0x2000_0000_0000), Some(43));
        world.create(7, PLENTY).unwrap();
    });
}

// Who ends first.

#[test]
fn owner_and_borrower_can_stop_in_every_order() {
    /// How one of the two gives up the memory.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Stop {
        /// It gives back one of the Pages.
        Unmaps,
        /// It ends.
        Ends,
    }
    let stop = |world: &mut World, index, how| match how {
        Stop::Unmaps => world.unmap(index, A + P, 1).unwrap(),
        Stop::Ends => world.end(index),
    };
    // Which Pages each has used before: none, the first, the second, or both.
    for (used_by_7, used_by_12) in (0..16).map(|bits| (bits & 3, bits >> 2)) {
        for how_7 in [Stop::Unmaps, Stop::Ends] {
            for how_12 in [Stop::Unmaps, Stop::Ends] {
                for owner_first in [true, false] {
                    with_ram(64, |world| {
                        world.befriend(7, 12);
                        world.create(7, PLENTY).unwrap();
                        world.create(12, PLENTY).unwrap();
                        world.map(7, A, 2, RW).unwrap();
                        let share = world.share(7, A, 2, RW, 12).unwrap();
                        world.map_shared(12, share, A).unwrap();
                        for page in 0..2 {
                            for (index, used) in [(7, used_by_7), (12, used_by_12)] {
                                if used & (1 << page) != 0 {
                                    assert!(world.write(index, A + page * P, 9));
                                }
                            }
                        }
                        if owner_first {
                            stop(world, 7, how_7);
                            // The borrower has lost everything, and may get a new Page.
                            assert_eq!(world.fake.mapped(at(12)).count(), 0);
                            if used_by_7 == 0 {
                                assert!(world.write(12, A, 1));
                            }
                            stop(world, 12, how_12);
                        } else {
                            stop(world, 12, how_12);
                            // The owner has lost nothing.
                            let was_used = (used_by_7 | used_by_12) & 1 != 0;
                            let value = if was_used { 9 } else { 0 };
                            assert_eq!(world.read(7, A), Some(value));
                            let again = world.map_shared(12, share, A);
                            match how_12 {
                                Stop::Unmaps => {
                                    assert!(again.is_ok());
                                    world.unmap(12, A, 1).unwrap();
                                }
                                Stop::Ends => assert_eq!(again, Err(Error::Gone)),
                            }
                            stop(world, 7, how_7);
                        }
                        world.end(7);
                        world.end(12);
                        world.assert_all_free();
                    });
                }
            }
        }
    }
}

#[test]
fn a_share_ends_with_the_program_that_it_is_for() {
    three(|world| {
        world.map(7, A, 1, RW).unwrap();
        let shares: Vec<_> = (0..128)
            .map(|_| world.share(7, A, 1, RW, 12).unwrap())
            .collect();
        assert_eq!(world.share(7, A, 1, RW, 12), Err(Error::LimitReached));
        world.end(12);
        // A new program at the same place gets nothing of the old one.
        world.create(12, PLENTY).unwrap();
        for share in shares {
            assert_eq!(world.map_shared(12, share, 0), Err(Error::NotFound));
        }
        assert!(world.share(7, A, 1, RW, 12).is_ok());
    });
}

#[test]
fn two_programs_can_share_with_each_other() {
    for first in [7, 12] {
        three(|world| {
            for (from, to) in [(7, 12), (12, 7)] {
                world.map(from, A, 2, RW).unwrap();
                let share = world.share(from, A, 2, RW, to).unwrap();
                world.map_shared(to, share, A + LEVEL_1).unwrap();
                assert!(world.write(to, A + LEVEL_1, from as u64));
            }
            assert_eq!(world.read(7, A), Some(7));
            world.end(first);
            let other = 19 - first;
            assert_eq!(world.read(other, A), Some(other as u64));
            assert!(!world.touch(other, A + LEVEL_1, R));
            assert!(world.write(other, A + LEVEL_1, 1));
            world.create(first, PLENTY).unwrap();
        });
    }
}

// What the module for programs uses.

#[test]
fn a_program_needs_80_pages_of_ram() {
    // One chunk for the CapTable, 3 for the 5 blocks of 8 KiB, and 17 for 66 frames.
    with_ram(21, |world| {
        assert_eq!(world.memory.free_pages(), 84);
        world.create(7, 80).unwrap();
        // One block of 8 KiB and two frames are left over.
        assert_eq!(world.memory.free_pages(), 4);
        assert_eq!(world.create(7, 80), Err(Error::AlreadyExists));
        assert_eq!(world.create(8, 80), Err(Error::OutOfMemory));
        world.end(7);
        world.end(7);
        world.assert_all_free();
    });
    with_ram(20, |world| {
        assert_eq!(world.create(7, 80), Err(Error::OutOfMemory));
        world.assert_all_free();
    });
}

#[test]
fn nobody_at_a_place_gets_gone() {
    alone(PLENTY, |world| {
        assert_eq!(world.map(8, 0, 1, RW), Err(Error::Gone));
        assert_eq!(world.ask(8, USAGE, [0; 4]), Err(Error::Gone));
        assert_eq!(world.memory.object_frames(at(8)), None);
        assert_eq!(world.fill(8, A, (7, STACK_START), 1, R), Err(Error::Gone));
        assert_eq!(
            world.fill(7, A, (8, STACK_START), 1, R),
            Err(Error::NotFound)
        );
    });
}

#[test]
fn fill_copies_from_ranges_stack_and_archive() {
    three(|world| {
        let archive = |world: &mut World| world.memory.add_archive(&mut world.fake, at(7), 3);
        archive(world).unwrap();
        world.map(7, A, 2, RW).unwrap();
        assert!(world.write(7, A, 1));
        assert!(world.write(7, stack(63), 2));
        // One Page of the archive has been used, and the other two have not.
        let bytes = Fake::archive_bytes;
        assert_eq!(world.read(7, ARCHIVE_START + P), Some(bytes(1)));
        world.fill(12, A, (7, A), 2, RX).unwrap();
        world.fill(12, A + 2 * P, (7, stack(63)), 1, RX).unwrap();
        world
            .fill(12, A + 3 * P, (7, ARCHIVE_START), 3, RX)
            .unwrap();
        assert_eq!(world.used(12), 80 + 6 + 6);
        // The copies stay as they are.
        assert!(world.write(7, A, 7));
        let expected = [1, 0, 2, bytes(0), bytes(1), bytes(2)];
        for (value, page) in expected.into_iter().zip(0..) {
            assert_eq!(world.read(12, A + page * P), Some(value));
        }
        assert!(world.touch(12, A, RX));
        assert!(!world.touch(12, A, RW));
    });
}

#[test]
fn only_own_pages_that_exist_have_a_frame() {
    three(|world| {
        world.map(7, A, 2, RW).unwrap();
        assert_eq!(world.memory.page(at(7), A), None);
        assert!(world.write(7, A, 1));
        let frame = world.memory.page(at(7), A).unwrap();
        // Every address in the Page leads to it.
        assert_eq!(world.memory.page(at(7), A + P - 1), Some(frame));
        assert_eq!(world.memory.page(at(7), A + P), None);
        assert_eq!(world.memory.page(at(7), A - 1), None);
        assert_eq!(world.memory.page(at(8), A), None);

        let share = world.share(7, A, 1, RW, 12).unwrap();
        world.map_shared(12, share, A).unwrap();
        assert_eq!(world.read(12, A), Some(1));
        assert_eq!(world.memory.page(at(12), A), None);
    });
}

#[test]
fn errors_of_fill_in_order() {
    with_ram(64, |world| {
        world.create(7, PLENTY).unwrap();
        world.create(12, 80 + 8).unwrap();
        world.befriend(7, 12);
        world.map(7, A, 64, RW).unwrap();
        world.map(12, A, 1, RW).unwrap();
        let share = world.share(12, A, 1, RW, 7).unwrap();
        world.map_shared(7, share, A + 64 * P).unwrap();
        while world.map(7, A + 1000 * P, 1, RW).is_ok() || world.map(7, 0, 1, RW).is_ok() {}
        assert_eq!(free_frames(world), 0);

        // The last Page is borrowed, or is not there, or has an address that is too high.
        for source in [A + P, STACK_END - 63 * P, 0, u64::MAX - P + 1] {
            let answer = world.fill(12, A, (7, source), 64, R);
            assert_eq!(answer, Err(Error::NotFound), "{source:#x}");
        }
        assert_eq!(world.fill(12, A, (7, A), 64, R), Err(Error::AlreadyExists));
        assert_eq!(
            world.fill(12, A + P, (7, A), 64, R),
            Err(Error::LimitReached)
        );
        assert_eq!(world.fill(12, A + P, (7, A), 1, R), Err(Error::OutOfMemory));
        world.unmap(7, A + 65 * P, 1).unwrap();
        assert_eq!(world.fill(12, A + P, (7, A), 1, R), Ok(()));
        assert_eq!(world.used(12), 88);
    });
}

#[test]
fn fill_joins_neighbours_and_respects_128_ranges() {
    alone(PLENTY, |world| {
        world.create(12, PLENTY).unwrap();
        for index in 0..128 {
            world
                .fill(12, A + 2 * index * P, (7, stack(0)), 1, R)
                .unwrap();
        }
        let answer = world.fill(12, A + P, (7, stack(0)), 1, RW);
        assert_eq!(answer, Err(Error::LimitReached));
        assert_eq!(world.fill(12, A + P, (7, stack(0)), 1, R), Ok(()));
        world.end(12);
    });
}

// How much work a request is.

#[test]
fn the_largest_requests_need_few_actions() {
    with_ram(4096, |world| {
        // Checking everything after each of 8,448 page faults would take long.
        world.is_checked = false;
        world.befriend(7, 12);
        world.create(7, PLENTY).unwrap();
        world.create(12, PLENTY).unwrap();
        let count = |world: &mut World, action: &mut dyn FnMut(&mut World)| {
            let before = world.fake.actions();
            action(world);
            world.fake.actions() - before
        };
        // 12 for the PageTables with their chunks, and 64 chunks for the frames.
        let start = A + LEVEL_3 - 128 * P;
        let map = count(world, &mut |world| {
            world.map(7, start, 256, RW).unwrap();
        });
        assert!(map <= 6 + 3 + 64, "{map}");
        for page in 0..256 {
            assert!(world.write(7, start + page * P, 1));
        }
        for index in 0..32 {
            let share = world.share(7, start, 256, RW, 12).unwrap();
            world.map_shared(12, share, A + 256 * index * P).unwrap();
        }
        for page in 0..32 * 256 {
            assert!(world.write(12, A + page * P, 1));
        }
        world.is_checked = true;
        // For each of the 32 shares, 3 blocks with the capabilities of 256 Pages.
        let unmap = count(world, &mut |world| world.unmap(7, start, 1).unwrap());
        assert!(unmap <= 32 * (3 + 2) + 2, "{unmap}");
        let rest = count(world, &mut |world| world.unmap(7, start, 256).unwrap());
        assert!(rest <= 255 + 64 + 6 + 6, "{rest}");
        world.end(7);
        world.end(12);
        world.assert_all_free();
    });
}

#[test]
fn a_cap_table_is_a_whole_chunk() {
    alone(PLENTY, |world| {
        let count = |world: &World, state| {
            let chunks = world.fake.chunks().iter();
            chunks.filter(|&&chunk| chunk == state).count()
        };
        assert_eq!(count(world, ChunkState::CapTable(at(7))), 1);
        assert_eq!(count(world, ChunkState::Split(Parts::Halves)), 3);
        assert_eq!(count(world, ChunkState::Split(Parts::Quarters)), 17);
    });
}

/// `docs/design/root.md` gives these numbers.
#[test]
fn notes_are_small() {
    use root::frames::ChunkNote;
    use root::memory::{FrameNote, Program};
    assert_eq!(size_of::<FrameNote>(), 20);
    assert_eq!(size_of::<ChunkNote>(), 12);
    let program = size_of::<Program>();
    assert!((8 * 1024..=11 * 1024).contains(&program), "{program}");
}

#[test]
fn storage_of_a_wrong_size_is_refused() {
    use protocol::programs::MAX_DEVICE_PROGRAMS;
    use root::frames::ChunkNote;
    use root::memory::{DriverNote, FrameNote, Memory, Program, Sizes, Storage};
    let sizes = Sizes::new(40).unwrap();
    assert_eq!((sizes.frames, sizes.programs), (160, 2));
    for wrong in 0..5 {
        let less = |part: usize, size: usize| if part == wrong { size - 1 } else { size };
        let memory = Memory::new(Storage {
            chunks: &mut vec![ChunkNote::EMPTY; less(0, sizes.chunks)],
            frames: &mut vec![FrameNote::EMPTY; less(1, sizes.frames)],
            // There can be fewer than usual, but not none.
            programs: &mut vec![Program::EMPTY; if wrong == 2 { 0 } else { 1 }],
            drivers: &mut vec![DriverNote::EMPTY; less(3, MAX_DEVICE_PROGRAMS)],
        })
        .is_some();
        assert_eq!(memory, wrong == 4);
    }
    assert_eq!(Sizes::new(1 << 30), None);
}

// Limits of programs that others have created.

/// Returns what `usage` says: how many Pages count, the limit, and how many of them count for
/// the programs that this one has created.
fn usage(world: &mut World, index: usize) -> [u64; 3] {
    let [used, limit, given, zero] = world.ask(index, USAGE, [0; 4]).unwrap();
    assert_eq!(zero, 0);
    [used, limit, given]
}

#[test]
fn a_new_program_takes_its_limit_from_its_creator() {
    with_ram(256, |world| {
        world.create(7, 1000).unwrap();
        world.create_for(Some(7), 12, 600).unwrap();
        // The whole limit counts, and not only what the program uses.
        assert_eq!(usage(world, 7), [680, 1000, 600]);
        assert_eq!(usage(world, 12), [80, 600, 0]);
        // 320 are left. The limit counts before the RAM.
        let answer = world.create_for(Some(7), 13, 321);
        assert_eq!(answer, Err(Error::LimitReached));
        world.create_for(Some(7), 13, 320).unwrap();
        assert_eq!(usage(world, 7), [1000, 1000, 920]);
        assert_eq!(world.map(7, 0, 1, RW), Err(Error::LimitReached));
        // What a program uses comes out of its own limit.
        world.map(12, 0, 256, RW).unwrap();
        assert_eq!(usage(world, 7), [1000, 1000, 920]);

        world.end(13);
        world.memory.count_less(at(7), 240);
        assert_eq!(usage(world, 7), [760, 1000, 680]);
        world.memory.count_less(at(7), 80);
        assert_eq!(usage(world, 7), [680, 1000, 600]);
        world.end(12);
        world.memory.count_less(at(7), 600);
        assert_eq!(usage(world, 7), [80, 1000, 0]);
        world.end(7);
        world.assert_all_free();
    });
}

#[test]
fn a_creator_has_to_be_there() {
    with_ram(64, |world| {
        assert_eq!(world.create_for(Some(3), 4, 80), Err(Error::Gone));
        assert_eq!(world.create(128, 80), Err(Error::Gone));
    });
}

#[test]
fn others_can_go_on_between_two_steps_of_an_end() {
    three(|world| {
        world.map(7, A, 256, RW).unwrap();
        world.map(7, A + LEVEL_1, 200, RW).unwrap();
        let share = world.share(7, A, 256, RW, 12).unwrap();
        world.map_shared(12, share, A).unwrap();
        assert!(world.write(7, A, 1));
        assert!(world.write(12, A + P, 2));
        // Program 12 also shares something with the one that ends.
        world.map(12, A + LEVEL_2, 1, RW).unwrap();
        let back = world.share(12, A + LEVEL_2, 1, RW, 7).unwrap();
        world.map_shared(7, back, A + LEVEL_3).unwrap();
        world.share(12, A + LEVEL_2, 1, RW, 7).unwrap();

        let frames = world.memory.object_frames(at(7)).unwrap();
        for frame in [frames.thread, frames.objects] {
            root::machine::Machine::clear(&mut world.fake, frame);
        }
        let mut steps = 0;
        while !world.memory.end(&mut world.fake, at(7)) {
            world.check();
            steps += 1;
            // The borrower gets new Pages, uses its own, and asks for more.
            assert!(world.write(12, A + steps * P, steps));
            assert!(world.write(12, A + LEVEL_2, steps));
            world.map(12, 0, 1, RW).unwrap();
            assert_eq!(
                world.share(12, A + LEVEL_2, 1, RW, 13),
                Err(Error::NotFound)
            );
        }
        assert!(steps >= 3, "{steps}");
        world.check();
        assert!(world.fake.is_empty(at(7)));
        // Both shares with it are over, so there is room for 128 again.
        world.create(7, PLENTY).unwrap();
        for _ in 0..128 {
            world.share(12, A + LEVEL_2, 1, RW, 7).unwrap();
        }
    });
}

#[test]
fn many_shares_end_in_several_steps() {
    three(|world| {
        world.is_checked = false;
        world.map(7, A, 256, RW).unwrap();
        for index in 0..32 {
            let share = world.share(7, A, 256, RW, 12).unwrap();
            world.map_shared(12, share, A + 256 * index * P).unwrap();
        }
        world.is_checked = true;
        // One share with 256 Pages is as much as one step may do.
        let frames = world.memory.object_frames(at(7)).unwrap();
        for frame in [frames.thread, frames.objects] {
            root::machine::Machine::clear(&mut world.fake, frame);
        }
        let mut steps = 0;
        loop {
            let before = world.fake.actions();
            let is_gone = world.memory.end(&mut world.fake, at(7));
            let actions = world.fake.actions() - before;
            assert!(actions <= 256 + 64 + 12, "{actions}");
            steps += 1;
            if is_gone {
                break;
            }
        }
        assert!((33..40).contains(&steps), "{steps}");
        world.create(7, PLENTY).unwrap();
    });
}
