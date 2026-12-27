//! What `docs/spec/copies.md` and `docs/spec/memory-server.md` promise about pots, copies and
//! `become`, sentence by sentence.
//!
//! Program 1 is the first of its pot, and 2 and 3 join it. Program 20 is in a pot of its own.

use protocol::Error;
use protocol::memory::{CHOICE_START, MAP_START, PAGE_SIZE, STACK_START};
use root::machine::Machine;

use crate::world::*;

/// The address where the server starts to choose.
const A: u64 = CHOICE_START;

/// The size of a Page.
const P: u64 = PAGE_SIZE;

/// How much memory one PageTable of each level covers.
const LEVEL_1: u64 = 512 * P;
const LEVEL_2: u64 = 512 * LEVEL_1;
const LEVEL_3: u64 = 512 * LEVEL_2;

/// Ends the members first and leaves the pot for each, then ends the others, and checks that
/// nothing is left.
fn finish(world: &mut World, members: &[usize], others: &[usize]) {
    for &member in members {
        // A member that `adopt` has used up is gone already.
        if world.memory.object_frames(at(member)).is_some() {
            world.end(member);
            world.memory.leave_pot(at(1));
            world.check();
        }
    }
    for &other in others {
        world.end(other);
    }
    world.assert_all_free();
}

/// Maps `pages` Pages at `address`, also more than 256.
fn map_long(world: &mut World, index: usize, address: u64, pages: u64) {
    for done in (0..pages).step_by(256) {
        let count = (pages - done).min(256);
        world.map(index, address + done * P, count, RW).unwrap();
    }
}

/// Returns whether a program has a Page at an address already, without using it.
fn is_there(world: &World, index: usize, address: u64) -> bool {
    world.memory.page(at(index), address).is_some()
}

// The pot.

#[test]
fn every_program_of_a_pot_counts_at_least_80() {
    with_ram(256, |world| {
        world.create(1, 160).unwrap();
        assert_eq!(world.usage(1), [80, 160, 0]);
        world.create_here(2, 1).unwrap();
        for index in [1, 2] {
            assert_eq!(world.usage(index), [160, 160, 0]);
            assert_eq!(world.own(index), 80);
        }
        assert_eq!(world.create_here(3, 1), Err(Error::OutOfMemory));
        assert_eq!(world.create_here(3, 2), Err(Error::OutOfMemory));
        finish(world, &[2], &[1]);
    });
}

#[test]
fn create_here_needs_80_pages_in_the_pot() {
    with_ram(256, |world| {
        world.create(1, 239).unwrap();
        world.create_here(2, 1).unwrap();
        assert_eq!(world.create_here(3, 1), Err(Error::OutOfMemory));
        assert_eq!(world.create_here(2, 1), Err(Error::AlreadyExists));
        assert_eq!(world.create_here(3, 50), Err(Error::Gone));
        finish(world, &[2], &[1]);
    });
}

#[test]
fn create_here_needs_free_ram() {
    with_ram(32, |world| {
        world.create(1, PLENTY).unwrap();
        assert_eq!(world.create_here(2, 1), Err(Error::OutOfMemory));
        finish(world, &[], &[1]);
    });
}

#[test]
fn a_program_that_has_ended_counts_80_until_it_leaves() {
    with_ram(1024, |world| {
        world.create(1, PLENTY).unwrap();
        world.create_here(2, 1).unwrap();
        map_long(world, 2, A, 1024);
        let others = world.own(1);
        let mut last = world.usage(1)[0];
        let frames = world.memory.object_frames(at(2)).unwrap();
        world.fake.clear(frames.thread);
        world.fake.clear(frames.objects);
        let mut steps = 0;
        while !world.memory.end(&mut world.fake, at(2)) {
            world.check();
            let used = world.usage(1)[0];
            assert!(used >= others + 80, "an Ending program counts at least 80");
            assert!(used <= last);
            last = used;
            steps += 1;
        }
        assert!(steps >= 3);
        world.check();
        assert_eq!(world.usage(1)[0], others + 80);
        world.memory.leave_pot(at(1));
        world.check();
        assert_eq!(world.usage(1)[0], others);
        finish(world, &[], &[1]);
    });
}

