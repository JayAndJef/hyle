//! Getting the controller ready, with all kinds of controllers that QEMU does not have.

use protocol::Error;
use usb::End;

use crate::bus::{Device, MS};
use crate::controller::{Before, Firmware, Shape, Trouble, Ways};
use crate::world::Computer;

/// Starts the driver for this controller, and checks that keyboards work at the first and the
/// last port of USB 2. One was there before the start, and the other one comes later.
fn check(shape: Shape) -> Computer {
    let last = shape.usb2.last().map(|(first, count)| first + (count - 1));
    let (first, last) = (shape.usb2[0].0, last.unwrap());
    let mut computer = Computer::new(shape);
    computer.plug(&[first], Device::keyboard());
    computer.start().unwrap();
    computer.run(1_500);
    computer.check_keyboard(&[first]);
    if last != first {
        computer.plug(&[last], Device::keyboard());
        computer.run(1_500);
        computer.check_keyboard(&[last]);
        computer.check_keyboard(&[first]);
    }
    computer
}

/// "`usb` checks whether it can use the controller. Otherwise it ends with the code 2, and has
/// changed nothing."
fn check_unusable(computer: &mut Computer) {
    assert_eq!(computer.start(), Err(End::Unusable));
    let world = computer.get();
    assert_eq!(world.controller.writes, 0, "it has changed a register");
    let is_quiet = |call: &String| call != "switch_on" && call != "connect_interrupt";
    assert!(world.calls.iter().all(is_quiet), "{:?}", world.calls);
}

/// "Only now, after the reset, it calls `switch_on`. […] It connects its interrupt".
#[test]
fn both_ways_of_messages() {
    for (ways, is_table) in [
        (Ways::MsiX, true),
        (Ways::MsiXApart, true),
        (Ways::Msi, false),
        (Ways::Both, true),
    ] {
        let computer = check(Shape {
            ways,
            ..Shape::default()
        });
        let world = computer.get();
        let count = |name: &str| world.calls.iter().filter(|call| *call == name).count();
        assert_eq!((count("switch_on"), count("connect_interrupt")), (1, 1));
        assert!(count("message") == 1 || !is_table, "{:?}", world.calls);
    }
}

#[test]
fn a_controller_without_messages() {
    check_unusable(&mut Computer::new(Shape {
        ways: Ways::None,
        ..Shape::default()
    }));
}

/// "Its Pages have 4,096 bytes, and it asks for at most 128 of them for itself."
#[test]
fn pages_for_the_controller_itself() {
    for scratchpad in [1, 3, 4, 5, 31, 32, 33, 127, 128] {
        check(Shape {
            scratchpad,
            ..Shape::default()
        });
    }
    // The number has 10 bits, in two parts that are not next to each other.
    for scratchpad in [129, 160, 256, 512, 1_023] {
        check_unusable(&mut Computer::new(Shape {
            scratchpad,
            ..Shape::default()
        }));
    }
}

#[test]
fn other_sizes_of_pages() {
    for (page_sizes, is_right) in [(1, true), (0b101, true), (0b10, false), (0b100, false)] {
        let shape = Shape {
            page_sizes,
            ..Shape::default()
        };
        if is_right {
            check(shape);
        } else {
            check_unusable(&mut Computer::new(shape));
        }
    }
}

/// "Four models of ASMedia […] count as controllers with 32 bits."
const LIARS: [(u16, u16); 4] = [
    (0x1b21, 0x1042),
    (0x1b21, 0x1142),
    (0x1b21, 0x2142),
    (0x1b21, 0x3242),
];

/// "It takes addresses with 64 bits, or all addresses that `usb` has got for it are below 4 GiB."
#[test]
fn addresses_below_4_gib() {
    let narrow = Shape {
        takes_64_bits: false,
        ..Shape::default()
    };
    check(narrow);
    for ids in LIARS {
        check(Shape {
            ids,
            ..Shape::default()
        });
    }
}

#[test]
fn addresses_above_4_gib() {
    let start = |shape: Shape| {
        let computer = Computer::new(shape);
        computer.use_low_addresses();
        computer
    };
    let mut computer = start(Shape {
        scratchpad: 9,
        ..Shape::default()
    });
    computer.plug(&[2], Device::keyboard());
    computer.start().unwrap();
    computer.run(1_500);
    computer.check_keyboard(&[2]);

    check_unusable(&mut start(Shape {
        takes_64_bits: false,
        ..Shape::default()
    }));
    check_unusable(&mut start(Shape {
        ids: LIARS[2],
        ..Shape::default()
    }));
    // Another model of the same maker says the truth.
    start(Shape {
        ids: (0x1b21, 0x1242),
        ..Shape::default()
    })
    .start()
    .unwrap();
}

