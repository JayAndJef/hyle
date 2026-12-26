//! Any computer with up to ten disks, any trouble at any moment, and a model that says which
//! disk is right. The rules of `rules.rs` count in each of these computers too.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use runtime::start::PANICKED;

use crate::computer::{
    Act, BOOT_DISK, CRASHES, Conf, Disk, Fault, FilesAct, HANGS, SERVES, Setup, exits,
};
use crate::rules::{Tries, tries};

/// What the spec says about these disks, if nobody ends but the drivers themselves.
///
/// This is written a second time on purpose: `rules.rs` looks at what `init` has done, and this
/// looks only at the disks.
fn right_disk(setup: &Setup) -> Option<usize> {
    let serves = |number: &usize| {
        let act = setup.disks[number - 1].serve[0];
        act.serves && act.ends.is_none() && act.after < 30_000
    };
    let nvme: Vec<_> = (1..)
        .zip(&setup.disks)
        .filter(|(_, disk)| !disk.is_virtio)
        .collect();
    let chosen = match tries(setup) {
        Tries::Nothing => None,
        Tries::Virtio(number) => Some(number),
        Tries::Nvme(_) if nvme.len() == 1 => Some(nvme[0].0),
        Tries::Nvme(_) => {
            let code = |disk: &Disk| {
                let act = disk.look[0];
                act.ends
                    .map(|(_, code)| code)
                    .filter(|_| act.after < 30_000)
            };
            let fits = nvme.iter().filter(|(_, disk)| code(disk) == Some(0));
            let fits: Vec<_> = fits.map(|(number, _)| *number).collect();
            let others = nvme
                .iter()
                .filter(|(_, disk)| code(disk) == Some(2))
                .count();
            (fits.len() == 1 && others + 1 == nvme.len()).then(|| fits[0])
        }
    };
    chosen.filter(serves)
}

fn any_end() -> impl Strategy<Value = Act> {
    let after = select(vec![0, 0, 700, 12_000, 29_000]);
    let end = select(vec![exits(1), exits(3), CRASHES, HANGS]);
    (end, after).prop_map(|(end, after)| end.late(after))
}

fn reset(is_virtio: bool) -> impl Strategy<Value = Vec<Act>> {
    let act = prop_oneof![3 => Just(exits(0)), 1 => Just(exits(0).late(4_000)), 2 => any_end()];
    // On paper, `init` cannot wait for the reset of a virtio disk.
    let act = act.prop_map(move |act| match act {
        HANGS if is_virtio => exits(1),
        act if is_virtio => act.late(0),
        act => act,
    });
    let act = act.prop_map(move |act| {
        if is_virtio && act.ends.is_none() {
            exits(1)
        } else {
            act
        }
    });
    vec(act, 1..4)
}

fn nvme() -> impl Strategy<Value = Disk> {
    let look = prop_oneof![
        8 => Just(exits(2)),
        1 => Just(exits(2).late(9_000)),
        2 => Just(exits(0)),
        1 => any_end(),
    ];
    let serve = prop_oneof![
        5 => Just(SERVES),
        2 => Just(SERVES.late(8_000)),
        1 => Just(exits(2)),
        1 => any_end(),
    ];
    (look, serve, reset(false)).prop_map(|(look, serve, reset)| {
        // The code of the look and the driver agree, as the same program gives both.
        let serve = if look.ends == Some((0, 2)) {
            exits(2)
        } else {
            serve
        };
        Disk::right().look(look).serve(serve).resets(&reset)
    })
}

/// Up to ten disks. Often exactly one is right, because the rest would soon be boring.
fn disks() -> impl Strategy<Value = Vec<Disk>> {
    let virtio = || reset(true).prop_map(|reset| Disk::virtio().resets(&reset));
    let any = vec(prop_oneof![12 => nvme(),1 => virtio()], 0..5);
    let good = (0..10_usize, 0..10_usize, reset(false), vec(nvme(), 0..2));
    let good = good.prop_map(|(others, at, reset, last)| {
        let mut disks = vec![Disk::other(); others];
        let right = Disk::right().serve(SERVES.late(100)).resets(&reset);
        disks.insert(at.min(others), right);
        disks.extend(last);
        disks.truncate(10);
        disks
    });
    prop_oneof![3 => any, 4 => good,1 => virtio().prop_map(|disk| vec![disk])]
}

fn faults() -> impl Strategy<Value = Vec<Fault>> {
    let who = select(vec![
        "pci", "pci", "pci", "log", "clock", "files", "driver", "screen",
    ]);
    let moment = prop_oneof![5 => 0..150_usize, 1 => 0..6_000_usize];
    let fault = (moment, who).prop_map(|(moment, who)| Fault {
        moment,
        who,
        code: PANICKED,
    });
    vec(fault, 0..4)
}