#[test]
fn an_ended_program_still_takes_its_80_pages() {
    with_ram(256, |world| {
        world.create(1, 160).unwrap();
        world.create_here(2, 1).unwrap();
        world.end(2);
        assert_eq!(world.usage(1)[0], 160);
        assert_eq!(world.map(1, 0, 1, RW), Err(Error::LimitReached));
        assert_eq!(world.create_here(3, 1), Err(Error::OutOfMemory));
        world.memory.leave_pot(at(1));
        world.check();
        world.create_here(3, 1).unwrap();
        finish(world, &[3], &[1]);
    });
}

#[test]
fn the_example_of_the_pot() {
    with_ram(512, |world| {
        world.create(20, PLENTY).unwrap();
        world.create_for(Some(20), 1, 16_384).unwrap();
        map_long(world, 1, A, 500);
        // The page leaves PageTables out: 3 for the range.
        let tables = 6;
        assert_eq!(world.usage(1)[0], 580 + tables);
        let mine = world.usage(20)[0];
        assert_eq!(mine, 80 + 16_384);
        world.create_here(2, 1).unwrap();
        world.copy_all(2, 1).unwrap();
        assert_eq!(world.usage(1)[0], 1160 + 2 * tables);
        assert_eq!(world.usage(20)[0], mine);
        world.end(2);
        assert_eq!(world.usage(1)[0], 660 + tables);
        world.memory.leave_pot(at(1));
        world.check();
        assert_eq!(world.usage(1)[0], 580 + tables);
        assert_eq!(world.usage(20)[0], mine);
        world.end(1);
        world.memory.count_less(at(20), 16_384);
        world.check();
        finish(world, &[], &[20]);
    });
}

#[test]
fn map_of_any_program_counts_against_the_shared_limit() {
    with_ram(256, |world| {
        world.create(1, 260).unwrap();
        world.create_here(2, 1).unwrap();
        // 44 Pages and 3 PageTables each.
        world.map(1, 0, 44, RW).unwrap();
        world.map(2, 0, 44, RW).unwrap();
        for index in [1, 2] {
            assert_eq!(world.usage(index), [260, 260, 0]);
            assert_eq!(world.own(index), 130);
            assert_eq!(world.map(index, 0, 1, RW), Err(Error::LimitReached));
        }
        // What one gives back, the other can use.
        world.unmap(1, A, 10).unwrap();
        assert_eq!(world.map(2, 0, 11, RW), Err(Error::LimitReached));
        world.map(2, 0, 10, RW).unwrap();
        finish(world, &[2], &[1]);
    });
}

#[test]
fn one_program_of_a_pot_can_use_everything() {
    with_ram(512, |world| {
        world.create(1, 1000).unwrap();
        world.create_here(2, 1).unwrap();
        // 832 Pages need 4 PageTables.
        map_long(world, 2, A, 1000 - 160 - 8);
        assert_eq!(world.usage(1)[0], 1000);
        assert_eq!(world.map(1, 0, 1, RW), Err(Error::LimitReached));
        finish(world, &[2], &[1]);
    });
}

#[test]
fn limits_of_created_programs_count_for_the_pot() {
    with_ram(512, |world| {
        world.create(1, 500).unwrap();
        world.create_here(2, 1).unwrap();
        world.create_for(Some(2), 20, 200).unwrap();
        for index in [1, 2] {
            assert_eq!(world.usage(index), [360, 500, 200]);
        }
        assert_eq!((world.own(1), world.own(2)), (80, 280));
        // The new program begins a pot of its own.
        assert_eq!(world.usage(20), [80, 200, 0]);
        assert_eq!(world.create_for(Some(1), 21, 141), Err(Error::LimitReached));
        world.create_for(Some(1), 21, 140).unwrap();
        assert_eq!(world.usage(2), [500, 500, 340]);
        assert_eq!(world.map(1, 0, 1, RW), Err(Error::LimitReached));
        assert_eq!(world.map(2, 0, 1, RW), Err(Error::LimitReached));
        world.end(21);
        world.memory.count_less(at(1), 140);
        world.check();
        assert_eq!(world.usage(2), [360, 500, 200]);
        world.end(20);
        world.memory.count_less(at(2), 120);
        world.check();
        // The 80 of an ended program from `create` count in word 3 too.
        assert_eq!(world.usage(1), [240, 500, 80]);
        world.memory.count_less(at(2), 80);
        world.check();
        assert_eq!(world.usage(1), [160, 500, 0]);
        finish(world, &[2], &[1]);
    });
}

