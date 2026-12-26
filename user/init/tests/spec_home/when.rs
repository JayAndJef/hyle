//! Every condition of "A stick for /home", true and false. `rules.rs` refuses a search without a
//! reason, and `model.rs` says where `/home` must be.

use protocol::pci;

use crate::computer::{
    Act, CRASHES, Conf, Controller, Disk, HANGS, Holds, SERVES, Setup, disk_place, exits,
};
use crate::model::{Home, check, expected, home};

/// Starts the computer, and makes sure that the model says what the test means.
#[track_caller]
fn starts(setup: Setup, wanted: Home, searches: bool) {
    let model = expected(&setup);
    assert_eq!(
        (model.home, model.searches),
        (wanted, searches),
        "{setup:?}"
    );
    let started = setup.start();
    check(&started);
}

#[test]
fn everything_is_right() {
    for is_limited in [false, true] {
        for conf in [Conf::Silent, Conf::Names] {
            let mut setup = Setup::home().conf(conf);
            setup.is_limited = is_limited;
            starts(setup, Home::Stick, true);
        }
    }
}

/// "`disk.partition` in it names a partition or is not set. In the second case, the bootloader must
/// know the disk from which Hyle has started."
#[test]
fn what_init_must_know() {
    for (conf, knows_boot_disk, searches) in [
        (Conf::Silent, true, true),
        (Conf::Silent, false, false),
        (Conf::Names, true, true),
        (Conf::Names, false, true),
        (Conf::Unreadable, true, false),
        (Conf::Unreadable, false, false),
        (Conf::Mistake("disk.partition = 1b4e28ba"), true, false),
        (Conf::Mistake("disk.partition ="), true, false),
        // "The number 0 names nothing", but it is a number, so this is no mistake in the format.
        // "The same goes if two lines name different partitions."
        (
            Conf::Mistake(
                "disk.partition = 1b4e28ba-2fa1-41d2-883f-0016d3cca427\n\
                 disk.partition = 1b4e28ba-2fa1-41d2-883f-0016d3cca428",
            ),
            true,
            false,
        ),
        (
            Conf::Mistake("disk.partition = 1b4e28ba-2fa1-41d2-883f-0016d3cca42g"),
            false,
            false,
        ),
    ] {
        let mut setup = Setup::home().conf(conf);
        if !knows_boot_disk {
            setup.boot_disk = [0, 0];
        }
        let wanted = if searches { Home::Stick } else { Home::Ram };
        starts(setup, wanted, searches);
    }
}

/// Only half of a number can be 0. "If the bootloader does not know the disk, both words are 0."
#[test]
fn half_a_number_is_a_number() {
    for boot_disk in [[0, 0x80], [0x4000_0000_5d1c_0a2e, 0]] {
        let mut setup = Setup::home();
        setup.boot_disk = boot_disk;
        starts(setup, Home::Stick, true);
    }
}

/// Other lines and other mistakes in `system.conf` do not matter.
#[test]
fn another_mistake_in_the_file() {
    let setup = Setup::home()
        .line("colour = red")
        .line("files.priority = many");
    starts(setup, Home::Stick, true);
}

/// "There is no virtio disk, or `system.conf` names a partition."
#[test]
fn a_virtio_disk() {
    let setup = Setup::home().disks(&[Disk::virtio()]);
    starts(setup.clone(), Home::Disk(1), false);
    starts(setup.clone().conf(Conf::Names), Home::Stick, true);
    starts(setup.conf(Conf::Unreadable), Home::Disk(1), false);
    let both = Setup::home().disks(&[Disk::other(), Disk::virtio()]);
    starts(both.clone(), Home::Disk(2), false);
    starts(both.conf(Conf::Names), Home::Stick, true);
}

