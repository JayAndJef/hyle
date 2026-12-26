//! Tests of these tests: the rules notice a mistake, and the random computers are not boring.

use std::collections::BTreeMap;

use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::TestRunner;
use protocol::ProgramNumber;

use crate::computer::{Controller, Disk, SERVES, Setup};
use crate::history::{History, What};
use crate::model::{Home, expected};
use crate::random::calm;
use crate::rules::{LOOKING, problems};

/// Where a program with this name begins in the list, and its number.
fn begin(history: &History, name: &str) -> (usize, ProgramNumber) {
    let mut list = history.list.iter().enumerate();
    let found = list.find_map(|(index, (_, what))| match what {
        What::Begins(program, _) if history.name(*program) == name => Some((index, *program)),
        _ => None,
    });
    found.unwrap()
}

/// Changes the words of a program.
fn words(history: &mut History, name: &str, change: impl Fn(&mut Vec<String>)) {
    let (index, _) = begin(history, name);
    if let (_, What::Begins(_, words)) = &mut history.list[index] {
        change(words);
    }
}

fn replace(words: &mut [String], old: &str, new: &str) {
    for word in words.iter_mut().filter(|word| *word == old) {
        *word = new.to_owned();
    }
}

/// Takes a list that is right, makes one mistake, and expects this problem.
#[test]
fn the_rules_notice_mistakes() {
    type Change = fn(&mut History);
    let changes: [(&str, Change); 12] = [
        ("`stick-disk` has", |history| {
            words(history, "stick-disk", |words| {
                replace(words, "drivers=2", "drivers=1");
            });
        }),
        ("`stick-disk` has", |history| {
            words(history, "stick-disk", |words| {
                words.push("look=yes".to_owned())
            });
        }),
        ("a driver without `disks=yes`", |history| {
            words(history, "usb/2", |words| {
                replace(words, "disks=yes", "disks=no");
            });
        }),
        ("no line about the search", |history| {
            history
                .list
                .retain(|(_, what)| !matches!(what, What::Log(text) if text.contains(LOOKING)));
        }),
        ("starts a second time", |history| {
            let (_, program) = begin(history, "stick-disk");
            let again = history.list[begin(history, "stick-disk").0].clone();
            let end = history.list.len();
            let now = history.list[end - 1].0;
            history.list.push((now, What::Ends(program, 101)));
            history.list.push(again);
        }),
        ("starts too late", |history| {
            let (index, _) = begin(history, "usb/1");
            let driver = history.list.remove(index);
            let (index, _) = begin(history, "stick-disk");
            history.list.insert(index, driver);
        }),
        ("before `stick`", |history| {
            let (index, _) = begin(history, "stick");
            let stick = history.list.remove(index);
            history.list.push(stick);
        }),
        ("before `usb-disks` is there", |history| {
            let is_offer =
                |what: &What| matches!(what, What::Offers(_, name) if name == "usb-disks");
            let index = history.list.iter().position(|(_, what)| is_offer(what));
            let offer = history.list.remove(index.unwrap());
            history.list.push(offer);
        }),
        ("a disk that is not there", |history| {
            history
                .list
                .retain(|(_, what)| !matches!(what, What::Offers(_, name) if name == "disk"));
        }),
        ("before the drivers for USB", |history| {
            let (index, _) = begin(history, "usb/2");
            history.list.remove(index);
        }),
        ("does not wait for `stick-disk`", |history| {
            words(history, "files", |words| {
                replace(words, "disk=yes", "disk=no")
            });
        }),
        ("that `files` uses", |history| {
            let (_, program) = begin(history, "stick-disk");
            history.list.push((60_000, What::Stops(program)));
        }),
    ];
    let setup = Setup::new(&[Controller::home(), Controller::empty()]);
    let started = setup.clone().start();
    let history = started.history();
    assert_eq!(problems(&setup, &history), [""; 0]);
    for (wanted, change) in changes {
        let mut history = history.clone();
        change(&mut history);
        let found = problems(&setup, &history);
        assert!(
            found.iter().any(|problem| problem.contains(wanted)),
            "{wanted}: {found:?}"
        );
    }

    // The same list on computers in which nobody may look for a stick.
    let mut unknown = setup.clone();
    unknown.boot_disk = [0, 0];
    for setup in [
        unknown,
        setup.clone().disks(&[Disk::virtio()]),
        setup.clone().interrupts(0),
    ] {
        let found = problems(&setup, &history);
        let wanted = "without a reason";
        assert!(found.iter().any(|problem| problem.contains(wanted)));
    }
    let disk = setup.disks(&[Disk::right().look(SERVES)]);
    let found = problems(&disk, &history);
    assert!(found.iter().any(|problem| problem.contains("can fit")));
}

/// Of the computers in `random.rs`, many must lead to each result.
#[test]
fn the_random_computers_differ() {
    let mut runner = TestRunner::deterministic();
    let strategy = calm();
    let mut counts = BTreeMap::new();
    for _ in 0..2_000 {
        let setup = strategy.new_tree(&mut runner).unwrap().current();
        let model = expected(&setup);
        let home = match model.home {
            Home::Ram => "ram",
            Home::Disk(_) => "disk",
            Home::Stick => "stick",
        };
        let key = if model.is_close {
            ("close", model.searches)
        } else {
            (home, model.searches)
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    for key in [
        ("ram", false),
        ("ram", true),
        ("disk", false),
        ("stick", true),
    ] {
        let count = counts.get(&key).copied().unwrap_or(0);
        assert!(count >= 100, "{key:?}: {counts:?}");
    }
    let close = counts.get(&("close", true)).copied().unwrap_or(0);
    assert!(close <= 100, "{counts:?}");
}