#[test]
fn borrowed_memory_counts_against_the_shared_limit() {
    for (pages, cost) in [(1, 8), (127, 8), (128, 10)] {
        for short in [0, 1] {
            with_ram(512, |world| {
                world.create(20, PLENTY).unwrap();
                world.create(1, 160 + cost - short).unwrap();
                world.create_here(2, 1).unwrap();
                world.befriend(2, 20);
                world.map(20, A, pages, RW).unwrap();
                let share = world.share(20, A, pages, RW, 2).unwrap();
                let answer = world.map_shared(2, share, A);
                if short == 0 {
                    assert!(answer.is_ok());
                    assert_eq!(world.usage(1)[0], 160 + cost);
                } else {
                    assert_eq!(answer, Err(Error::LimitReached));
                }
                finish(world, &[2], &[1, 20]);
            });
        }
    }
}

#[test]
fn sharing_within_a_pot_counts_once_for_the_pages() {
    with_ram(256, |world| {
        world.create(1, PLENTY).unwrap();
        world.create_here(2, 1).unwrap();
        world.befriend(1, 2);
        world.map(1, A, 10, RW).unwrap();
        let before = world.usage(1)[0];
        let share = world.share(1, A, 10, RW, 2).unwrap();
        assert_eq!(world.usage(1)[0], before);
        world.map_shared(2, share, A).unwrap();
        assert_eq!(world.usage(1)[0], before + 2 + 6);
        finish(world, &[2], &[1]);
    });
}

#[test]
fn fill_counts_against_the_shared_limit() {
    for short in [0, 1] {
        with_ram(256, |world| {
            // 10 Pages and 3 PageTables in each.
            world.create(1, 160 + 2 * 16 - short).unwrap();
            world.create_here(2, 1).unwrap();
            world.map(1, A, 10, RW).unwrap();
            let answer = world.fill(2, A, (1, A), 10, RW);
            if short == 0 {
                assert_eq!(answer, Ok(()));
                assert_eq!(world.usage(2)[0], 192);
            } else {
                assert_eq!(answer, Err(Error::LimitReached));
            }
            finish(world, &[2], &[1]);
        });
    }
}

#[test]
fn a_new_page_for_an_ended_share_needs_room_in_the_pot() {
    with_ram(256, |world| {
        world.create(20, PLENTY).unwrap();
        // 1 has 10 Pages, and 2 borrows one.
        world.create(1, 160 + 16 + 8).unwrap();
        world.create_here(2, 1).unwrap();
        world.befriend(2, 20);
        world.map(1, A, 10, RW).unwrap();
        world.map(20, A, 1, RW).unwrap();
        let share = world.share(20, A, 1, RW, 2).unwrap();
        world.map_shared(2, share, A).unwrap();
        world.unmap(20, A, 1).unwrap();
        assert_eq!(world.own(2), 88);
        assert!(!world.write(2, A, 1));
        world.unmap(1, A, 1).unwrap();
        assert!(world.write(2, A, 1));
        assert_eq!(world.usage(1)[0], 184);
        finish(world, &[2], &[1, 20]);
    });
}

// What a copy is.

/// Makes the pot of 1 and 2 on a computer with much RAM, and ends both after the test.
fn pair(test: impl FnOnce(&mut World)) {
    with_ram(2048, |world| {
        world.create(1, PLENTY).unwrap();
        world.create_here(2, 1).unwrap();
        test(world);
        finish(world, &[2], &[1]);
    });
}

