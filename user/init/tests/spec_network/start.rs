//! When Hyle uses a card, and that nobody waits for the network.

use protocol::Name;
use protocol::pci::{self, Place};
use protocol::programs::{Answer, Request};

use crate::computer::{Card, DISK, EARLY, FILES, HANGS, LATE, Setup, Started, WORKS, exits};
use crate::rules::CARD;

/// Whether all three programs of the network run. It is a mistake if only some do.
fn has_network(started: &Started) -> bool {
    let count = FILES.iter().filter(|name| started.runs(name)).count();
    assert!([0, 3].contains(&count), "{}", started.report());
    count == 3
}

/// How many lines of the log have all of these words, whatever the size of the letters is.
fn lines(started: &Started, words: &[&str]) -> usize {
    let log = started.log().to_lowercase();
    let has_all = |line: &&str| words.iter().all(|word| line.contains(word));
    log.lines().filter(has_all).count()
}

/// A card that works, with everything else that a computer can have. The rules check who may do
/// what.
#[test]
fn a_card() {
    for usb in 0..=2 {
        for is_limited in [false, true] {
            for has_disk in [false, true] {
                let mut setup = Setup::good().usb(usb).limited(is_limited);
                setup.disk = setup.disk.filter(|_| has_disk);
                assert!(has_network(&setup.start()));
            }
        }
    }
}

/// "It uses the first one, and the log says if there are others." The rules check that nobody
/// touches the others.
#[test]
fn the_first_of_several_cards() {
    let one = Setup::good().limited(true).start().log().lines().count();
    for places in [
        vec![LATE, EARLY],
        vec![EARLY, LATE],
        vec![Place(0xffff), LATE, Place(0x0281)],
    ] {
        for model in [0x1041, 0x1000] {
            let mut setup = Setup::without_card().limited(true);
            for place in &places {
                setup = setup.card(Card {
                    model,
                    ..Card::at(*place)
                });
                // The next one is of the other kind.
                setup.cards[0].model = 0x1041;
            }
            let started = setup.start();
            assert!(has_network(&started));
            let count = started.log().lines().count();
            assert_eq!(count, one + 1, "{}", started.report());
        }
    }
}

/// "a device of the maker `0x1af4` with the model `0x1041` or `0x1000`".
#[test]
fn other_devices_are_no_cards() {
    for (maker, model, class) in [
        (0x8086, 0x10d3, 0x02_0000),
        (0x8086, 0x1041, 0x02_0000),
        (0x10ec, 0x1000, 0x02_0000),
        (0x1af4, 0x1042, 0x02_0000),
        (0x1af4, 0x1003, 0x07_8000),
        (0x1af4, 0x1040, 0x02_0000),
        (0x1041, 0x1af4, 0x02_0000),
    ] {
        let mut setup = Setup::without_card();
        // `0x1042` is a disk, which comes after the one that `init` knows.
        setup.others.push(pci::Device {
            place: Place(0x0500),
            maker,
            model,
            class,
        });
        assert!(!has_network(&setup.start()), "{maker:x}:{model:x}");
    }
}

/// "If `system.conf` has `network = no`, or the archive lacks one of the files `random`, `net` and
/// `virtio-net`, it uses none." The rules check that the shells get the time, and that nobody
/// touches the card.
#[test]
fn a_card_that_is_not_used() {
    assert!(!has_network(&Setup::without_card().start()));
    let mut no = Setup::good().conf("network = no");
    no.says_no = true;
    assert!(!has_network(&no.start()));
    for file in FILES {
        let mut setup = Setup::good();
        setup.missing = vec![file];
        assert!(!has_network(&setup.start()), "{file}");
    }
    let mut setup = Setup::good();
    setup.missing = FILES.to_vec();
    assert!(!has_network(&setup.start()));
    // An archive without the driver for USB is no reason.
    let mut setup = Setup::good();
    setup.missing = vec!["usb", "stick"];
    assert!(has_network(&setup.start()));
}

