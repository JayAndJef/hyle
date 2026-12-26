//! What the driver does before it can serve: with many kinds of controllers, with those that it
//! cannot use, and with those that are broken.

use protocol::Error;
use protocol::memory::Limit;
use usb::{End, Settings};

use crate::bus::{Device, Speed};
use crate::paper::Build;
use crate::world::{Computer, SETTINGS, World, try_start};

/// Starts the driver with this controller. Then a keyboard must work at a port and behind a hub.
fn works(build: Build) {
    let text = format!("{build:?}");
    let first = build.fast_ports + 1;
    let mut computer = Computer::new(build);
    computer.plug(&[first], Device::hub(Speed::High, 7));
    computer.plug(&[first, 7], Device::keyboard());
    computer.plug(&[first + 1], Device::keyboard_with(Speed::Full, 64, 64, 1));
    computer.wait(1_500);
    assert_eq!(computer.log().len(), 3, "{text}");
    computer.try_keyboard(&[first + 1]);
    computer.try_keyboard(&[first, 7]);
    computer.pull(&[first]);
    computer.pull(&[first + 1]);
    computer.wait(500);
    assert_eq!(computer.log().len(), 3, "{text}");
    assert_eq!(computer.world.get().paper.count_slots(), 0);
    assert_eq!(computer.end, None);
}

/// Returns how the program ends, its only line in the log, and how often it has written a register.
fn ends(build: Build, change: impl FnOnce(&mut World)) -> (End, String, usize) {
    let (world, result) = try_start(build, SETTINGS, change);
    let world = world.get();
    let end = result.err().expect("it does not end");
    assert_eq!(world.log.len(), 1, "{:?}", world.log);
    (end, world.log[0].1.clone(), world.paper.writes)
}

#[test]
fn it_works_with_many_controllers() {
    let build = Build::default;
    works(build());
    for own_pages in [1, 3, 31, 32, 33, 128] {
        works(Build {
            own_pages,
            ..build()
        });
    }
    for has_large_contexts in [false, true] {
        works(Build {
            has_large_contexts,
            own_pages: 4,
            has_long_addresses: false,
            ..build()
        });
    }
    works(Build {
        has_table: false,
        ..build()
    });
    works(Build {
        has_message: false,
        ..build()
    });
    works(Build {
        switches_power: false,
        ..build()
    });
    works(Build {
        is_running: true,
        ..build()
    });
    works(Build {
        has_late_interrupts: true,
        tells_of_stops: false,
        ..build()
    });
    works(Build {
        speeds: Some([5, 9, 1]),
        slot_type: 7,
        ..build()
    });
    works(Build {
        fast_ports: 0,
        ports: 16,
        slots: 32,
        length: 0x80,
        ..build()
    });
    works(Build {
        fast_ports: 100,
        ports: 155,
        slots: 255,
        length: 0xfc,
        ..build()
    });
    works(Build {
        fast_ports: 4,
        ports: 2,
        slots: 3,
        length: 0x20,
        ..build()
    });
    // The four of ASMedia that say too much.
    for model in [0x1042, 0x1142, 0x2142, 0x3242] {
        works(Build {
            names: model << 16 | 0x1b21,
            ..build()
        });
    }
}

#[test]
fn it_takes_the_controller_from_the_firmware() {
    for time in [0, 1, 500_000, 990_000] {
        works(Build {
            firmware: Some(time),
            ..Build::default()
        });
    }
    // The firmware never answers. The driver goes on after a second.
    let computer = Computer::new(Build {
        firmware: Some(u64::MAX),
        ..Build::default()
    });
    let now = computer.world.get().now;
    assert!((1_000_000..1_100_000).contains(&now), "{now}");
}

#[test]
fn devices_can_be_there_at_the_start() {
    let mut computer = Computer::with(Build::default(), |world| {
        world.paper.plug(&[5], Some(Device::keyboard()));
        world.paper.plug(&[8], Some(Device::keyboard()));
    });
    computer.wait(600);
    computer.try_keyboard(&[5]);
    computer.try_keyboard(&[8]);
}

#[test]
fn it_changes_nothing_if_it_cannot_use_a_controller() {
    let cases = [
        (
            Build {
                own_pages: 129,
                ..Build::default()
            },
            "the controller wants 129 Pages, and 128 are allowed",
        ),
        (
            Build {
                own_pages: 1_023,
                ..Build::default()
            },
            "the controller wants 1023 Pages, and 128 are allowed",
        ),
        (
            Build {
                page_sizes: 0b110,
                ..Build::default()
            },
            "the controller cannot use Pages of 4,096 bytes",
        ),
        (
            Build {
                has_table: false,
                has_message: false,
                ..Build::default()
            },
            "the controller cannot send interrupts as messages",
        ),
        (
            Build {
                slots: 0,
                ..Build::default()
            },
            "what the controller says about itself makes no sense",
        ),
        (
            Build {
                length: 0x1c,
                ..Build::default()
            },
            "what the controller says about itself makes no sense",
        ),
    ];
    for (build, reason) in cases {
        let (end, line, writes) = ends(
            Build {
                firmware: Some(0),
                ..build
            },
            |_| {},
        );
        assert_eq!((end, end.code(), writes), (End::Unusable, 2, 0));
        assert_eq!(line, format!("ERROR usb/1: {reason}"));
    }
    let (end, line, writes) = ends(Build::default(), |world| {
        world.paper.settings[0x10..0x18].copy_from_slice(&[4, 0, 0, 0, 0, 0, 0, 0]);
    });
    assert_eq!((end, writes), (End::Unusable, 0));
    assert_eq!(
        line,
        "ERROR usb/1: the registers of the controller have no address"
    );
}