#[test]
fn a_copy_has_the_same_contents_and_access() {
    pair(|world| {
        world.create(20, PLENTY).unwrap();
        world.map(20, A, 3, RW).unwrap();
        for page in 0..3 {
            assert!(world.write(20, A + page * P, 100 + page));
        }
        // Ranges for reading, for code, and for both, and the stack.
        world.fill(1, A, (20, A), 3, R).unwrap();
        world.fill(1, A + LEVEL_1, (20, A), 3, RX).unwrap();
        world.map(1, A + LEVEL_2, 3, RW).unwrap();
        assert!(world.write(1, A + LEVEL_2 + P, 7));
        world.map(1, MAP_START, 1, RW).unwrap();
        assert!(world.write(1, MAP_START, 8));
        for page in [0, 31, 63] {
            assert!(world.write(1, stack(page), 200 + page));
        }
        let original = world.own(1);
        world.copy_all(2, 1).unwrap();
        assert_eq!(world.own(2), original);
        assert_eq!(world.own(1), original);
        for base in [A, A + LEVEL_1] {
            for page in 0..3 {
                assert_eq!(world.read(2, base + page * P), Some(100 + page));
                assert!(!world.touch(2, base + page * P, RW));
            }
            assert!(!world.touch(2, base + 3 * P, R));
        }
        assert!(!world.touch(2, A, RX));
        assert!(world.touch(2, A + LEVEL_1, RX));
        assert_eq!(world.read(2, A + LEVEL_2 + P), Some(7));
        assert!(world.touch(2, A + LEVEL_2 + 2 * P, RW));
        assert!(!world.touch(2, A + LEVEL_2, RX));
        assert_eq!(world.read(2, MAP_START), Some(8));
        for page in [0, 31, 63] {
            assert_eq!(world.read(2, stack(page)), Some(200 + page));
        }
        world.end(20);
    });
}

#[test]
fn neither_sees_what_the_other_writes_later() {
    pair(|world| {
        world.map(1, A, 2, RW).unwrap();
        assert!(world.write(1, A, 1));
        assert!(world.write(1, stack(0), 2));
        world.copy_all(2, 1).unwrap();
        for (address, value) in [(A, 1), (A + P, 0), (stack(0), 2)] {
            assert!(world.write(1, address, 10));
            assert_eq!(world.read(2, address), Some(value));
            assert!(world.write(2, address, 20));
            assert_eq!(world.read(1, address), Some(10));
        }
        world.unmap(1, A, 2).unwrap();
        assert_eq!(world.read(2, A), Some(20));
    });
}

#[test]
fn a_page_that_was_never_used_is_not_used_in_the_copy() {
    pair(|world| {
        map_long(world, 1, A, 600);
        let used = [0, 255, 256, 599];
        for page in used {
            assert!(world.write(1, A + page * P, page + 1));
        }
        // A Page that was only read was used too.
        assert_eq!(world.read(1, A + 10 * P), Some(0));
        world.copy_all(2, 1).unwrap();
        for page in 0..600 {
            let expected = used.contains(&page) || page == 10;
            let address = A + page * P;
            assert_eq!(is_there(world, 1, address), expected, "original, {page}");
            assert!(expected || !is_there(world, 2, address), "copy, {page}");
        }
        for page in used {
            assert_eq!(world.read(2, A + page * P), Some(page + 1));
        }
    });
}

#[test]
fn borrowed_ranges_are_missing_in_a_copy() {
    pair(|world| {
        world.create(20, PLENTY).unwrap();
        world.befriend(1, 20);
        world.map(20, A, 2, RW).unwrap();
        world.map(1, A + 8 * P, 1, RW).unwrap();
        let own = world.own(1);
        // One share that lasts, and one that ends and has a new Page instead.
        let lasting = world.share(20, A, 1, RW, 1).unwrap();
        let ending = world.share(20, A + P, 1, RW, 1).unwrap();
        world.map_shared(1, lasting, A).unwrap();
        world.map_shared(1, ending, A + 2 * P).unwrap();
        world.unmap(20, A + P, 1).unwrap();
        assert!(world.write(1, A + 2 * P, 5));
        world.copy_all(2, 1).unwrap();
        assert_eq!(world.own(2), own);
        for address in [A, A + 2 * P] {
            assert!(!world.touch(2, address, R));
            assert!(!world.touch(2, address, RW));
        }
        assert_eq!(world.read(2, A + 8 * P), Some(0));
        // The place is free in the copy.
        world.map(2, A, 3, RW).unwrap();
        assert_eq!(world.read(2, A + 2 * P), Some(0));
        world.end(20);
    });
}

