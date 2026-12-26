//! Any computer with disks, controllers, sticks, delays and crashes, compared with the model. The
//! rules of `rules.rs` count in each of them too.

use proptest::collection::vec;
use proptest::option::weighted;
use proptest::prelude::*;
use proptest::sample::select;
use runtime::start::PANICKED;

use crate::computer::{
    Act, BOOT_DISK, CRASHES, Conf, Controller, Decides, Disk, Fault, HANGS, Holds, SERVES, Setup,
    Stick, StickDisk, When, disk_place, exits, usb_place,
};
use crate::model::{Home, expected, home};
use crate::rules::LOOKING;

fn nvme() -> impl Strategy<Value = Disk> {
    let odd = select(vec![
        exits(1),
        exits(3),
        CRASHES,
        HANGS,
        exits(1).late(24_000),
    ]);
    let look = prop_oneof![
        16 => Just(exits(2)),
        2 => Just(exits(2).late(6_000)),
        2 => Just(exits(0)),
        1 => odd.clone(),
    ];
    let serve = prop_oneof![
        5 => Just(exits(2)),
        2 => Just(SERVES),
        1 => Just(SERVES.late(3_000)),
        1 => odd,
    ];
    let reset = select(vec![
        exits(0),
        exits(0),
        exits(0).late(2_000),
        exits(1),
        exits(2),
    ]);
    (look, serve, reset).prop_map(|(look, serve, reset): (Act, Act, Act)| {
        Disk::right().look(look).serve(serve).reset(reset)
    })
}

/// Mostly none that fits, because otherwise nobody looks for a stick.
fn disks() -> impl Strategy<Value = Vec<Disk>> {
    prop_oneof![
        5 => Just(Vec::new()),
        3 => vec(Just(Disk::other()), 1..4),
        2 => vec(nvme(), 1..4),
        1 => (vec(nvme(), 0..3), 0..3_usize).prop_map(|(mut disks, place)| {
            disks.insert(place.min(disks.len()), Disk::virtio());
            disks
        }),
    ]
}

/// The last number says how often the right stick is there.
fn sticks(home: u32) -> impl Strategy<Value = Vec<Stick>> {
    let holds = prop_oneof![
        home => Just(Holds::Home),
        12 => Just(Holds::Other),
        1 => Just(Holds::Unknown),
    ];
    let takes = select(vec![10, 10, 200, 1_500, 4_500, 6_000]);
    let takes = prop_oneof![5 => Just(50_u64), 1 => takes];
    let stick = (holds, 0..100_u64, takes).prop_map(|(holds, arrives, takes)| Stick {
        holds,
        // The model says nothing about sticks that come at the same time.
        arrives: arrives * 10,
        takes,
    });
    vec(stick, 0..3)
}

fn controller(home: u32) -> impl Strategy<Value = Controller> {
    let looked = prop_oneof![
        12 => (1_000..1_500_u64).prop_map(Some),
        3 => (1_000..21_000_u64).prop_map(Some),
        1 => Just(None),
    ];
    let code = select(vec![0, 1, 2, 3, PANICKED, PANICKED]);
    let ends = weighted(0.12, (0..12_000_u64, code));
    let reset = select(vec![
        exits(0),
        exits(0),
        exits(0),
        exits(0).late(3_000),
        exits(1),
        HANGS,
    ]);
    (sticks(home), looked, ends, reset).prop_map(|(sticks, looked, ends, reset)| Controller {
        sticks,
        looked,
        ends,
        reset,
    })
}

/// Often exactly one has the right stick.
fn controllers() -> impl Strategy<Value = Vec<Controller>> {
    let one = (vec(controller(0), 0..5), 0..5_usize, any::<bool>());
    let one = one.prop_map(|(mut controllers, place, is_late)| {
        let looked = if is_late { 2_500 } else { 1_000 };
        let home = Controller::home().looked(Some(looked));
        controllers.insert(place.min(controllers.len()), home);
        controllers
    });
    prop_oneof![5 => one, 3 => vec(controller(4), 0..5), 1 => vec(controller(1), 8..=10)]
}

fn stick_disk() -> impl Strategy<Value = StickDisk> {
    let offers = prop_oneof![
        8 => Just(Some(0)),
        3 => (0..7_000_u64).prop_map(Some),
        1 => Just(None),
    ];
    let decides = prop_oneof![
        10 => Just(Decides::ByThePage),
        1 => Just(Decides::Never),
        // It cannot offer `disk` before `usb-disks`.
        1 => (7_000..31_000_u64).prop_map(Decides::At),
    ];
    let code = select(vec![0, 1, 2, 3, PANICKED]);
    let ends = weighted(0.12, (0..8_000_u64, code));
    (offers, decides, ends).prop_map(|(offers, decides, ends)| StickDisk {
        offers,
        decides,
        ends,
    })
}

fn conf() -> impl Strategy<Value = Conf> {
    prop_oneof![
        10 => Just(Conf::Silent),
        6 => Just(Conf::Names),
        1 => Just(Conf::Mistake("disk.partition = 1b4e28ba")),
        1 => Just(Conf::Unreadable),
    ]
}

