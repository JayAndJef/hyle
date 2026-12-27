//! Any computer with a card, and any trouble at any moment. The rules of `rules.rs` are the
//! judge: they say who may run, who must run, and what must never happen in between.
//!
//! `HYLE_CASES=4000 cargo test -p init --test spec_network random::` tries more. That many need 3 GiB
//! of RAM, because each computer stays until the end.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use runtime::start::PANICKED;

use crate::computer::{
    Act, CRASHES, Card, Device, EARLY, FILES, Fault, HANGS, LATE, Setup, Started, USELESS, WORKS,
    exits,
};

fn cases() -> u32 {
    let cases = std::env::var("HYLE_CASES");
    cases
        .ok()
        .and_then(|cases| cases.parse().ok())
        .unwrap_or(1_000)
}

/// What a program does. Most work, or nobody would ever see a long life.
fn act() -> impl Strategy<Value = Act> {
    let later = (0..20_000_u64, select(vec![PANICKED, 0, 1, USELESS]));
    prop_oneof![
        10 => Just(WORKS),
        1 => Just(HANGS),
        2 => Just(CRASHES),
        1 => select(vec![0, 1, 3]).prop_map(exits),
        1 => Just(exits(USELESS)),
        1 => (0..5_000_u64).prop_map(|after| WORKS.late(after)),
        2 => later.prop_map(|(after, code)| Act { ends: Some((after, code)), ..WORKS }),
    ]
}

fn reset() -> impl Strategy<Value = Act> {
    prop_oneof![
        8 => Just(exits(0)),
        3 => (0..9_900_u64).prop_map(|after| exits(0).late(after)),
        1 => Just(exits(1)),
        1 => Just(CRASHES),
        1 => Just(HANGS),
        1 => Just(exits(0).late(11_000)),
    ]
}

fn cards() -> impl Strategy<Value = Vec<Card>> {
    let device = (vec(act(), 1..5), vec(reset(), 1..4));
    let device = device.prop_map(|(serve, reset)| Device::good().serves(&serve).resets(&reset));
    let card = (device, select(vec![0x1041, 0x1000]));
    let cards = (vec(card, 0..=2), any::<bool>());
    cards.prop_map(|(cards, is_early)| {
        let places = if is_early {
            [EARLY, LATE]
        } else {
            [LATE, EARLY]
        };
        let cards = cards.into_iter().zip(places);
        let cards = cards.map(|((device, model), place)| Card {
            place,
            model,
            device,
        });
        cards.collect()
    })
}

/// Who ends. Those of the network come most often.
fn who() -> impl Strategy<Value = &'static str> {
    select(vec![
        "random",
        "random",
        "net",
        "net",
        "virtio-net",
        "virtio-net",
        "virtio-net",
        "pci",
        "pci",
        "disk",
        "usb/1",
        "stick",
        "log",
        "clock",
        "files",
        "pipes",
        "power",
        "keyboard",
        "screen",
        "terminal/1",
        "terminal/3",
        "shell/1",
        "shell/2",
    ])
}

fn end() -> impl Strategy<Value = (&'static str, u64)> {
    let code = select(vec![PANICKED, PANICKED, PANICKED, 0, 1, USELESS]);
    (who(), code).prop_map(|(who, code)| {
        // The codes of the others are the business of other tests.
        let is_ours = FILES.contains(&who);
        (who, if is_ours { code } else { PANICKED })
    })
}

fn setup() -> impl Strategy<Value = Setup> {
    let fault = (0..130_usize, end()).prop_map(|(moment, (who, code))| Fault { moment, who, code });
    let parts = (
        cards(),
        vec(act(), 1..5),
        vec(act(), 1..5),
        0..=1_usize,
        any::<bool>(),
        prop::bool::weighted(0.8),
        prop_oneof![2 => Just(Vec::new()), 3 => vec(fault, 1..5)],
        prop_oneof![
            20 => Just(None),
            1 => Just(Some("")),
            1 => select(FILES.to_vec()).prop_map(Some),
        ],
        proptest::option::weighted(0.05, 0..400_usize),
        prop::bool::weighted(0.05),
        prop::bool::weighted(0.4),
    );
    parts.prop_map(
        |(
            cards,
            random,
            net,
            usb,
            is_limited,
            has_disk,
            faults,
            missing,
            refused,
            is_kept,
            has_unix,
        )| {
            let mut setup = Setup::without_card().usb(usb).limited(is_limited);
            setup.disk = setup.disk.filter(|_| has_disk);
            if has_unix {
                setup = setup.unix();
            }
            if missing == Some("") {
                setup = setup.conf("network = no");
                setup.says_no = true;
            }
            setup.missing = missing
                .into_iter()
                .filter(|file| !file.is_empty())
                .collect();
            if is_kept {
                setup.not_handed_over.insert(LATE);
            }
            Setup {
                cards,
                random,
                net,
                faults,
                refused,
                ..setup
            }
        },
    )
}

/// Starts a computer. `refused` is a position in the list of requests that can be refused.
fn start(mut setup: Setup) -> Started {
    if let Some(position) = setup.refused.take() {
        // Everything happens in the same way until then.
        let requests = setup.clone().start().refusable();
        // Without the first ones, `init` itself cannot run.
        let later = &requests[20..];
        setup.refused = Some(later[position % later.len()]);
    }
    setup.start()
}

/// How long nothing happens, who ends then, and who else some moments later.
type Round = (
    u64,
    Vec<(&'static str, u64)>,
    Vec<(usize, (&'static str, u64))>,
);

fn round() -> impl Strategy<Value = Round> {
    let pause = select(vec![10, 500, 5_000, 20_000, 61_000, 130_000]);
    let later = prop_oneof![2 => Just(Vec::new()), 1 => vec((0..60_usize, end()), 1..3)];
    (pause, vec(end(), 0..4), later)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// "until the computer restarts" is checked by the rules, which see the whole history.
    #[test]
    fn whatever_happens(setup in setup(), rounds in vec(round(), 0..7)) {
        let mut started = start(setup);
        started.forget_plans();
        for (pause, ends, later) in rounds {
            started.wait(pause);
            let now = started.computer.notes.borrow().moments;
            for (distance, (who, code)) in later {
                started.add_fault(now + distance, who, code);
            }
            for (who, code) in ends {
                started.computer.end_name(who, code);
            }
            started.go_on();
        }
        // In the end, time passes, and everything comes to rest.
        started.forget_plans();
        started.wait(30_000);
    }
}