#[test]
fn what_the_original_shares_is_copied_and_shared_with_nobody() {
    pair(|world| {
        world.create(20, PLENTY).unwrap();
        world.befriend(1, 20);
        world.map(1, A, 2, RW).unwrap();
        assert!(world.write(1, A, 3));
        let share = world.share(1, A, 2, RW, 20).unwrap();
        world.map_shared(20, share, A).unwrap();
        world.copy_all(2, 1).unwrap();
        assert_eq!(world.read(2, A), Some(3));
        assert!(world.write(2, A, 4));
        assert_eq!(world.read(20, A), Some(3));
        assert!(world.write(20, A, 5));
        assert_eq!(world.read(2, A), Some(4));
        world.unmap(2, A, 2).unwrap();
        assert_eq!(world.read(20, A), Some(5));
        world.end(20);
    });
}

#[test]
fn a_program_that_is_only_a_stack_can_be_copied_in_a_full_pot() {
    with_ram(256, |world| {
        world.create(1, 160).unwrap();
        world.create_here(2, 1).unwrap();
        assert!(world.write(1, stack(5), 9));
        let first = world.memory.first_to_copy(at(1));
        assert_eq!(first, Some(STACK_START / P));
        world.copy_all(2, 1).unwrap();
        assert_eq!(world.read(2, stack(5)), Some(9));
        finish(world, &[2], &[1]);
    });
}

#[test]
fn first_to_copy_is_the_lowest_page_of_its_own() {
    pair(|world| {
        world.create(20, PLENTY).unwrap();
        world.befriend(1, 20);
        world.map(20, A, 1, RW).unwrap();
        let share = world.share(20, A, 1, RW, 1).unwrap();
        world.map_shared(1, share, MAP_START).unwrap();
        assert_eq!(world.memory.first_to_copy(at(1)), Some(STACK_START / P));
        world.map(1, A, 1, RW).unwrap();
        assert_eq!(world.memory.first_to_copy(at(1)), Some(A / P));
        world.map(1, MAP_START + P, 1, R).unwrap();
        let first = Some(MAP_START / P + 1);
        assert_eq!(world.memory.first_to_copy(at(1)), first);
        assert_eq!(world.memory.first_to_copy(at(50)), None);
        world.end(20);
    });
}

#[test]
fn one_huge_range_is_copied_at_most_256_pages_at_a_time() {
    pair(|world| {
        map_long(world, 1, A, 2048);
        let used: Vec<u64> = (0..2048).step_by(97).collect();
        for &page in &used {
            assert!(world.write(1, A + page * P, page + 1));
        }
        // `copy` checks the 256 Pages.
        let calls = world.copy_all(2, 1).unwrap();
        assert!(calls >= 9, "{calls}");
        assert_eq!(world.own(2), world.own(1));
        for &page in &used {
            assert_eq!(world.read(2, A + page * P), Some(page + 1));
        }
    });
}

#[test]
fn many_small_ranges_count_their_page_tables_in_the_256() {
    for (apart, cost) in [(2 * P, 1), (LEVEL_1, 3), (LEVEL_2, 5), (LEVEL_3, 7)] {
        pair(|world| {
            for range in 0..128 {
                world.map(1, A + range * apart, 1, RW).unwrap();
                assert!(world.write(1, A + range * apart, range + 1));
            }
            let calls = world.copy_all(2, 1).unwrap();
            assert!(calls >= (128 * cost) / 256, "{calls}");
            assert_eq!(world.own(2), world.own(1));
            for range in 0..128 {
                assert_eq!(world.read(2, A + range * apart), Some(range + 1));
            }
        });
    }
}

