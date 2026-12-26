//! The words, the permissions, the amounts and the order of the starts. `rules.rs` checks the words
//! and permissions of `stick-disk` and `usb` in every test. Here are the numbers.

use crate::computer::{Conf, Controller, Disk, Holds, Setup, Started, exits};
use crate::model::{Home, check, home};
use crate::rules::LOOKING;

/// How many thousandths of the processor's time a program has.
fn time(started: &Started, name: &str) -> u64 {
    let program = started.number(name);
    started.computer.root.server().time(program).unwrap().get()
}

fn limit(started: &Started, name: &str) -> u64 {
    started.computer.created(started.number(name)).limit
}

fn priority(started: &Started, name: &str) -> u64 {
    started.computer.created(started.number(name)).priority
}

/// The words after the name, in any order.
fn sorted(words: &[String]) -> Vec<&str> {
    let mut words: Vec<_> = words[1..].iter().map(String::as_str).collect();
    words.sort_unstable();
    words
}

/// The example of `stick-disk.md`: "It starts `stick-disk` with `boot-disk=5d1c…` and `drivers=1`,
/// and `usb/1` with `disks=yes`".
#[test]
fn the_example() {
    let sticks = [Holds::Other, Holds::Home];
    let started = Setup::new(&[Controller::new(&sticks)]).start();
    check(&started);
    let boot_disk = "boot-disk=5d1c0a2e-0000-4000-8000-000000000000";
    assert_eq!(
        sorted(&started.words("stick-disk")),
        [boot_disk, "drivers=1"]
    );
    let words = started.words("usb/1");
    for word in ["disks=yes", "number=1", "interrupt=129"] {
        assert!(words.iter().any(|other| other == word), "{words:?}");
    }
    assert!(started.words("files").contains(&"disk=yes".to_owned()));
}

#[test]
fn the_word_for_the_partition() {
    // "Both: only `partition` counts." So `init` gives only that.
    let started = Setup::home().conf(Conf::Names).start();
    let partition = "partition=1b4e28ba-2fa1-41d2-883f-0016d3cca427";
    let words = started.words("stick-disk");
    assert_eq!(sorted(&words), ["drivers=1", partition]);
}

/// "And the number of drivers for USB": of those that Hyle uses.
#[test]
fn the_number_of_drivers() {
    for count in 1..=10 {
        for interrupts in [None, Some(1), Some(3)] {
            let mut controllers = vec![Controller::empty(); count];
            controllers[0] = Controller::home();
            let mut setup = Setup::new(&controllers);
            if let Some(interrupts) = interrupts {
                setup = setup.interrupts(interrupts);
            }
            let used = count.min(interrupts.unwrap_or(8));
            let started = setup.start();
            check(&started);
            if used < count {
                // "Hyle uses all of them", or there is no search.
                assert!(!started.runs("stick-disk"));
                continue;
            }
            let word = format!("drivers={used}");
            assert!(started.words("stick-disk").contains(&word), "{word}");
            for number in 1..=used {
                let words = started.words(&format!("usb/{number}"));
                assert!(words.contains(&"disks=yes".to_owned()), "{words:?}");
            }
            assert!(!started.runs(&format!("usb/{}", used + 1)));
        }
    }
}

/// A driver that `pci` gives no device is a driver too: "or it cannot be started".
#[test]
fn a_driver_that_cannot_start_counts_too() {
    let mut setup = Setup::new(&[Controller::home(), Controller::empty()]);
    setup.not_handed_over.insert(crate::computer::usb_place(2));
    let started = setup.start();
    check(&started);
    let (_, words) = started.history().begins("stick-disk").remove(0);
    assert!(words.contains(&"drivers=2".to_owned()), "{words:?}");
}