/// "Without a screen, `init` […] starts […] nothing for the network."
#[test]
fn a_computer_without_a_screen() {
    let mut setup = Setup::good();
    setup.has_screen = false;
    assert!(!has_network(&setup.start()));
    let mut setup = Setup::good();
    setup.has_area = false;
    setup.disk = None;
    assert!(!has_network(&setup.start()));
}

/// "Nobody waits for the network. As soon as the shells have started, `init` starts `random`,
/// `net` and `virtio-net`, and waits for none of them".
#[test]
fn nobody_waits_for_the_network() {
    let without = Setup::without_card().start().computer.now();
    let late = [WORKS.late(200_000)];
    for (random, net, driver) in [
        (&[HANGS], &[WORKS], &[WORKS]),
        (&[WORKS], &[HANGS], &[WORKS]),
        (&[WORKS], &[WORKS], &[HANGS]),
        (&[HANGS], &[HANGS], &[HANGS]),
        (&late, &late, &late),
    ] {
        let setup = Setup::good().random(random).net(net);
        let mut started = setup.driver(driver, &[exits(0)]).start();
        assert_eq!(started.computer.now(), without, "{}", started.report());
        let before = started.numbers();
        // Nobody loses patience later either.
        started.wait(300_000);
        assert_eq!(started.numbers(), before, "{}", started.report());
    }
}

/// The order of the table, after all four shells.
#[test]
fn the_order() {
    let story = Setup::good().start().story();
    let from = story.iter().position(|word| word == "shell/1").unwrap();
    let expected = [
        "shell/1", "shell/2", "shell/3", "shell/4", "random", "net", "serve",
    ];
    let network = |word: &&String| expected.contains(&word.as_str());
    let end: Vec<_> = story[from..].iter().filter(network).collect();
    assert_eq!(end, expected);
}

/// "What fails here is only written to the log."
#[test]
fn a_card_that_pci_does_not_hand_over() {
    let quiet = Setup::good().start();
    let mut setup = Setup::good().usb(1);
    setup.not_handed_over.insert(LATE);
    let mut started = setup.start();
    assert!(!started.runs(CARD));
    let count = started.log().lines().count();
    assert!(count > quiet.log().lines().count(), "{}", started.report());
    started.wait(120_000);
    // The place of the disk is another one.
    assert_ne!(LATE, DISK);
}

/// "If nothing limits a device, `init` writes to the log that its driver must be trusted like the
/// kernel."
#[test]
fn a_card_that_nothing_limits() {
    let count = |setup: Setup| lines(&setup.start(), &["trust"]);
    let without = count(Setup::without_card());
    assert_eq!(count(Setup::good()), without + 1);
    assert_eq!(count(Setup::good().limited(true)), 0);
}

/// "`net` asks the root program which of the two each new client may use", so `init` has to allow
/// both names to the shells, and `net` has to be able to ask for them.
#[test]
fn net_can_ask_who_may_do_what() {
    let started = Setup::good().start();
    let name = |name: &str| Name::new(name).unwrap();
    let may = |client: &str, service: &str| {
        let request = Request::MayConnect {
            program: started.number(client).get(),
            name: name(service),
        };
        started.ask("net", request)
    };
    let clients = ["shell/1", "shell/2", "shell/3", "shell/4"];
    for client in clients {
        started.connect(client, "network");
        for service in ["network", "network-listen"] {
            let answer = may(client, service);
            assert_eq!(answer, Answer::MayConnect { is_allowed: true }, "{client}");
        }
        let answer = may(client, "network-cards");
        assert_eq!(answer, Answer::MayConnect { is_allowed: false }, "{client}");
    }
    started.connect(CARD, "network-cards");
    for service in ["network", "network-listen"] {
        assert_eq!(may(CARD, service), Answer::MayConnect { is_allowed: false });
    }
}
