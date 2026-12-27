//! What the answers come from.

use std::collections::BTreeSet;

use crate::paper::{COUNT, Generator, Page, Paper, Script, good, numbers};

/// Compares the server with the page for so many requests.
fn compare(paper: &Paper, requests: usize) {
    let mut page = Page::start(paper.twin()).unwrap();
    let mut server = paper.start().unwrap();
    for request in 0..requests {
        assert_eq!(server.draw(), page.draw(), "request {request}");
    }
}

/// A processor whose generator delivers this after the check.
fn after_check(script: Script) -> [Paper; 2] {
    let script = [numbers(COUNT, 100), script].concat();
    let there = || Generator::new(script.clone());
    // With both instructions, and with the second one only.
    [
        Paper::new(there(), Generator::missing()),
        Paper::new(Generator::missing(), there()),
    ]
}

/// The steps 4, 1 and 2 of the page, byte for byte.
#[test]
fn as_the_page_says() {
    for paper in after_check(Vec::new()) {
        compare(&paper, 50);
    }
}

/// "If the processor has none at the moment, or one that is 0, has all bits set or equals the one
/// before, 0 goes in instead. The others still count."
#[test]
fn a_missing_number_costs_only_itself() {
    let last = good(100 + COUNT as u64 - 1);
    for bad in [None, Some(0), Some(u64::MAX)] {
        for at in 0..8 {
            let mut script = numbers(8, 500);
            script[at] = bad;
            for paper in after_check(script) {
                compare(&paper, 4);
            }
        }
    }
    // "equals the one before", which can be the last one of the check or of the last request.
    for at in 0..8 {
        let mut script = numbers(8, 500);
        script[at] = if at == 0 { Some(last) } else { script[at - 1] };
        for paper in after_check(script) {
            compare(&paper, 4);
        }
    }
    // One that came earlier, but not directly before, is no reason.
    let mut script = numbers(8, 500);
    script[5] = script[1];
    for paper in after_check(script) {
        compare(&paper, 4);
    }
}

/// The same number again and again counts once.
#[test]
fn a_generator_that_gets_stuck_later() {
    for paper in after_check(vec![Some(77); 40]) {
        compare(&paper, 10);
    }
}

/// "Each of the four numbers is asked for once", also if there is none. So nobody waits.
#[test]
fn four_questions_for_each_request() {
    let mut script = numbers(COUNT, 100);
    script.extend(vec![None; 400]);
    let paper = Paper::new(Generator::new(script), Generator::missing());
    let mut server = paper.start().unwrap();
    for request in 1..=100 {
        server.draw();
        assert_eq!(paper.asked().0, COUNT + 4 * request);
    }
}

/// "Even if all four are missing, the state is still secret, so the answers stay good." They must
/// still differ from each other, also if the counter stands still.
#[test]
fn no_answer_comes_twice() {
    for (script, step) in [
        (Vec::new(), 1),
        (vec![None; 40_000], 1),
        (vec![None; 40_000], 0),
        (vec![Some(0); 40_000], 0),
    ] {
        for paper in after_check(script.clone()) {
            paper.0.borrow_mut().step = step;
            let mut server = paper.start().unwrap();
            let mut words = BTreeSet::new();
            for _ in 0..10_000 {
                words.extend(server.draw());
            }
            assert_eq!(words.len(), 40_000);
        }
    }
}

/// Everything that goes in changes what comes out: each of the 64 numbers and the counter for the
/// first answer, and each of the four and the counter for the second one. But no fresh number
/// changes the answer that was already due.
#[test]
fn everything_counts() {
    let first = |paper: &Paper| paper.start().unwrap().draw();
    let second = |paper: &Paper| {
        let mut server = paper.start().unwrap();
        server.draw();
        server.draw()
    };
    let paper = |script: &Script, counter| {
        let paper = Paper::new(Generator::new(script.clone()), Generator::missing());
        paper.0.borrow_mut().counter = counter;
        paper
    };
    let plain = numbers(COUNT + 4, 100);
    for at in 0..COUNT + 4 {
        for bit in [0, 31, 63] {
            let mut script = plain.clone();
            script[at] = script[at].map(|number| number ^ (1 << bit));
            let is_other = first(&paper(&plain, 5)) != first(&paper(&script, 5));
            assert_eq!(is_other, at < COUNT, "{at}, {bit}");
            let is_other = second(&paper(&plain, 5)) != second(&paper(&script, 5));
            assert!(is_other, "{at}, {bit}");
        }
    }
    let answers = [paper(&plain, 5), paper(&plain, 6)];
    assert_ne!(first(&answers[0]), first(&answers[1]));
}

/// Any generator with any trouble: the server says the same as the page, or neither of them
/// starts.
#[test]
fn any_generator() {
    let mut started = 0;
    for seed in 0..3_000_u64 {
        let mut dice = seed << 32;
        let mut roll = |sides: u64| {
            dice += 1;
            good(dice) % sides
        };
        // Some processors have trouble all the time, and some never.
        let trouble = [1, 10, 100, 1_000][usize::try_from(roll(4)).unwrap()];
        let script = |roll: &mut dyn FnMut(u64) -> u64| {
            let mut script: Script = Vec::new();
            for at in 0..100 {
                let before = script.last().copied().flatten();
                script.push(match roll(trouble * 6) {
                    0 => Some(0),
                    1 => Some(u64::MAX),
                    2 => before,
                    3 => Some(good(seed * 1_000 + roll(100))),
                    4 | 5 => None,
                    _ => Some(good(seed * 1_000 + at)),
                });
            }
            script
        };
        let (first, second) = (script(&mut roll), script(&mut roll));
        let mut seed = Generator::new(first);
        seed.exists = roll(4) > 0;
        let mut rand = Generator::new(second);
        rand.exists = roll(4) > 0;
        let paper = Paper::new(seed, rand);
        let page = Page::start(paper.twin());
        let server = paper.start();
        assert_eq!(page.is_some(), server.is_some());
        let (Some(mut page), Some(mut server)) = (page, server) else {
            continue;
        };
        started += 1;
        for _ in 0..12 {
            assert_eq!(server.draw(), page.draw());
        }
    }
    // The test means nothing if nearly all or nearly none start.
    assert!((300..2_800).contains(&started), "{started}");
}