/// The table: `stick-disk` comes instead of `disk`, then `stick`, the drivers in their order, and
/// `files`. Everything that needs the settings of the user follows.
#[test]
fn the_order() {
    let controllers = [Controller::home(), Controller::empty(), Controller::empty()];
    for disks in [vec![], vec![Disk::other()], vec![Disk::other(); 2]] {
        let started = Setup::new(&controllers).disks(&disks).start();
        let order = started.history().order();
        let place = |name: &str| {
            let place = order.iter().position(|other| other == name);
            place.unwrap_or_else(|| panic!("{name}: {order:?}"))
        };
        let wanted = [
            "log",
            "clock",
            "pci",
            "stick-disk",
            "stick",
            "usb/1",
            "usb/2",
            "usb/3",
            "files",
            "pipes",
            "shell/1",
        ];
        let places = wanted.map(place);
        assert!(places.is_sorted(), "{order:?}");
        let last_nvme = order.iter().rposition(|name| name == "nvme");
        assert_eq!(last_nvme.is_some(), !disks.is_empty());
        assert!(last_nvme < Some(place("stick-disk")), "{order:?}");
        assert!(place("pci") < place("stick-disk"));
        // Everybody has begun once, apart from the driver that has looked.
        for name in order.iter().filter(|name| *name != "nvme") {
            let count = order.iter().filter(|other| *other == name).count();
            assert_eq!(count, 1, "{name}: {order:?}");
        }
    }
}

/// The steps 1 to 5, one after another.
#[test]
fn the_steps() {
    let started = Setup::home().start();
    let text = started.history().text();
    let steps = [
        LOOKING,
        "begin stick-disk",
        "offers usb-disks",
        "begin usb/1",
        "offers disk",
        "begin files",
        "offers files",
        "begin shell/1",
    ];
    let mut rest = text.as_str();
    for step in steps {
        let Some((_, after)) = rest.split_once(step) else {
            panic!("{step} is missing or too early\n{text}");
        };
        rest = after;
    }
}

/// "| `stick-disk` | 55 | 60 |", and each shell has 117, because there is a controller.
#[test]
fn the_amounts() {
    let started = Setup::home().start();
    assert_eq!(priority(&started, "stick-disk"), 55);
    assert_eq!(time(&started, "stick-disk"), 60);
    assert_eq!(time(&started, "stick"), 12);
    assert_eq!(time(&started, "shell/1"), 117);
    // It has the memory of `disk`, because "only `disk.time`, `disk.memory` and `disk.partition`
    // count".
    let virtio = Setup::home().disks(&[Disk::virtio()]).start();
    assert_eq!(limit(&started, "stick-disk"), limit(&virtio, "disk"));
}

/// "Only `disk.time`, `disk.memory` and `disk.partition` count […]. Its priority is
/// `stick.priority`".
#[test]
fn the_settings_of_the_system() {
    let started = Setup::home()
        .line("disk.time = 41")
        .line("disk.memory = 777")
        .line("disk.interrupts = 140")
        .start();
    check(&started);
    assert_eq!(time(&started, "stick-disk"), 41);
    assert_eq!(limit(&started, "stick-disk"), 777);

    // `disk.priority` is right for a disk, and `stick-disk` has nothing to do with it.
    let started = Setup::home().line("disk.priority = 53").start();
    check(&started);
    assert_eq!(priority(&started, "stick-disk"), 55);

    let started = Setup::home()
        .line("usb.priority = 53")
        .line("stick.priority = 54")
        .line("stick.time = 11")
        .line("stick.memory = 900")
        .start();
    check(&started);
    assert_eq!(priority(&started, "stick-disk"), 54);
    assert_eq!(priority(&started, "stick"), 54);
    assert_eq!(time(&started, "stick-disk"), 60);
    assert_ne!(limit(&started, "stick-disk"), 900);
}

/// Without a search, nobody gets `disks=yes`, and nobody may use `usb-disks`. The rules look at the
/// second part.
#[test]
fn no_words_without_a_search() {
    let mut without = Setup::home();
    without.boot_disk = [0, 0];
    let mut no_file = Setup::home();
    no_file.missing.push("stick-disk");
    for setup in [
        without,
        no_file,
        Setup::home().disks(&[Disk::virtio()]),
        Setup::home().disks(&[Disk::right()]),
        Setup::home().disks(&[Disk::right().serve(exits(1))]),
    ] {
        let started = setup.start();
        check(&started);
        assert_ne!(home(&started), Home::Stick);
        for (_, words) in started.history().begins("usb/1") {
            assert!(!words.contains(&"disks=yes".to_owned()), "{words:?}");
        }
        assert!(started.history().begins("stick-disk").is_empty());
    }
}
