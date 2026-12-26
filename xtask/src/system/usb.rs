//! The same system with keyboards on USB, which come and go while it runs.
//!
//! QEMU gives every key to the keyboard that was plugged in last. So a key that arrives shows
//! which one works.

use std::thread;
use std::time::Duration;

use super::{COMMAND, PROMPT, Part, Person, START, check, four_terminals, go_through, typing};
use crate::Result;
use crate::control::USB_PAUSE;
use crate::qemu::{self, Build, Image, Iommu, Machine};
use crate::run::work_dir;

/// How long a new device may take until it works: `docs/spec/usb.md` begins with 100 ms, and a
/// hub needs that for itself first.
const NEW_DEVICE: Duration = Duration::from_secs(5);

/// How long a key is held down.
const HELD: Duration = Duration::from_millis(1_500);

/// How often a key may come in that time: at once, after 500 ms, and then every 40 ms. That is 26
/// times, but a busy computer can miss some.
const REPEATED: std::ops::RangeInclusive<usize> = 12..=28;

/// A controller that sends its interrupts with MSI-X, as QEMU does it without further words.
const CONTROLLER: &str = "qemu-xhci,id=usb";

/// The same one with MSI alone, as in most real computers.
const WITH_MSI: &str = "qemu-xhci,id=usb,msix=off,msi=on";

/// Uses Hyle on several computers with keyboards on USB.
///
/// # Errors
/// Says what was different from what a person expects.
pub fn test() -> Result<String> {
    // Without the old chip for keyboards, every key comes from USB.
    let first: [(&str, Part); 6] = [
        ("four terminals with a keyboard on USB", four_terminals),
        ("typing on it", typing),
        ("a key that is held down", held_key),
        ("pulling the keyboard out", unplugged),
        ("hubs", hubs),
        ("the crash of the driver", crash_of_the_driver),
    ];
    let devices = [
        "-machine",
        "i8042=off",
        "-device",
        CONTROLLER,
        "-device",
        "usb-kbd,id=first,bus=usb.0,port=1",
    ];
    use_computer(Build::Release, Iommu::Amd, &devices, &first)?;

    let second: [(&str, Part); 2] = [
        ("four terminals with two kinds of keyboards", four_terminals),
        ("one after the other", both_kinds),
    ];
    let devices = [
        "-device",
        "pcie-root-port,id=bridge,chassis=9",
        "-device",
        &format!("{WITH_MSI},bus=bridge"),
        "-device",
        "usb-kbd,id=first,bus=usb.0,port=1",
    ];
    use_computer(Build::Debug, Iommu::Intel, &devices, &second)?;

    let third: [(&str, Part); 2] = [
        ("four terminals with two controllers", four_terminals),
        ("devices that Hyle cannot use", other_devices),
    ];
    let devices = [
        "-machine",
        "i8042=off",
        "-device",
        CONTROLLER,
        "-device",
        "nec-usb-xhci,id=other",
        "-device",
        "usb-tablet,bus=usb.0,port=1",
        "-device",
        "usb-kbd,id=first,bus=other.0,port=2",
    ];
    use_computer(Build::Release, Iommu::None, &devices, &third)?;
    let parts = first.len() + second.len() + third.len();
    Ok(format!("3 computers, {parts} parts"))
}

/// Turns on a computer with these devices, goes through parts of the test, and turns it off.
fn use_computer(
    build: Build,
    iommu: Iommu,
    devices: &[&str],
    parts: &[(&str, Part)],
) -> Result<String> {
    go_through(start(build, iommu, devices)?, parts)
}

/// Turns on a computer with these devices, one of which is a keyboard on USB, and waits for the
/// first prompt.
///
/// # Errors
/// Fails if there is none in time, or if the keyboard does not work.
pub fn start(build: Build, iommu: Iommu, devices: &[&str]) -> Result<Person> {
    let socket = work_dir()?.join("qemu.sock");
    let iso = qemu::build_iso(Image::SystemWithProbe, build)?;
    let machine = Machine::start_from_disc(&iso, &socket, iommu, &[], devices)?;
    let mut person = Person::sit_down(machine, iommu, &[], &socket)?;
    person.control.pause = USB_PAUSE;
    person.wait_for("the first prompt", START, |rows| rows == [PROMPT])?;
    // A key that comes before the keyboard is ready is lost.
    wait_for_log(&mut person, "a keyboard, ", 1)?;
    Ok(person)
}

