//! How the driver ends, what it writes to the log, and its settings.

use usb::{End, Mistake, Settings};

use crate::bus::{Device, Speed};
use crate::controller::Shape;
use crate::world::Computer;

/// "The controller has not stopped or not answered in time, or says that it is broken".
#[test]
fn a_controller_that_breaks() {
    type Break = fn(&mut crate::world::World);
    let breaks: [Break; 3] = [
        |world| world.controller.break_down(true),
        |world| world.controller.break_down(false),
        // "If all bits of a register are 1, the controller is gone".
        |world| world.controller.is_gone = true,
    ];
    for (number, happens) in breaks.into_iter().enumerate() {
        // While somebody types, while a device gets ready, and after a while.
        for time in [30, 130, 205, 270, 900, 5_000] {
            let mut computer = Computer::new(Shape::default());
            computer.plug(&[1], Device::keyboard());
            computer.start().unwrap();
            let now = computer.get().now;
            computer.get().at(now + time * 1_000, happens);
            let mut result = computer.try_run(6_000);
            if result.is_ok() {
                // It does not interrupt for that (xHCI 4.10.2.6 and 4.24.1), so the driver sees it
                // when something else wakes it.
                computer.get().signals.interrupt = true;
                result = computer.try_run(10);
            }
            assert_eq!(result, Err(End::Broken), "{number} after {time} ms");
        }
    }
}

#[test]
fn the_codes_of_the_ends() {
    let codes = [End::Done, End::Broken, End::Unusable, End::CannotStart].map(End::code);
    assert_eq!(codes, [0, 1, 2, 3]);
}

/// "A device can come and go without end. So `usb` writes at most 20 lines within a minute, apart
/// from the last one of the table. Then it writes once that it leaves out the others."
#[test]
fn a_device_that_comes_and_goes_without_end() {
    let mut computer = Computer::started();
    let mut all = Vec::new();
    for _ in 0..200 {
        computer.plug(&[3], Device::keyboard());
        computer.run(600);
        computer.pull(&[3]);
        computer.run(150);
        all.append(&mut computer.get().lines);
    }
    let is_usual = |line: &str| line.starts_with("usb/1: port 3: ");
    let usual: Vec<_> = all.iter().filter(|line| is_usual(&line.1)).collect();
    let others: Vec<_> = all.iter().filter(|line| !is_usual(&line.1)).collect();
    // 200 rounds take 150 seconds.
    assert!((40..=80).contains(&usual.len()), "{}", usual.len());
    assert!((1..=4).contains(&others.len()), "{others:?}");
    let minute = 60_000_000;
    for (time, _) in &usual {
        let near = usual
            .iter()
            .filter(|line| (*time..time + minute).contains(&line.0));
        assert!(near.count() <= 40, "in no minute more than twice 20");
    }
    let first = all.iter().filter(|line| line.0 < all[0].0 + minute);
    assert!(first.count() <= 21);

    // The end is always written.
    computer.get().controller.break_down(true);
    computer.get().signals.interrupt = true;
    assert_eq!(computer.try_run(100), Err(End::Broken));
}

/// Nothing happens for an hour, and then everything still works.
#[test]
fn a_quiet_hour() {
    let mut computer = Computer::started();
    computer.plug(&[1], Device::keyboard());
    computer.plug(&[2], Device::hub(Speed::High, 4));
    computer.run(3_000);
    computer.lines();
    computer.run(3_600_000);
    assert_eq!(computer.lines(), Vec::<String>::new());
    assert_eq!(computer.keys(), []);
    computer.check_keyboard(&[1]);
    computer.plug(&[2, 4], Device::keyboard());
    computer.run(1_500);
    computer.check_keyboard(&[2, 4]);
}

/// The table "Settings" of the page.
#[test]
fn the_settings() {
    fn read<'a>(words: &[&'a str]) -> (Settings, Vec<Mistake<'a>>) {
        let mut mistakes = Vec::new();
        let settings = Settings::read(words.iter().copied(), |mistake| mistakes.push(mistake));
        (settings, mistakes)
    }
    let built_in = Settings {
        interrupt: None,
        number: 1,
        reset: false,
        disks: false,
    };
    assert_eq!(read(&[]), (built_in, vec![]));
    let all = Settings {
        interrupt: Some(175),
        number: 8,
        reset: true,
        disks: true,
    };
    assert_eq!(
        read(&["reset=yes", "number=8", "disks=yes", "interrupt=175"]),
        (all, vec![])
    );
    let first = Settings {
        interrupt: Some(128),
        ..built_in
    };
    assert_eq!(
        read(&["interrupt=128", "number=1", "reset=no", "disks=no"]),
        (first, vec![])
    );
    for word in [
        "interrupt=127",
        "interrupt=176",
        "interrupt=",
        "interrupt=0x80",
        "interrupt=+130",
        "interrupt=99999999999999999999999",
        "number=0",
        "number=9",
        "number=a",
        "reset=maybe",
        "reset=",
        "disks=maybe",
        "disks=",
    ] {
        assert_eq!(read(&[word]), (built_in, vec![Mistake::WrongValue(word)]));
    }
    for word in ["color=red", "reset", "Reset=yes", "=1"] {
        assert_eq!(read(&[word]), (built_in, vec![Mistake::Unknown(word)]));
    }
}