#[test]
fn a_program_with_128_ranges_can_be_copied() {
    // The large range is the first one, one in the middle, or the last one.
    for large in [0, 60, 127] {
        pair(|world| {
            let base = |range: u64| {
                let after = if range > large { 2048 * P } else { 0 };
                A + range * 2 * P + after
            };
            for range in 0..128 {
                if range == large {
                    map_long(world, 1, base(range), 2048);
                } else {
                    world.map(1, base(range), 1, RW).unwrap();
                }
            }
            world.copy_all(2, 1).unwrap();
            assert_eq!(world.own(2), world.own(1));
            // It has 128 ranges, not more and not fewer.
            let answer = world.map(2, MAP_START, 1, RW);
            assert_eq!(answer, Err(Error::LimitReached));
            world.unmap(2, base(u64::from(large == 0)), 1).unwrap();
            world.map(2, MAP_START, 1, RW).unwrap();
        });
    }
}

#[test]
fn what_is_written_before_its_page_is_copied_is_in_the_copy() {
    pair(|world| {
        map_long(world, 1, A, 600);
        let start = world.memory.first_to_copy(at(1)).unwrap();
        let next = world.copy(2, 1, start).unwrap().unwrap();
        assert!(next < A / P + 600);
        assert!(world.write(1, A + 599 * P, 5));
        assert!(world.write(1, stack(0), 6));
        world.copy_from(2, 1, next).unwrap();
        assert_eq!(world.read(2, A + 599 * P), Some(5));
        assert_eq!(world.read(2, stack(0)), Some(6));
    });
}

#[test]
fn a_copy_fails_if_the_original_has_changed_its_ranges_too_much() {
    pair(|world| {
        let base = |range: u64| A + range * 8 * P;
        for range in 0..128 {
            world.map(1, base(range), 4, RW).unwrap();
        }
        let start = world.memory.first_to_copy(at(1)).unwrap();
        let next = world.copy(2, 1, start).unwrap().unwrap();
        let copied = (0..128).filter(|&range| base(range) / P + 4 <= next);
        let copied = copied.count() as u64;
        assert!(copied > 0);
        for range in 0..copied {
            world.unmap(1, base(range), 4).unwrap();
            world.map(1, base(128 + range), 4, RW).unwrap();
        }
        assert_eq!(world.copy_from(2, 1, next), Err(Error::LimitReached));
    });
}

#[test]
fn copy_fails_without_a_program() {
    pair(|world| {
        world.map(1, A, 1, RW).unwrap();
        assert_eq!(world.copy(2, 50, A / P), Err(Error::Gone));
        let answer = world.checked(|world| {
            let target = at(50);
            world.memory.copy(&mut world.fake, target, at(1), A / P)
        });
        assert_eq!(answer, Err(Error::Gone));
    });
}

#[test]
fn a_copy_that_the_pot_has_no_room_for_stays_and_can_go_on() {
    with_ram(1024, |world| {
        // The original has 600 Pages, and program 3 holds most of what the copy will need.
        world.create(1, 80 + 606 + 80 + 700).unwrap();
        world.create_here(3, 1).unwrap();
        map_long(world, 3, A, 500);
        map_long(world, 1, A, 600);
        assert!(world.write(1, A, 1));
        assert!(world.write(1, A + 599 * P, 2));
        world.create_here(2, 1).unwrap();
        let mut start = world.memory.first_to_copy(at(1)).unwrap();
        // `copy` of `World` checks that a failed request changes nothing.
        let error = loop {
            match world.copy(2, 1, start) {
                Ok(next) => start = next.expect("there is no room for all"),
                Err(error) => break error,
            }
        };
        assert_eq!(error, Error::OutOfMemory);
        assert!(world.usage(1)[0] <= world.usage(1)[1]);
        world.end(3);
        world.memory.leave_pot(at(1));
        world.check();
        world.copy_from(2, 1, start).unwrap();
        assert_eq!(world.own(2), world.own(1));
        assert_eq!(world.read(2, A), Some(1));
        assert_eq!(world.read(2, A + 599 * P), Some(2));
        finish(world, &[2], &[1]);
    });
}