/// "Or every one of them has ended with the code 2 after a look or a start. One that has not
/// answered could be the right one."
#[test]
fn one_nvme_disk() {
    for (serve, wanted, searches) in [
        (SERVES, Home::Disk(1), false),
        (SERVES.late(20_000), Home::Disk(1), false),
        (exits(2), Home::Stick, true),
        (exits(2).late(25_000), Home::Stick, true),
        (exits(0), Home::Ram, false),
        (exits(1), Home::Ram, false),
        (exits(3), Home::Ram, false),
        (CRASHES, Home::Ram, false),
        (HANGS, Home::Ram, false),
    ] {
        for conf in [Conf::Silent, Conf::Names] {
            let disk = Disk::right().serve(serve);
            let setup = Setup::home().disks(&[disk]).conf(conf);
            starts(setup, wanted, searches);
        }
    }
}

/// A code 2 that comes from the reset says nothing about the disk. "After a look or a start."
#[test]
fn the_code_2_after_a_reset_does_not_count() {
    for act in [HANGS, CRASHES, exits(1)] {
        let disk = Disk::right().look(act).serve(act).reset(exits(2));
        starts(
            Setup::home().disks(std::slice::from_ref(&disk)),
            Home::Ram,
            false,
        );
        let two = Setup::home().disks(&[Disk::other(), disk]);
        starts(two, Home::Ram, false);
    }
}

#[test]
fn several_nvme_disks() {
    let right = Disk::right;
    let other = Disk::other;
    let looks = |act: Act| Disk::right().look(act);
    for (disks, wanted, searches) in [
        (vec![other(), other()], Home::Stick, true),
        (vec![other(), other(), other()], Home::Stick, true),
        (vec![other(), right()], Home::Disk(2), false),
        (vec![right(), other(), other()], Home::Disk(1), false),
        // "If two fit, one can be a copy of the other."
        (vec![right(), right()], Home::Ram, false),
        (vec![right(), other(), right()], Home::Ram, false),
        (vec![other(), looks(exits(1))], Home::Ram, false),
        (vec![looks(HANGS), other()], Home::Ram, false),
        (vec![other(), looks(CRASHES), other()], Home::Ram, false),
        (vec![other(), looks(exits(3))], Home::Ram, false),
        // It has fitted, and does not any more: 2 after the start, and 2 after the other look.
        (vec![other(), right().serve(exits(2))], Home::Stick, true),
        (vec![right().serve(exits(2)), other()], Home::Stick, true),
        // Here the disk that fitted has not said 2.
        (vec![other(), right().serve(exits(1))], Home::Ram, false),
        (vec![right().serve(HANGS), other()], Home::Ram, false),
    ] {
        starts(Setup::home().disks(&disks), wanted, searches);
    }
}

/// "Cannot get the device": the driver has never looked, so the disk could be the right one.
#[test]
fn an_nvme_disk_that_nobody_gets() {
    for disks in [
        vec![Disk::other()],
        vec![Disk::other(), Disk::other()],
        vec![Disk::other(), Disk::other(), Disk::other()],
    ] {
        for number in 1..=disks.len() {
            let mut setup = Setup::home().disks(&disks);
            setup.not_handed_over.insert(disk_place(number));
            starts(setup, Home::Ram, false);
        }
    }
    let mut setup = Setup::home().disks(&[Disk::other()]);
    setup.missing.push("nvme");
    starts(setup, Home::Ram, false);
}

/// "There is a USB controller that Hyle uses."
#[test]
fn the_controllers() {
    starts(Setup::new(&[]), Home::Ram, false);
    starts(Setup::home().interrupts(0), Home::Ram, false);
    // An older kind of controller, and another device on the same bus.
    let mut setup = Setup::new(&[]);
    for (place, class) in [(0x20, 0x0c_0320), (0x28, 0x0c_0500), (0x30, 0x08_0330)] {
        setup.others.push(pci::Device {
            place: pci::Place(place),
            maker: 0x8086,
            model: 0x1234,
            class,
        });
    }
    starts(setup, Home::Ram, false);
}