/// A computer in which nobody ends but the drivers of the devices and `stick-disk`.
pub fn calm() -> impl Strategy<Value = Setup> {
    let what = (disks(), controllers(), stick_disk(), conf());
    let more = (
        prop::bool::weighted(0.9),
        any::<bool>(),
        weighted(0.15, 0..=8_usize),
        prop::bool::weighted(0.97),
        prop::bool::weighted(0.97),
        prop_oneof![
            30 => Just(None),
            1 => Just(Some("stick-disk")),
            1 => Just(Some("usb")),
            1 => Just(Some("nvme")),
        ],
        weighted(0.05, (any::<bool>(), 1..5_usize)),
    );
    (what, more).prop_map(|((disks, controllers, stick_disk, conf), more)| {
        let (knows_boot_disk, is_limited, interrupts, has_screen, has_area, missing, refuses) =
            more;
        let mut setup = Setup::new(&controllers).disks(&disks).conf(conf);
        setup.stick_disk = stick_disk;
        setup.boot_disk = if knows_boot_disk { BOOT_DISK } else { [0, 0] };
        setup.is_limited = is_limited;
        setup.has_screen = has_screen;
        setup.has_area = has_area;
        setup.missing.extend(missing);
        if let Some((is_disk, number)) = refuses {
            let place = if is_disk {
                disk_place(number)
            } else {
                usb_place(number)
            };
            // A virtio disk is always handed over: the page says of `disk` that "everything is
            // as after a crash", and that is not what these tests are about.
            let is_virtio = disks.get(number - 1).is_some_and(|disk| disk.is_virtio);
            if !is_disk || !is_virtio {
                setup.not_handed_over.insert(place);
            }
        }
        match interrupts {
            Some(count) => setup.interrupts(count),
            None => setup,
        }
    })
}

fn fault() -> impl Strategy<Value = Fault> {
    let who = select(vec![
        "stick-disk",
        "stick-disk",
        "pci",
        "pci",
        "usb/1",
        "usb/2",
        "stick",
        "clock",
        "log",
        "nvme",
        "files",
        "keyboard",
        "shell/1",
    ]);
    let when = prop_oneof![
        1 => (0..200_usize).prop_map(When::Moment),
        1 => (0..4_000_u64).prop_map(When::Time),
        1 => (0..30_000_u64).prop_map(When::Time),
    ];
    let code = select(vec![PANICKED, PANICKED, 0, 1, 2]);
    (when, who, code).prop_map(|(when, who, code)| Fault {
        when,
        who,
        // Its codes say what is on the disk, and here nobody has looked.
        code: if who == "nvme" { PANICKED } else { code },
    })
}

/// Who ends a minute later.
fn round() -> impl Strategy<Value = (&'static str, u64)> {
    let who = select(vec![
        "stick-disk",
        "pci",
        "usb/1",
        "stick",
        "clock",
        "log",
        "files",
        "files",
        "nvme",
        "terminal/2",
    ]);
    (who, select(vec![PANICKED, PANICKED, 0, 1, 2]))
}

/// How many computers there are. `PROPTEST_CASES=3000` lets more of them run. Each needs up to 1 MiB
/// until the tests end.
fn config() -> ProptestConfig {
    let default = ProptestConfig::default();
    let has_wish = std::env::var_os("PROPTEST_CASES").is_some();
    ProptestConfig {
        cases: if has_wish { default.cases } else { 700 },
        failure_persistence: None,
        ..default
    }
}

proptest! {
    #![proptest_config(config())]

    /// Without any other trouble, the model says exactly where `/home` is, and whether anybody looks
    /// for it on a stick.
    #[test]
    fn home_is_where_the_page_says(setup in calm()) {
        let model = expected(&setup);
        let started = setup.start();
        if model.is_close {
            prop_assert!([model.home, Home::Ram, Home::Stick].contains(&home(&started)));
        } else {
            prop_assert_eq!(home(&started), model.home, "{}", started.report());
        }
        let searches = started.history().log().contains(LOOKING);
        prop_assert_eq!(searches, model.searches, "{}", started.report());
        if started.setup.has_screen {
            started.check_shell(1);
        }
    }
}

proptest! {
    #![proptest_config(config())]

    /// Whoever ends whenever: `/home` is where the model says, or in RAM. Later on, it never moves to
    /// another place.
    #[test]
    fn home_is_never_at_a_wrong_place(
        setup in calm(),
        faults in vec(fault(), 1..4),
        rounds in vec(round(), 0..6),
    ) {
        let model = expected(&setup);
        let mut setup = setup;
        setup.faults = faults;
        let mut started = setup.start();
        let mut before = home(&started);
        // An end changes the times, so what was close to a limit can be on either side then. But
        // a stick is only ever used if the model has looked for one.
        let is_right = before == model.home
            || before == Home::Ram
            || before == Home::Stick && model.searches;
        prop_assert!(is_right, "{before:?}, not {model:?}\n{}", started.report());
        started.forget_plans();
        for (who, code) in rounds {
            started.wait(61_000);
            let had_server = ["stick-disk", "nvme", "disk"].iter().any(|name| started.runs(name));
            let is_there = started.computer.end_name(who, code);
            started.go_on();
            let after = home(&started);
            let wanted = match (who, is_there) {
                // "`files` […] starts it with `disk=no` […] if `files` must be started again
                // while `disk` is left stopped."
                ("files", true) if !had_server => Home::Ram,
                _ => before,
            };
            prop_assert_eq!(after, wanted, "{} with {}: {}", who, code, started.report());
            before = after;
        }
        if started.setup.has_screen {
            started.check_shell(1);
        }
    }
}