#[test]
fn a_copy_fails_if_there_is_not_enough_free_ram() {
    with_ram(128, |world| {
        world.create(1, PLENTY).unwrap();
        map_long(world, 1, A, 300);
        world.create_here(2, 1).unwrap();
        let answer = world.copy_all(2, 1);
        assert_eq!(answer, Err(Error::OutOfMemory));
        finish(world, &[2], &[1]);
    });
}

// What `become` does.

#[test]
fn the_new_contents_take_the_place_of_the_old() {
    pair(|world| {
        world.create(20, PLENTY).unwrap();
        world.map(20, A, 1, RW).unwrap();
        assert!(world.write(20, A, 77));
        world.map(1, A, 4, RW).unwrap();
        world.map(1, A + LEVEL_2, 2, RW).unwrap();
        assert!(world.write(1, A, 1));
        assert!(world.write(1, stack(0), 2));
        world.fill(2, A + LEVEL_1, (20, A), 1, RX).unwrap();
        world.map(2, A, 2, RW).unwrap();
        assert!(world.write(2, A, 3));
        assert!(world.write(2, stack(0), 4));
        let (new, pot) = (world.own(2), world.usage(1)[0]);
        let old = world.own(1);
        world.strip(1);
        world.adopt(1, 2);
        assert_eq!(world.own(1), new);
        assert_eq!(world.usage(1), [pot - old, PLENTY, 0]);
        assert_eq!(world.read(1, A), Some(3));
        assert_eq!(world.read(1, A + P), Some(0));
        assert_eq!(world.read(1, stack(0)), Some(4));
        assert_eq!(world.read(1, A + LEVEL_1), Some(77));
        assert!(world.touch(1, A + LEVEL_1, RX));
        assert!(!world.touch(1, A + 2 * P, R));
        assert!(!world.touch(1, A + LEVEL_2, R));
        world.end(20);
        // The place is free again, and nothing is left to leave.
        world.create_here(2, 1).unwrap();
        assert_eq!(world.usage(1)[0], new + 80);
    });
}

#[test]
fn a_member_can_be_replaced() {
    with_ram(256, |world| {
        world.create(1, PLENTY).unwrap();
        world.create_here(2, 1).unwrap();
        world.map(1, A, 1, RW).unwrap();
        assert!(world.write(1, A, 1));
        world.map(2, A, 5, RW).unwrap();
        world.create_here(3, 2).unwrap();
        world.map(3, A, 1, RW).unwrap();
        assert!(world.write(3, A, 3));
        world.strip(2);
        world.adopt(2, 3);
        assert_eq!(world.usage(1)[0], world.own(1) + world.own(2));
        assert_eq!((world.read(1, A), world.read(2, A)), (Some(1), Some(3)));
        finish(world, &[2], &[1]);
    });
}

#[test]
fn what_others_share_stays_and_can_be_mapped_again() {
    pair(|world| {
        world.create(20, PLENTY).unwrap();
        world.befriend(1, 20);
        world.map(20, A, 200, RW).unwrap();
        assert!(world.write(20, A, 9));
        let lasting = world.share(20, A, 100, RW, 1).unwrap();
        let ended = world.share(20, A + 100 * P, 100, RW, 1).unwrap();
        world.map_shared(1, lasting, A).unwrap();
        world.map_shared(1, ended, A + LEVEL_1).unwrap();
        world.unmap(20, A + 100 * P, 1).unwrap();
        assert!(world.write(1, A + LEVEL_1, 5));
        world.strip(1);
        world.adopt(1, 2);
        // Nothing of either range is left, also not the new Page.
        assert_eq!(world.usage(1)[0], 80);
        assert!(!world.touch(1, A, R));
        assert!(!world.touch(1, A + LEVEL_1, RW));
        let answer = world.map_shared(1, lasting, A);
        assert_eq!(answer, Ok([A, 100, RW.bits()]));
        assert_eq!(world.read(1, A), Some(9));
        assert_eq!(world.usage(1)[0], 80 + 2 + 6);
        world.end(20);
    });
}

