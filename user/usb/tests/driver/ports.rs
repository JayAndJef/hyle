//! The ports of USB 3: 1 to 4 on the usual controller on paper. 5 to 8 are for USB 2.

use crate::bus::{Device, Speed, Training, Trick};
use crate::paper::Build;
use crate::world::Computer;

const CAMERA: &str = "Hyle cannot use this device, 04a9:32b4, class 6";

/// A computer with a keyboard at port 8.
fn computer() -> Computer {
    let mut computer = Computer::new(Build::default());
    computer.plug(&[8], Device::keyboard());
    computer.wait(3_000);
    computer.log();
    computer
}

/// A camera whose connection is trained like this, one after the other.
fn camera(trainings: &[Training]) -> Device {
    let mut device = Device::camera(Speed::Super);
    device.trainings = trainings.iter().copied().collect();
    device
}

/// Returns how often the connection of port 2 was reset, and how often any port without its
/// connection, since the keyboard was ready.
fn resets(computer: &Computer) -> (usize, usize) {
    let paper = &computer.world.get().paper;
    assert!(paper.link_resets.iter().all(|(port, _)| *port == 2));
    (paper.link_resets.len(), paper.port_resets.len() - 1)
}

/// "The port trains the connection by itself." "Every speed is accepted." The paper reports the
/// numbers 4 and 5, and lists only the first of them.
#[test]
fn a_port_trains_by_itself() {
    for speed in [Speed::Super, Speed::SuperPlus] {
        for training in [None, Some(Training::Slow)] {
            let mut computer = computer();
            let mut device = Device::camera(speed);
            device.trainings.extend(training);
            computer.plug(&[2], device);
            computer.wait(600);
            assert_eq!(computer.log(), [format!("usb/1: port 2: {CAMERA}")]);
            assert_eq!(resets(&computer), (0, 0));
            computer.try_keyboard(&[8]);
        }
    }
}

/// "resets it only if it is not after 1 second"
#[test]
fn a_port_that_stays_off_is_reset_after_a_second() {
    let mut computer = computer();
    computer.plug(&[2], camera(&[Training::Half]));
    // 20 ms for the training, and 100 ms that a device must stay.
    computer.wait(1_100);
    assert_eq!(resets(&computer), (0, 0));
    computer.try_keyboard(&[8]);
    computer.wait(300);
    assert_eq!(resets(&computer), (0, 1));
    assert_eq!(computer.log(), [format!("usb/1: port 2: {CAMERA}")]);
}

/// "For the first of these there is not even an event." So the driver looks 1 second after the
/// start, and 1 second after the event of any port.
#[test]
fn a_connection_in_compliance_mode_is_reset() {
    let mut early = Computer::with(Build::default(), |world| {
        world
            .paper
            .plug(&[2], Some(camera(&[Training::Compliance])));
    });
    early.wait(980);
    assert_eq!(early.world.get().paper.link_resets.len(), 0);
    early.wait(600);
    assert_eq!(early.world.get().paper.link_resets.len(), 1);
    assert_eq!(early.log(), [format!("usb/1: port 2: {CAMERA}")]);

    let mut late = computer();
    late.plug(&[2], camera(&[Training::Compliance]));
    late.wait(5_000);
    assert_eq!(late.world.get().paper.link(2), 10);
    assert_eq!(resets(&late), (0, 0));
    // The other half of the same hole.
    late.plug(&[6], Device::keyboard());
    late.wait(990);
    assert_eq!(resets(&late), (0, 1));
    late.wait(500);
    assert_eq!(resets(&late), (1, 1));
    assert_eq!(late.log().len(), 2);
}

/// "3 times at most until something is connected there"
#[test]
fn a_connection_is_reset_3_times_at_most() {
    let mut computer = computer();
    computer.plug(&[2], camera(&[Training::Inactive; 9]));
    computer.wait(30_000);
    assert_eq!(resets(&computer), (3, 0));
    computer.plug(&[1], Device::camera(Speed::Super));
    computer.wait(5_000);
    assert_eq!(resets(&computer), (3, 0));
    computer.pull(&[2]);
    computer.wait(2_000);
    // Something is connected, so everything begins anew.
    computer.plug(&[2], Device::camera(Speed::Super));
    computer.wait(2_000);
    computer.pull(&[2]);
    computer.plug(&[2], camera(&[Training::Inactive, Training::Compliance]));
    computer.wait(10_000);
    assert_eq!(resets(&computer), (5, 0));
    assert_eq!(computer.log().len(), 3);
    // After that, nothing wakes the driver often.
    computer.calls = 0;
    computer.wait(15_000);
    assert!(computer.calls <= 11, "{} calls", computer.calls);
}