#[test]
fn it_needs_things_from_others() {
    type Case = (fn(&mut World), usize);
    let cases: [Case; 6] = [
        (|world| world.has_pci = false, 0),
        (|world| world.has_registers = false, 0),
        (|world| world.message = Err(Error::NotAllowed.into()), 0),
        (
            |world| {
                world
                    .root
                    .server()
                    .set_limit(world.driver, Limit::new(82).unwrap())
            },
            0,
        ),
        (
            |world| world.switch_on = Err(Error::NotAllowed.into()),
            usize::MAX,
        ),
        (
            |world| world.interrupt = Err(abi::Error::EmptySlot),
            usize::MAX,
        ),
    ];
    for (number, (change, most)) in cases.into_iter().enumerate() {
        let (end, line, writes) = ends(Build::default(), change);
        assert_eq!((end, end.code()), (End::CannotStart, 3), "{number}: {line}");
        assert!(writes <= most, "{number}");
        assert!(line.starts_with("ERROR usb/1: "));
    }
    for reset in [false, true] {
        let settings = Settings {
            interrupt: None,
            reset,
            ..SETTINGS
        };
        let (world, result) = try_start(Build::default(), settings, |_| {});
        assert_eq!(result.err(), Some(End::CannotStart));
        assert_eq!(world.get().paper.writes, 0);
    }
    let (end, _, _) = ends(Build::default(), |world| {
        world.switch_on = Err(protocol::pci::NO_MESSAGES.into());
    });
    assert_eq!(end, End::Unusable);
}

#[test]
fn a_broken_controller_ends_the_program() {
    let slow = |stop_time, reset_time, start_time| Build {
        is_running: true,
        stop_time,
        reset_time,
        start_time,
        ..Build::default()
    };
    for build in [
        slow(u64::MAX, 100, 100),
        slow(100, u64::MAX, 100),
        slow(100, 100, u64::MAX),
        slow(2_000_000, 3_100_000, 100),
        Build {
            status_after_reset: 1 << 12,
            ..Build::default()
        },
        Build {
            status_after_reset: 1 << 2,
            ..Build::default()
        },
    ] {
        let (end, line, _) = ends(build, |_| {});
        assert_eq!((end, end.code()), (End::Broken, 1), "{line}");
    }
    // Everything together has 5 seconds.
    Computer::new(slow(1_900_000, 3_000_000, 100));
    // What it says before the reset does not count.
    Computer::with(Build::default(), |world| world.paper.break_down());
}

#[test]
fn it_only_resets() {
    let settings = Settings {
        reset: true,
        ..SETTINGS
    };
    // Also one that the driver could not use.
    for build in [
        Build::default(),
        Build {
            is_running: true,
            firmware: Some(1_000),
            ..Build::default()
        },
        Build {
            own_pages: 1_023,
            has_table: false,
            has_message: false,
            ..Build::default()
        },
    ] {
        let (world, result) = try_start(build, settings, |world| {
            world.switch_on = Err(Error::NotAllowed.into());
            world.interrupt = Err(abi::Error::EmptySlot);
        });
        assert_eq!(result.err(), Some(End::Done));
        let world = world.get();
        assert_eq!((world.paper.resets, world.log.len()), (1, 0));
        assert!(!world.paper.is_on);
    }
    let build = Build {
        reset_time: u64::MAX,
        ..Build::default()
    };
    let (_, result) = try_start(build, settings, |_| {});
    assert_eq!(result.err(), Some(End::Broken));
}

#[test]
fn a_controller_can_go_or_break_at_any_time() {
    let run = |change: fn(&mut World), after: u64| {
        let mut computer = Computer::new(Build::default());
        computer.plug(&[5], Device::keyboard());
        computer.world.get().after(after, move |world| {
            change(world);
            world.paper.tell_anyway();
        });
        computer.wait(1_000);
        let log = computer.log();
        assert_eq!(computer.end, Some(End::Broken), "{after}: {log:?}");
        assert!(
            log.last()
                .unwrap()
                .starts_with("ERROR usb/1: the controller")
        );
    };
    for after in (0..300_000).step_by(9_973) {
        run(|world| world.paper.junk = Some([].into()), after);
        run(|world| world.paper.break_down(), after);
    }
}