/// "It asks, waits for up to 1 second, and then goes on in any case. It also switches off the
/// interrupts for the firmware."
#[test]
fn the_firmware_has_the_controller() {
    for (firmware, least, most) in [
        (Firmware::Unknown, 0, 300),
        (Firmware::Away, 0, 300),
        (Firmware::LetsGo(3), 0, 300),
        (Firmware::LetsGo(700 * MS), 700, 1_000),
        (Firmware::LetsGo(1_500 * MS), 1_000, 1_300),
        (Firmware::Stays, 1_000, 1_300),
    ] {
        for before in [Before::Stopped, Before::Running] {
            for reset in [false, true] {
                let mut computer = Computer::new(Shape {
                    firmware,
                    before,
                    ..Shape::default()
                });
                computer.get().settings.reset = reset;
                let begin = computer.get().now;
                let result = computer.start();
                assert_eq!(result, if reset { Err(End::Done) } else { Ok(()) });
                let time = (computer.get().now - begin) / MS;
                assert!((least..=most).contains(&time), "{firmware:?}: {time} ms");
                if firmware != Firmware::Unknown {
                    assert!(computer.get().controller.is_claimed(), "{firmware:?}");
                }
            }
        }
    }
}

/// "What the controller says about errors counts only after the reset."
#[test]
fn a_controller_that_is_in_use_or_broken_before() {
    for before in [
        Before::Stopped,
        Before::Running,
        Before::Broken,
        Before::NotReady(800 * MS),
    ] {
        check(Shape {
            before,
            ..Shape::default()
        });
        let mut computer = Computer::new(Shape {
            before,
            ..Shape::default()
        });
        computer.get().settings.reset = true;
        assert_eq!(computer.start(), Err(End::Done));
        assert!(computer.get().controller.was_reset);
    }
}

/// "It stops the controller, and resets it only when it has stopped. […] All of this has 5
/// seconds."
#[test]
fn a_controller_that_does_not_do_it() {
    let troubles = [
        Trouble {
            never_stops: true,
            ..Trouble::default()
        },
        Trouble {
            never_resets: true,
            ..Trouble::default()
        },
        Trouble {
            never_gets_ready: true,
            ..Trouble::default()
        },
    ];
    for trouble in troubles {
        for reset in [false, true] {
            for before in [Before::Running, Before::Broken] {
                if trouble.never_stops && before != Before::Running {
                    continue;
                }
                let mut computer = Computer::new(Shape {
                    before,
                    ..Shape::default()
                });
                computer.get().controller.trouble = trouble.clone();
                computer.get().settings.reset = reset;
                let begin = computer.get().now;
                assert_eq!(computer.start(), Err(End::Broken), "{trouble:?}");
                let world = computer.get();
                let time = (world.now - begin) / MS;
                assert!((4_500..=5_500).contains(&time), "{time} ms");
                assert!(!world.calls.iter().any(|call| call == "switch_on"));
                assert!(!trouble.never_stops || !world.controller.was_reset);
            }
        }
    }
}

/// "With `reset=yes`, `usb` does only the steps 2 and 3 of getting ready. It never switches the
/// device on, and connects no interrupt." Step 1 is left out, so it also resets a controller that
/// it cannot use.
#[test]
fn only_a_reset() {
    let usual = Shape {
        before: Before::Running,
        firmware: Firmware::LetsGo(20 * MS),
        ..Shape::default()
    };
    for shape in [
        usual.clone(),
        Shape {
            ways: Ways::None,
            ..usual.clone()
        },
        Shape {
            scratchpad: 700,
            page_sizes: 2,
            ..usual.clone()
        },
        Shape {
            takes_64_bits: false,
            ..usual
        },
    ] {
        let mut computer = Computer::new(shape);
        computer.get().settings.reset = true;
        assert_eq!(computer.start(), Err(End::Done));
        let world = computer.get();
        assert!(world.controller.was_reset && world.controller.is_claimed());
        assert!(!world.controller.is_on && !world.controller.is_connected);
        let is_quiet = |call: &String| call != "switch_on" && call != "connect_interrupt";
        assert!(world.calls.iter().all(is_quiet), "{:?}", world.calls);
    }
}