/// A port of USB 3 stays on when nobody uses its device. Otherwise it would not notice that the
/// device is pulled out.
#[test]
fn a_device_that_is_ignored_can_be_exchanged() {
    let mut computer = computer();
    let mut device = camera(&[]);
    device.always = Some(Trick::Stall);
    computer.plug(&[2], device);
    computer.wait(3_000);
    let line = "WARN usb/1: port 2: the device does not work: the controller reports the error 6";
    let lines = computer.log();
    assert!(
        lines == [line] || lines[0].contains("refuses a request"),
        "{lines:?}"
    );
    // Two attempts after the first one, and each needs a reset.
    assert_eq!(resets(&computer), (0, 2));
    computer.pull(&[2]);
    computer.plug(&[2], camera(&[]));
    computer.wait(1_000);
    assert_eq!(computer.log(), [format!("usb/1: port 2: {CAMERA}")]);
    assert_eq!(resets(&computer), (0, 2));
}

/// "If a hub is at the half for USB 3, `usb` switches this port off." "The port is switched on
/// again when its other half says that the hub is gone."
#[test]
fn a_hub_works_with_usb_2() {
    let mut computer = computer();
    for _ in 0..3 {
        computer.plug(&[2], Device::fast_hub());
        computer.plug(&[6], Device::hub(Speed::High, 4));
        computer.plug(&[6, 1], Device::keyboard());
        computer.wait(3_000);
        assert_eq!(computer.world.get().paper.link(2), 4, "it is off");
        computer.try_keyboard(&[6, 1]);
        let lines = computer.log();
        assert_eq!(lines.len(), 2, "{lines:?}");
        // Another device changes nothing.
        computer.plug(&[7], Device::keyboard());
        computer.wait(1_000);
        computer.pull(&[7]);
        computer.pull(&[6, 1]);
        computer.wait(2_000);
        assert_eq!(computer.world.get().paper.link(2), 4);
        // The port says nothing about the half that is off.
        computer.pull(&[2]);
        computer.wait(1_000);
        assert_eq!(computer.world.get().paper.link(2), 4);
        computer.pull(&[6]);
        computer.wait(1_000);
        assert_eq!(computer.world.get().paper.link(2), 5, "it is on");
        computer.plug(&[2], Device::camera(Speed::Super));
        computer.wait(1_000);
        let lines = computer.log();
        assert_eq!(lines.last(), Some(&format!("usb/1: port 2: {CAMERA}")));
        computer.pull(&[2]);
        // There are only so many lines within a minute.
        computer.wait(60_000);
    }
}

/// The controller does not say which ports belong together. So another hub that goes gives every
/// port that is off another attempt, and a hub that is still there is switched off again.
#[test]
fn another_hub_can_go_first() {
    let mut computer = computer();
    computer.plug(&[2], Device::fast_hub());
    computer.plug(&[6], Device::hub(Speed::High, 4));
    computer.plug(&[7], Device::hub(Speed::Full, 4));
    computer.wait(3_000);
    computer.log();
    computer.pull(&[7]);
    computer.wait(100);
    assert_eq!(computer.world.get().paper.link(2), 0, "it is on");
    computer.wait(2_000);
    assert_eq!(computer.world.get().paper.link(2), 4);
    assert_eq!(computer.log(), ["usb/1: port 7: gone"]);
    // The other half can go before it has said what it is.
    computer.pull(&[6]);
    computer.wait(1_000);
    assert_eq!(
        computer.world.get().paper.link(2),
        4,
        "the first half is still there"
    );
    computer.plug(&[6], Device::hub(Speed::High, 4));
    computer.wait(110);
    computer.pull(&[2]);
    computer.pull(&[6]);
    computer.wait(100);
    assert_eq!(computer.world.get().paper.link(2), 5);
}

/// A device of USB 3 can go at each moment, and another one takes its place.
#[test]
fn a_device_can_be_exchanged_at_any_moment() {
    for time in (0..700).step_by(7) {
        let mut computer = computer();
        computer.plug(&[2], camera(&[]));
        computer.wait(time);
        computer.pull(&[2]);
        computer.wait(time % 5);
        computer.plug(&[2], Device::camera(Speed::SuperPlus));
        computer.wait(1_000);
        let lines = computer.log();
        assert_eq!(
            lines.last(),
            Some(&format!("usb/1: port 2: {CAMERA}")),
            "{time}"
        );
        assert_eq!(resets(&computer), (0, 0), "{time}");
        computer.try_keyboard(&[8]);
    }
}

/// A connection can also fail after it has worked.
#[test]
fn a_connection_can_fail_later() {
    let mut computer = computer();
    computer.plug(&[2], camera(&[]));
    computer.wait(1_000);
    computer.log();
    for time in 1..=5 {
        computer.world.get().paper.break_link(2);
        computer.wait(1_500);
        assert_eq!(resets(&computer), (time, 0));
        assert_eq!(computer.log().len(), 1);
    }
}