#[test]
fn what_the_old_one_has_given_still_counts() {
    pair(|world| {
        world.create_for(Some(1), 20, 300).unwrap();
        world.create_for(Some(1), 21, 100).unwrap();
        world.end(21);
        world.memory.count_less(at(1), 20);
        world.map(1, A, 10, RW).unwrap();
        world.map(2, A, 3, RW).unwrap();
        let new = world.own(2);
        world.strip(1);
        world.adopt(1, 2);
        assert_eq!(world.own(1), new + 380);
        assert_eq!(world.usage(1), [new + 380, PLENTY, 380]);
        world.end(20);
        world.memory.count_less(at(1), 380);
        world.check();
        assert_eq!(world.usage(1), [new, PLENTY, 0]);
    });
}

#[test]
fn what_the_old_one_shares_ends() {
    pair(|world| {
        world.create(20, PLENTY).unwrap();
        world.befriend(1, 20);
        world.map(1, A, 2, RW).unwrap();
        assert!(world.write(1, A, 1));
        let mapped = world.share(1, A, 1, RW, 20).unwrap();
        let waiting = world.share(1, A + P, 1, RW, 20).unwrap();
        world.map_shared(20, mapped, A).unwrap();
        world.map(2, A, 2, RW).unwrap();
        assert!(world.write(2, A, 2));
        world.strip(1);
        world.adopt(1, 2);
        assert_eq!(world.map_shared(20, waiting, 0), Err(Error::NotFound));
        assert_eq!(world.read(1, A), Some(2));
        assert!(world.write(20, A, 3));
        assert_eq!(world.read(20, A), Some(3));
        assert_eq!(world.read(1, A), Some(2));
        world.end(20);
    });
}

#[test]
fn a_large_old_memory_is_freed_in_steps_and_counts_until_it_is_gone() {
    with_ram(2048, |world| {
        world.create(1, PLENTY).unwrap();
        world.create_here(2, 1).unwrap();
        world.create(20, PLENTY).unwrap();
        world.befriend(1, 20);
        map_long(world, 1, A, 2048);
        for range in 0..100 {
            world.map(1, A + LEVEL_2 + range * LEVEL_1, 1, RW).unwrap();
        }
        world.map(2, A, 1, RW).unwrap();
        world.map(20, A, 1, RW).unwrap();
        let share = world.share(20, A, 1, RW, 1).unwrap();
        world.map_shared(1, share, A + LEVEL_3).unwrap();
        let frames = world.memory.object_frames(at(1)).unwrap();
        world.fake.clear(frames.thread);
        world.fake.clear(frames.objects);
        let mut last = world.own(1);
        let mut steps = 0;
        while !world.memory.strip(&mut world.fake, at(1)) {
            world.check();
            let used = world.own(1);
            assert!(used <= last);
            assert!(last - used <= 256, "{} Pages in one step", last - used);
            assert_eq!(world.usage(2)[0], used + world.own(2));
            last = used;
            steps += 1;
            // Others go on between the steps.
            world.map(20, A + P * steps, 1, RW).unwrap();
        }
        world.check();
        assert!(steps >= 8, "{steps}");
        world.adopt(1, 2);
        assert_eq!(world.usage(1)[0], world.own(1));
        assert!(!world.touch(1, A + LEVEL_3, R));
        finish(world, &[], &[1, 20]);
    });
}

#[test]
fn become_never_fails_for_lack_of_memory() {
    with_ram(128, |world| {
        world.create(1, 190).unwrap();
        world.create_here(2, 1).unwrap();
        world.create(20, PLENTY).unwrap();
        world.map(2, A, 10, RW).unwrap();
        world.map(1, A, 8, RW).unwrap();
        // Neither the pot nor the RAM has room.
        assert_eq!(world.map(1, 0, 1, RW), Err(Error::LimitReached));
        for pages in [16, 1] {
            while world.map(20, 0, pages, RW).is_ok() {}
        }
        world.strip(1);
        world.adopt(1, 2);
        assert_eq!(world.usage(1), [96, 190, 0]);
        finish(world, &[], &[1, 20]);
    });
}
