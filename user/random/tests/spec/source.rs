//! Which generator is used, and which one is refused.

use random::Instruction;

use crate::paper::{COUNT, Generator, Page, Paper, Script, TRIES, good, numbers};

/// Which generator the server uses. `None` if it does not start.
fn uses(seed: Generator, rand: Generator) -> Option<Instruction> {
    let paper = Paper::new(seed, rand);
    let page = Page::start(paper.twin()).is_some();
    let server = paper.start();
    assert_eq!(server.is_some(), page, "the page says something else");
    server.map(|server| server.instruction())
}

/// Good numbers, apart from one place.
fn with(at: usize, number: Option<u64>) -> Script {
    let mut script = numbers(COUNT, 7);
    script[at] = number;
    script
}

const SEED: Option<Instruction> = Some(Instruction::RdSeed);
const RAND: Option<Instruction> = Some(Instruction::RdRand);

/// "It tries `RDSEED` first, and `RDRAND` if there is no `RDSEED`".
#[test]
fn the_first_one_that_exists() {
    let there = || Generator::new(Vec::new());
    assert_eq!(uses(there(), there()), SEED);
    assert_eq!(uses(there(), Generator::missing()), SEED);
    assert_eq!(uses(Generator::missing(), there()), RAND);
    assert_eq!(uses(Generator::missing(), Generator::missing()), None);
}

/// The second one is not touched if the first one is good.
#[test]
fn a_good_seed_is_enough() {
    let paper = Paper::new(Generator::new(Vec::new()), Generator::new(Vec::new()));
    let mut server = paper.start().unwrap();
    assert_eq!(paper.asked(), (COUNT, 0));
    server.draw();
    assert_eq!(paper.asked(), (COUNT + 4, 0));
}

/// Everything that makes a source bad, at the first, a middle and the last of the 64 numbers.
/// "or if that is not good": then `RDRAND` counts, with 64 numbers of its own. And without a
/// good one, "`random` […] ends", although the counter goes on.
#[test]
fn a_bad_number_at_every_place() {
    for at in 0..COUNT {
        let other = if at == 0 { COUNT - 1 } else { 0 };
        let next = if at + 1 == COUNT { at - 1 } else { at + 1 };
        let same = numbers(COUNT, 7);
        for number in [0, u64::MAX, same[other].unwrap(), same[next].unwrap()] {
            let bad = || Generator::new(with(at, Some(number)));
            let there = Generator::new(Vec::new());
            assert_eq!(uses(bad(), there), RAND, "{at}, {number:x}");
            assert_eq!(uses(bad(), Generator::missing()), None, "{at}, {number:x}");
            assert_eq!(uses(Generator::missing(), bad()), None, "{at}, {number:x}");
            assert_eq!(uses(bad(), bad()), None, "{at}, {number:x}");
        }
    }
}

/// Numbers that are nearly bad are good: only these two are forbidden.
#[test]
fn strange_numbers_are_allowed() {
    for number in [
        1,
        u64::MAX - 1,
        1 << 63,
        u64::from(u32::MAX),
        u64::MAX << 32,
    ] {
        let script = Generator::new(with(20, Some(number)));
        assert_eq!(uses(script, Generator::missing()), SEED, "{number:x}");
    }
}

/// "some of AMD have returned the same number again and again after sleeping".
#[test]
fn a_generator_that_is_stuck() {
    for number in [0, u64::MAX, 42] {
        let stuck = || Generator::new(vec![Some(number); 200_000]);
        assert_eq!(uses(stuck(), stuck()), None);
        assert_eq!(uses(stuck(), Generator::new(Vec::new())), RAND);
    }
}

/// "The processor can say that it has none at the moment. Then `random` tries again, up to 1,000
/// times for each number."
#[test]
fn a_thousand_tries_for_each_number() {
    for at in [0, 1, 40, COUNT - 1] {
        for (pauses, is_good) in [(1, true), (TRIES - 1, true), (TRIES, false)] {
            let mut script = numbers(COUNT, 3);
            script.splice(at..at, vec![None; pauses]);
            let found = uses(Generator::new(script.clone()), Generator::missing());
            assert_eq!(found.is_some(), is_good, "{at}, {pauses}");
            let found = uses(Generator::missing(), Generator::new(script.clone()));
            assert_eq!(found.is_some(), is_good, "{at}, {pauses}");
            let found = uses(Generator::new(script), Generator::new(Vec::new()));
            assert_eq!(found, if is_good { SEED } else { RAND }, "{at}, {pauses}");
        }
    }
    // The tries of one number do not count for the next one.
    let slow = numbers(COUNT, 3).into_iter();
    let slow = slow.flat_map(|number| [vec![None; TRIES - 1], vec![number]].concat());
    assert_eq!(
        uses(Generator::new(slow.collect()), Generator::missing()),
        SEED
    );
}

/// A generator that never has a number does not hold up anybody for ever.
#[test]
fn a_dry_generator() {
    let dry = || Generator {
        is_dry: true,
        ..Generator::new(Vec::new())
    };
    let paper = Paper::new(dry(), dry());
    assert!(paper.start().is_none());
    assert_eq!(paper.asked(), (TRIES, TRIES));
    let short = Generator {
        is_dry: true,
        ..Generator::new(numbers(COUNT - 1, 9))
    };
    assert_eq!(uses(short, Generator::missing()), None);
}

/// Numbers of a bad `RDSEED` do not count for `RDRAND`: the same ones may come there.
#[test]
fn the_two_are_checked_apart() {
    let same = numbers(COUNT, 5);
    let mut bad = same.clone();
    bad[COUNT - 1] = Some(0);
    assert_eq!(uses(Generator::new(bad), Generator::new(same)), RAND);
}

/// "The counter never counts as a source of its own": it changes no decision.
#[test]
fn the_counter_is_no_source() {
    for (counter, step) in [(0, 0), (u64::MAX, 1), (good(1), good(2))] {
        for (seed, is_good) in [(Vec::new(), true), (with(5, Some(0)), false)] {
            let paper = Paper::new(Generator::new(seed), Generator::missing());
            (paper.0.borrow_mut().counter, paper.0.borrow_mut().step) = (counter, step);
            assert_eq!(paper.start().is_some(), is_good);
        }
    }
}