/// "There is a USB controller, Hyle uses all of them": it uses only so many as `usb.interrupts` has
/// numbers, and at most 8. At another one, there could be the right stick or a copy of it.
#[test]
fn a_controller_that_hyle_does_not_use() {
    let last = |count: usize| {
        let mut controllers = vec![Controller::empty(); count - 1];
        controllers.push(Controller::home());
        Setup::new(&controllers)
    };
    starts(last(2).interrupts(1), Home::Ram, false);
    starts(last(2).interrupts(2), Home::Stick, true);
    starts(last(3).interrupts(2), Home::Ram, false);
    starts(last(8), Home::Stick, true);
    starts(last(9), Home::Ram, false);
    starts(last(10), Home::Ram, false);
    // The one that Hyle uses has a stick that fits. It could be the copy.
    let copy = [Controller::home(), Controller::home()];
    starts(Setup::new(&copy).interrupts(1), Home::Ram, false);
}

/// "Controllers of an older kind stay unused […] this does not end the search […]. So before a
/// search, the log says […] their number."
#[test]
fn controllers_of_an_older_kind() {
    const LINE: &str = "Hyle cannot see sticks at the older USB controllers of this computer: ";
    let older = |classes: &[u32]| -> Vec<_> {
        let devices = (0x20..).zip(classes).map(|(place, class)| pci::Device {
            place: pci::Place(place),
            maker: 0x8086,
            model: 0x1c26,
            class: *class,
        });
        devices.collect()
    };
    for (classes, count) in [
        (&[0x0c_0300][..], 1),
        (&[0x0c_0310], 1),
        (&[0x0c_0320], 1),
        (&[0x0c_0320, 0x0c_0300, 0x0c_0310, 0x0c_0320], 4),
        // USB4, a device of USB, and another bus.
        (&[0x0c_0340, 0x0c_03fe, 0x0c_0500], 0),
        (&[], 0),
    ] {
        let mut setup = Setup::home();
        setup.others = older(classes);
        let started = setup.start();
        check(&started);
        assert_eq!(home(&started), Home::Stick);
        let log = started.history().log();
        let line = format!("init: {LINE}{count}\n");
        assert_eq!(log.contains(&line), count > 0, "{log}");
        assert_eq!(log.contains(LINE), count > 0, "{log}");
        // Without a search, nobody needs to know.
        let mut setup = Setup::new(&[]);
        setup.others = older(classes);
        assert!(!setup.start().history().log().contains(LINE));
    }
}

/// "And the archive has the files `usb` and `stick-disk`."
#[test]
fn the_files_of_the_archive() {
    for name in ["usb", "stick-disk"] {
        let mut setup = Setup::home();
        setup.missing.push(name);
        starts(setup, Home::Ram, false);
    }
}

/// "There is a screen. Without one, `init` does not start `usb`."
#[test]
fn no_screen() {
    let mut setup = Setup::home();
    setup.has_screen = false;
    starts(setup, Home::Ram, false);
}

/// Without the area with the settings, nobody knows of a controller.
#[test]
fn no_area() {
    let mut setup = Setup::home();
    setup.has_area = false;
    starts(setup, Home::Ram, false);
}

/// The table "Decision" of `stick-disk.md`, through all of `init`.
#[test]
fn which_sticks() {
    use Holds::{Home as H, Other as O, Unknown as U};
    for (sticks, wanted) in [
        (vec![vec![]], Home::Ram),
        (vec![vec![H]], Home::Stick),
        (vec![vec![O]], Home::Ram),
        (vec![vec![U]], Home::Ram),
        (vec![vec![O, H, O]], Home::Stick),
        (vec![vec![H, U]], Home::Ram),
        (vec![vec![H, H]], Home::Ram),
        (vec![vec![H], vec![]], Home::Stick),
        (vec![vec![], vec![O, O], vec![O, H]], Home::Stick),
        (vec![vec![H], vec![O], vec![H]], Home::Ram),
        (vec![vec![H], vec![O], vec![U]], Home::Ram),
    ] {
        let controllers: Vec<_> = sticks
            .iter()
            .map(|sticks| Controller::new(sticks))
            .collect();
        starts(Setup::new(&controllers), wanted, true);
    }
}