/// Waits until the log has this text so many times.
pub fn wait_for_log(person: &mut Person, text: &str, count: usize) -> Result {
    let start = std::time::Instant::now();
    loop {
        let serial = person.machine.serial()?;
        if serial.matches(text).count() >= count {
            return Ok(());
        }
        if start.elapsed() > NEW_DEVICE {
            return Err(format!(
                "not {count} times in the log within {NEW_DEVICE:?}: {text:?}. The log:\n{serial}"
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Returns how the driver names a port of QEMU. The controllers there have 4 ports for USB 3
/// first, and then those for USB 2, which the keyboards and hubs use.
fn in_log(port: &str) -> Result<String> {
    let (first, rest) = port.split_at(1);
    let first: u8 = first.parse().map_err(|e| format!("port {port}: {e}"))?;
    Ok(format!("port {}{rest}", first + 4))
}

/// Returns how often the log has this text.
pub fn count(person: &Person, text: &str) -> Result<usize> {
    Ok(person.machine.serial()?.matches(text).count())
}

/// Plugs in a keyboard, and waits until it works.
fn plug_keyboard(person: &mut Person, name: &str, port: &str) -> Result {
    let line = format!("{}: a keyboard, ", in_log(port)?);
    let before = count(person, &line)?;
    person.control.plug("usb-kbd", name, "usb", port)?;
    wait_for_log(person, &line, before + 1)
}

/// Pulls out a device, and waits until the driver has noticed.
fn pull_out(person: &mut Person, name: &str, port: &str) -> Result {
    let line = format!("{}: gone", in_log(port)?);
    let before = count(person, &line)?;
    person.control.pull_out(name)?;
    wait_for_log(person, &line, before + 1)
}

/// A key comes again while it is held down, and stops as soon as it is let go.
fn held_key(person: &mut Person) -> Result {
    person.expect("echo ready", &["ready"])?;
    person.control.hold("x", HELD)?;
    thread::sleep(Duration::from_millis(300));
    let rows = person.look()?;
    let typed = rows.last().map_or(0, |row| row.matches('x').count());
    check(
        REPEATED.contains(&typed),
        "a key that was held down has come too often or too seldom",
        &rows,
    )?;
    thread::sleep(Duration::from_millis(300));
    let later = person.look()?;
    check(later == rows, "the key still comes", &later)?;
    person.control.press(&["ctrl", "c"])
}

/// A key that is held down while the keyboard is pulled out counts as let go. A new keyboard works
/// at the same port and at another one.
fn unplugged(person: &mut Person) -> Result {
    person.expect("echo ready", &["ready"])?;
    let gone = &format!("{}: gone", in_log("1")?);
    let before = count(person, gone)?;
    // Both keys are still down when the keyboard is gone. So the letter would go on to come, and all
    // others would be large ones.
    for key in ["shift", "a"] {
        person.control.send_key(key, true)?;
    }
    pull_out(person, "first", "1")?;
    for key in ["a", "shift"] {
        person.control.send_key(key, false)?;
    }
    check(count(person, gone)? == before + 1, "gone twice", &[])?;
    for (name, port) in [("second", "1"), ("third", "3")] {
        plug_keyboard(person, name, port)?;
        person.control.press(&["ctrl", "c"])?;
        person.expect(&format!("echo {name}"), &[name])?;
        pull_out(person, name, port)?;
    }
    plug_keyboard(person, "first", "1")
}

/// Keyboards behind one hub and behind two. If the first hub is gone, everything behind it is too.
fn hubs(person: &mut Person) -> Result {
    person.control.plug("usb-hub", "hub", "usb", "2")?;
    wait_for_log(
        person,
        &format!("{}: a hub with 8 ports, ", in_log("2")?),
        1,
    )?;
    plug_keyboard(person, "near", "2.5")?;
    person.expect("echo near", &["near"])?;
    person.control.plug("usb-hub", "inner", "usb", "2.1")?;
    wait_for_log(
        person,
        &format!("{}: a hub with 8 ports, ", in_log("2.1")?),
        1,
    )?;
    plug_keyboard(person, "far", "2.1.8")?;
    person.expect("echo far", &["far"])?;
    pull_out(person, "far", "2.1.8")?;
    person.expect("echo near again", &["near again"])?;
    pull_out(person, "hub", "2")?;
    // The one that is still there has not noticed anything.
    person.expect("echo first", &["first"])?;
    // And the port works again.
    person.control.plug("usb-hub", "hub", "usb", "2")?;
    plug_keyboard(person, "near", "2.5")?;
    person.expect("echo near", &["near"])?;
    pull_out(person, "near", "2.5")
}

/// The driver crashes, `init` starts it again, and the same keyboard works. Nothing else restarts.
fn crash_of_the_driver(person: &mut Person) -> Result {
    person.expect("echo before", &["before"])?;
    let works = "a keyboard, ";
    let before = count(person, works)?;
    // Only the image for this test has this key.
    person.control.press(&["ctrl", "alt", "shift", "f12"])?;
    wait_for_log(person, works, before + 1)?;
    check(
        person.machine.serial()?.contains("init: usb/1 has "),
        "the log does not say that the driver has ended",
        &[],
    )?;
    let rows = person.look()?;
    check(
        rows.iter().any(|row| row == "before"),
        "the screen has changed",
        &rows,
    )?;
    person.expect("echo after", &["after"])
}

/// The keyboard on USB takes the keys until it is gone. Then the old one gets them.
fn both_kinds(person: &mut Person) -> Result {
    person.expect("echo usb", &["usb"])?;
    pull_out(person, "first", "1")?;
    person.expect("echo old", &["old"])?;
    plug_keyboard(person, "second", "4")?;
    person.expect("echo usb again", &["usb again"])
}

/// Both controllers have a driver, and the log names a device that is no keyboard.
fn other_devices(person: &mut Person) -> Result {
    person.expect("echo two", &["two"])?;
    person.expect("ps | grep usb | wc -l", &["2"])?;
    let serial = person.machine.serial()?;
    let is_named =
        |line: &str| line.contains(": Hyle cannot use this device, ") && line.ends_with("class 3");
    check(
        serial.lines().any(is_named),
        "the log does not name the other device",
        &[serial],
    )?;
    person
        .wait_for("the prompt", COMMAND, super::is_waiting)
        .map(drop)
}