fn conf() -> impl Strategy<Value = Conf> {
    prop_oneof![
        8 => Just(Conf::Missing),
        4 => Just(Conf::partition()),
        1 => Just(Conf::Mistake("disk.partition = 1b4e28ba\n".to_owned())),
        1 => Just(Conf::Unreadable(vec![0xff, b'\n'])),
    ]
}

fn setup() -> impl Strategy<Value = Setup> {
    let files = select(vec![
        FilesAct::Works,
        FilesAct::Works,
        FilesAct::Works,
        FilesAct::Crashes,
        FilesAct::CrashesAt(2),
        FilesAct::Hangs,
        FilesAct::DriverEnds(PANICKED),
    ]);
    let boot_disk = prop_oneof![9 => Just(BOOT_DISK), 1 => Just([0, 0])];
    let parts = (
        disks(),
        boot_disk,
        conf(),
        any::<bool>(),
        vec(files, 0..3),
        faults(),
    );
    parts.prop_map(|(disks, boot_disk, conf, is_limited, files, faults)| {
        let setup = Setup::new(&disks)
            .conf(conf)
            .limited(is_limited)
            .files(&files);
        Setup {
            boot_disk,
            faults,
            ..setup
        }
    })
}

/// Who ends together a minute later, and who else some moments after that.
type Round = (Vec<(&'static str, u64)>, Option<(usize, &'static str)>);

fn round() -> impl Strategy<Value = Round> {
    let ends = select(vec![
        ("driver", PANICKED),
        ("driver", PANICKED),
        ("driver", 0),
        ("driver", 2),
        ("pci", PANICKED),
        ("files", PANICKED),
        ("log", PANICKED),
        ("shell/1", PANICKED),
    ]);
    let later = select(vec!["pci", "driver", "files", "clock"]);
    let later = proptest::option::weighted(0.3, (0..40_usize, later));
    (vec(ends, 1..3), later)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// "**A disk that is not Hyle's must not hold up the start.**" "`init` never changes to
    /// another one." `rules::check` runs after the start and after each round.
    #[test]
    fn whatever_happens_only_the_right_disk_is_used(
        setup in setup(),
        rounds in vec(round(), 0..5),
    ) {
        let right = right_disk(&setup);
        let is_virtio = matches!(tries(&setup), Tries::Virtio(_));
        let count = |who| setup.faults.iter().filter(|fault| fault.who == who).count();
        // Every end of the driver before its offer is one of the table.
        let is_driver_calm = count("driver") == 0;
        let bad = [FilesAct::Crashes, FilesAct::CrashesAt(2), FilesAct::Hangs];
        let crashes = setup.files.iter().filter(|act| bad.contains(act)).count();
        // "If `files` crashes twice before `init` has filled `/bin`", it does without the disk.
        let is_files_calm = crashes + count("files") < 2;

        let mut started = setup.start();
        let mut used = started.used();
        prop_assert!(used == right || used.is_none(), "{}", started.report());
        if is_driver_calm && is_files_calm {
            prop_assert_eq!(used, right, "{}", started.report());
        }
        started.forget_plans();
        // What the rules of the page say after the start, as long as only one thing happens.
        let mut is_sure = true;
        for (ends, later) in rounds {
            started.pass(60_000);
            let now = started.computer.notes.borrow().moments;
            if let Some((distance, who)) = later {
                started.add_fault(now + distance, who, PANICKED);
            }
let has = |who, code: Option<u64>| {
                let mut ends = ends.iter().filter(|(name, _)| *name == who);
                ends.any(|(_, other)| code.is_none_or(|code| code == *other))
            };
            let had_driver = started.driver().is_some();
            let changes = !is_virtio && has("driver", Some(2));
            let (has_files, has_pci) = (has("files", None), has("pci", None));
            for (who, code) in &ends {
                started.computer.end_name(who, *code);
            }
            started.go_on();
            let new = started.used();
            prop_assert!(new == used || new.is_none(), "{}", started.report());
            // Two things together can count in any order.
            is_sure &= later.is_none() && !(changes && (has_pci || ends.len() > 1));
            if is_sure && used.is_some() {
                let has_driver = had_driver && !changes;
                prop_assert_eq!(started.driver().is_some(), has_driver, "{}", started.report());
                let expected = used.filter(|_| has_driver || !has_files);
                prop_assert_eq!(new, expected, "{}", started.report());
            }
            used = new;
        }
    }
}
