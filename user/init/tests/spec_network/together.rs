//! Unix programs, the memory of `files` and `random` in any mixture, compared with a small model of
//! what the pages say.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use runtime::start::PANICKED;

use crate::computer::{Act, CRASHES, FILES, HANGS, Setup, Started, USELESS, WORKS, exits};
use crate::room::check_room;
use crate::settings::{memory, time};
use crate::unix::{ALWAYS, OWN};

/// What the pages say about a computer.
#[derive(Debug, PartialEq, Eq)]
struct Model {
    /// The time of each shell, in thousandths.
    shell_time: u64,
    /// The memory of `files` and of each shell. The page is not clear about it if the archive has
    /// `usr/`, but not `random`.
    memory: Option<(u64, u64)>,
    /// Who of the network runs, if nobody ends.
    network: Vec<&'static str>,
}

fn model(setup: &Setup) -> Model {
    let lacks = |name: &str| setup.missing.contains(&name);
    let has_card =
        !setup.cards.is_empty() && !setup.says_no && !FILES.iter().any(|name| lacks(name));
    let runs_random = has_card || setup.has_unix() && !lacks("random");
    let has_usb = !setup.controllers.is_empty();
    // Numbers of the table, for four shells.
    let unused = if has_usb { 0 } else { 20 + 12 };
    let of_network = match (has_card, runs_random) {
        (true, _) => 0,
        // 30 of 32, so 7 and not 8.
        (false, true) => 20 + 10,
        (false, false) => 20 + 10 + 2,
    };
    let set_aside = ALWAYS
        + if has_usb { 2_800 + 1_200 } else { 0 }
        + if has_card { 2_700 + 400 } else { 0 }
        + if runs_random { 500 } else { 0 };
    let left = setup.pages - OWN - set_aside;
    let is_clear = !(setup.has_unix() && lacks("random"));
    let network = if has_card {
        FILES.to_vec()
    } else if runs_random {
        vec!["random"]
    } else {
        Vec::new()
    };
    Model {
        shell_time: 109 + unused / 4 + of_network / 4,
        memory: is_clear.then_some((left * 2 / 6, left / 6)),
        network,
    }
}

/// Compares a computer with the model.
fn compare(started: &Started, model: &Model) -> Result<(), TestCaseError> {
    let report = started.report();
    for number in 1..=4 {
        let shell = format!("shell/{number}");
        prop_assert_eq!(time(started, &shell), model.shell_time, "{}", report);
        if let Some((_, pages)) = model.memory {
            prop_assert_eq!(memory(started, &shell), pages, "{}", report);
        }
    }
    if let Some((pages, _)) = model.memory {
        prop_assert_eq!(memory(started, "files"), pages, "{}", report);
    }
    for name in FILES {
        // Whoever is not wanted never runs. The rules say who else can be missing, and why.
        let may_run = model.network.contains(&name);
        prop_assert!(may_run || !started.runs(name), "{}\n{}", name, report);
    }
    Ok(())
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        6 => Just(WORKS),
        1 => Just(HANGS),
        1 => Just(CRASHES),
        1 => Just(exits(0)),
        2 => Just(exits(USELESS)),
        1 => (0..3_000_u64).prop_map(|after| exits(USELESS).late(after)),
        1 => (0..3_000_u64).prop_map(|after| WORKS.late(after)),
    ]
}

/// Names that never are folders and files at once: folders have capital letters.
fn name() -> impl Strategy<Value = String> {
    let folders = vec(select(vec!["A", "B", "A-", "A.b", "Lib"]), 0..4);
    let last = select(vec!["a", "b", "a-", "a.b", "awk", "z"]);
    let top = select(vec!["usr", "usr", "usr", "bin", "usrs"]);
    (top, folders, last).prop_map(|(top, folders, last)| {
        let parts = [top].into_iter().chain(folders).chain([last]);
        parts.collect::<Vec<_>>().join("/")
    })
}

/// A file with so many bytes, or a link.
fn entries() -> impl Strategy<Value = Vec<(String, Result<usize, &'static str>)>> {
    let size = prop_oneof![
        3 => 0..9_000_usize,
        1 => select(vec![0, 1, 4_095, 4_096, 4_097]),
    ];
    let target = select(vec!["a", "../b", "/usr/A/awk", "none", "../../..", "z"]);
    let entry = prop_oneof![3 => size.prop_map(Ok), 1 => target.prop_map(Err)];
    prop_oneof![1 => Just(Vec::new()), 4 => vec((name(), entry), 1..25)]
}

fn setup() -> impl Strategy<Value = Setup> {
    let missing = prop_oneof![
        4 => Just(None),
        1 => select(FILES.to_vec()).prop_map(Some),
    ];
    let parts = (
        entries(),
        any::<bool>(),
        prop::bool::weighted(0.2),
        missing,
        0..=1_usize,
        prop::bool::weighted(0.7),
        vec(act(), 1..4),
        // From the least with which everybody fits. A shell always gets 200 Pages, which no page says,
        // so the model begins where its share is as much. Around 34,000 it gets tight for `/usr`.
        prop_oneof![26_200..34_000_u64, 34_000..60_000_u64],
    );
    parts.prop_map(
        |(entries, has_card, says_no, missing, usb, has_disk, random, pages)| {
            let mut setup = if has_card {
                Setup::good()
            } else {
                Setup::without_card()
            };
            for (name, entry) in entries {
                setup = match entry {
                    Ok(size) => setup.file(&name, size),
                    Err(target) => setup.link(&name, target),
                };
            }
            if says_no {
                setup = setup.conf("network = no");
                setup.says_no = true;
            }
            setup.missing = missing.into_iter().collect();
            setup.disk = setup.disk.filter(|_| has_disk);
            setup.pages = pages;
            setup.usb(usb).random(&random)
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 400,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Several programs end, a minute apart. After each of them, the computer is as the model says.
    #[test]
    fn everything_is_as_the_pages_say(
        setup in setup(),
        ends in vec(
            select(vec![
                "files", "files", "random", "random", "pci", "disk", "pipes", "log", "shell/2",
                "terminal/3", "net", "keyboard",
            ]),
            0..5,
        ),
    ) {
        let model = model(&setup);
        let mut started = setup.start();
        started.wait(4_000);
        compare(&started, &model)?;
        let has_usr = check_room(&started);
        for who in ends {
            started.pass(60_000);
            // It can have ended for good, or a moment ago.
            if !started.runs(who) {
                continue;
            }
            started.end_now(&[(who, PANICKED)]);
            compare(&started, &model)?;
            prop_assert_eq!(check_room(&started), has_usr);
        }
    }
}