/// "3 | The program cannot start, such as when it does not get its interrupt".
#[test]
fn something_is_missing() {
    type Change = fn(&mut Computer);
    let changes: [(&str, Change); 6] = [
        ("no interrupt", |computer| {
            computer.get().settings.interrupt = None;
        }),
        ("refused interrupt", |computer| {
            computer.get().connect = Err(abi::Error::EmptySlot);
        }),
        ("no `pci`", |computer| computer.get().has_pci = false),
        ("no registers", |computer| {
            computer.get().refuses_map = true;
        }),
        ("no message", |computer| {
            computer.get().message = Err(Error::NotAllowed.into());
        }),
        ("refused switch", |computer| {
            computer.get().switch_on = Err(Error::Gone.into());
        }),
    ];
    for (name, change) in changes {
        let mut computer = Computer::new(Shape {
            before: Before::Running,
            ..Shape::default()
        });
        change(&mut computer);
        assert_eq!(computer.start(), Err(End::CannotStart), "{name}");
    }
}

/// "All RAM for the controller is there from step 1 on".
#[test]
fn not_enough_ram() {
    let mut has_failed = false;
    for count in 0..200 {
        let mut computer = Computer::new(Shape {
            scratchpad: 40,
            ..Shape::default()
        });
        computer.refuse_after(count);
        match computer.start() {
            Ok(()) => {
                assert!(has_failed);
                return;
            }
            Err(end) => assert_eq!(end, End::CannotStart, "after {count}"),
        }
        assert_eq!(computer.get().controller.writes, 0);
        has_failed = true;
    }
    panic!("the driver asks for RAM without end");
}

/// The driver must read from the controller where everything is.
#[test]
fn registers_at_other_places() {
    let usual = Shape::default;
    for shape in [
        Shape {
            operational: 0x20,
            ..usual()
        },
        Shape {
            operational: 0x40,
            doorbells: 0x4c0,
            runtime: 0x600,
            ..usual()
        },
        Shape {
            doorbells: 0xf000,
            runtime: 0x5000,
            list: 0x9ff0,
            table: 0xe000,
            ..usual()
        },
        // The controllers of AMD and Intel put several of them into one Page.
        Shape {
            doorbells: 0x800,
            runtime: 0x1000,
            list: 0x600,
            table: 0x1800,
            ..usual()
        },
    ] {
        check(shape);
    }
}

/// "The controller has a list that says which ports these are."
#[test]
fn ports_of_usb_2_anywhere() {
    for (ports, usb2, usb3) in [
        (2, vec![(1, 2)], vec![]),
        (1, vec![(1, 1)], vec![]),
        // The controllers of some makers begin with USB 3.
        (8, vec![(5, 4)], vec![(1, 4)]),
        (26, vec![(1, 16)], vec![(17, 10)]),
        // Two parts, and a port that nobody names.
        (12, vec![(9, 2), (2, 3)], vec![(5, 4)]),
        (255, vec![(200, 56)], vec![(1, 199)]),
    ] {
        let shape = Shape {
            ports,
            usb2: usb2.clone(),
            usb3,
            ..Shape::default()
        };
        check(shape);
    }
}

#[test]
fn other_sizes_and_numbers() {
    let usual = Shape::default;
    for shape in [
        Shape {
            has_wide_contexts: true,
            ..usual()
        },
        Shape {
            has_wide_contexts: true,
            scratchpad: 33,
            takes_64_bits: false,
            ways: Ways::Msi,
            slots: 32,
            ..usual()
        },
        Shape {
            slots: 255,
            interrupters: 1_024,
            ..usual()
        },
        Shape {
            slots: 255,
            counts_down: true,
            ..usual()
        },
        Shape {
            slots: 16,
            interrupters: 1,
            ..usual()
        },
        Shape {
            slots: 4,
            ..usual()
        },
        // "It switches on the power of every port of USB 2".
        Shape {
            has_power: false,
            ..usual()
        },
        // The list can give other numbers to the speeds.
        Shape {
            speeds: Some([1, 2, 3]),
            ..usual()
        },
    ] {
        check(shape);
    }
}

/// The page does not name the case that the list gives other numbers to the speeds. A controller
/// that does so names them there, and nowhere else.
#[test]
fn other_numbers_for_the_speeds() {
    check(Shape {
        speeds: Some([3, 1, 2]),
        ..Shape::default()
    });
}

/// "If all bits of a register are 1, the controller is gone, and that also counts as broken."
#[test]
fn the_controller_is_gone_from_the_start_on() {
    for reset in [false, true] {
        for time in [0, 1, 5, 20, 60, 1_000, 20_000] {
            let mut computer = Computer::new(Shape::default());
            computer.get().settings.reset = reset;
            let now = computer.get().now;
            computer
                .get()
                .at(now + time, |world| world.controller.is_gone = true);
            let result = computer.start();
            match result {
                Err(End::Broken) => {}
                // It is only gone after the end.
                Err(End::Done) => assert!(reset && !computer.get().controller.is_gone),
                other => panic!("{time}: {other:?}"),
            }
        }
    }
}
