//! The same system with USB sticks that Linux has made.
//!
//! After each stick, the host looks at it: `fsck.fat` must find no mistake, the files must be what
//! they should be, and nothing outside of the file system may have changed.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use super::usb::{count, start, wait_for_log};
use super::{COMMAND, Person, check, is_waiting};
use crate::Result;
use crate::disk;
use crate::fat_stick::{FatStick, Plan, Table};
use crate::qemu::{Build, Iommu};
use crate::run::work_dir;

/// The size of a file that takes a while to copy.
const LONG: usize = 3 << 20;

/// How many bytes each second go to or from the slow stick.
const SLOW: u64 = 400_000;

/// How long Hyle copies to it before somebody pulls it out.
const COPYING: Duration = Duration::from_secs(2);

/// How long a small command may take in another terminal meanwhile. Copying needs much longer.
const NOT_HELD_UP: Duration = Duration::from_secs(1);

/// How long after the last change a stick counts as clean. `docs/spec/stick.md` says 1 second.
const CLEAN: Duration = Duration::from_millis(2_500);

/// The text in a file that Linux has written.
const FROM_LINUX: &[u8] = b"from Linux\n";

/// Uses Hyle on several computers with sticks.
///
/// # Errors
/// Says what was different from what a person expects, or what is wrong on a stick.
pub fn test() -> Result<String> {
    let long = disk::noise(LONG);
    let sticks = [
        usual_stick(&long).map_err(|e| format!("a usual stick: {e}"))?,
        other_kinds(&long).map_err(|e| format!("other kinds of sticks: {e}"))?,
        unusable().map_err(|e| format!("sticks that cannot be used or written: {e}"))?,
    ];
    Ok(format!(
        "3 computers, {} sticks, and `fsck.fat` finds no mistake",
        sticks.iter().sum::<usize>()
    ))
}

/// Makes a stick in a file with this name.
fn make(name: &str, table: Table, fat: &'static str, files: &[(&str, &[u8])]) -> Result<FatStick> {
    let plan = Plan {
        table,
        size: if fat == "32" { 64 } else { 24 },
        fat,
        sector: 512,
    };
    FatStick::make(&work_dir()?.join(format!("stick-{name}.img")), plan, files)
}

/// Returns the argument for QEMU's `-blockdev` that opens this file, but plugs nothing in.
fn node(name: &str, path: &Path) -> String {
    let path = path.display();
    format!("driver=raw,node-name={name},file.driver=file,file.filename={path}")
}

/// The arguments for a computer whose only keyboard is on USB, with these nodes.
fn computer<'a>(controller: &'a str, nodes: &[&'a str]) -> Vec<&'a str> {
    let mut arguments = vec![
        "-machine",
        "i8042=off",
        "-device",
        controller,
        "-device",
        "usb-kbd,id=first,bus=usb.0,port=1",
    ];
    for node in nodes {
        arguments.extend(["-blockdev", node]);
    }
    arguments
}

/// Plugs in a stick, and waits until its files are there.
fn plug(person: &mut Person, name: &str, port: &str, stick: &FatStick) -> Result {
    let works = "stick: /usb is a stick with ";
    let before = count(person, works)?;
    person.control.plug_stick(name, "usb", port, stick.sector)?;
    wait_for_log(person, works, before + 1)
}

/// Pulls out a stick, and waits until its files are gone.
fn pull(person: &mut Person, name: &str) -> Result {
    let gone = "stick: /usb is gone";
    let before = count(person, gone)?;
    person.control.pull_out(&format!("{name}-stick"))?;
    wait_for_log(person, gone, before + 1)
}

/// A stick with FAT32 and an old table, as they are sold. It is written, pulled out as soon as the
/// last command has ended, and used again after a crash of the driver.
fn usual_stick(long: &[u8]) -> Result<usize> {
    let files: [(&str, &[u8]); 3] = [
        ("readme.txt", FROM_LINUX),
        ("Photos/A long name with spaces.jpg", b"1"),
        ("long", long),
    ];
    let stick = make("usual", Table::Mbr("c"), "32", &files)?;
    let nodes = [node("usual", &stick.path)];
    let devices = computer("qemu-xhci,id=usb", &[&nodes[0]]);
    let mut person = start(Build::Release, Iommu::Amd, &devices)?;
    let person = &mut person;

    no_stick(person)?;
    plug(person, "usual", "2", &stick)?;
    for (line, rows) in [
        ("ls /", &["bin  home  tmp  usb"][..]),
        ("cat /usb/readme.txt", &["from Linux"]),
        ("cat /usb/README.TXT", &["from Linux"]),
        ("ls /usb/photos", &["A long name with spaces.jpg"]),
        (
            "mkdir /usb/New && echo one > /usb/new/x; cat /usb/New/X",
            &["one"],
        ),
        ("echo two >> /usb/new/X; cat < /usb/new/x", &["one", "two"]),
        ("cp /usb/long /usb/new/copy; echo $?", &["0"]),
        ("mv /usb/new/x /usb/new/Y; ls /usb/new", &["Y  copy"]),
        ("cp -r /usb/new /home/new; ls new", &["Y  copy"]),
        (
            "cp /home/new/copy /usb/back; rm -r new /usb/photos; echo $?",
            &["0"],
        ),
    ] {
        person.expect(line, rows)?;
    }
    // Whoever sees the prompt may pull out the stick.
    pull(person, "usual")?;
    no_stick(person)?;
    let expected: [(&str, Option<&[u8]>); 7] = [
        ("readme.txt", Some(FROM_LINUX)),
        ("Photos/A long name with spaces.jpg", None),
        ("New/Y", Some(b"one\ntwo\n")),
        ("New/x", None),
        ("New/copy", Some(long)),
        ("long", Some(long)),
        ("back", Some(long)),
    ];
    let system = stick.take_out()?;
    system.expect(&expected)?;
    system.repair()?;
    system.expect(&expected)?;
    stick.put_back(&system)?;

    // The same one again, and this time with a moment of peace after each change.
    plug(person, "usual", "3", &stick)?;
    person.expect("rm /usb/back /usb/new/copy; ls /usb/new", &["Y"])?;
    thread::sleep(CLEAN);
    let works = "stick: /usb is a stick with ";
    let before = count(person, works)?;
    person.control.press(&["ctrl", "alt", "shift", "f12"])?;
    wait_for_log(person, works, before + 1)?;
    person.expect(
        "cat /usb/readme.txt > /usb/after; cat /usb/after",
        &["from Linux"],
    )?;
    thread::sleep(CLEAN);
    pull(person, "usual")?;
    check(
        count(person, "WARN stick: ")? == 0,
        "a clean stick was called unclean",
        &[],
    )?;
    let system = stick.take_out()?;
    system.expect(&[
        ("after", Some(FROM_LINUX)),
        ("back", None),
        ("long", Some(long)),
    ])?;
    system.check()?;
    stick.check_around()?;
    Ok(1)
}

/// Checks that `/usb` is not there, and that nothing can be written to it.
fn no_stick(person: &mut Person) -> Result {
    person.expect("ls /", &["bin  home  tmp"])?;
    let printed = person.run("echo x > /usb/x; echo $?; mkdir /usb; echo $?")?;
    let failed = printed.iter().filter(|row| *row == "1").count();
    check(
        failed == 2,
        "something was written without a stick",
        &printed,
    )?;
    person.expect("ls /", &["bin  home  tmp"])
}

/// A new table and large sectors at a controller without USB 3, then a slow stick without a table
/// behind a hub, which somebody pulls out while a file is copied to it.
fn other_kinds(long: &[u8]) -> Result<usize> {
    let files: [(&str, &[u8]); 2] = [("readme.txt", FROM_LINUX), ("long", long)];
    let plan = Plan {
        table: Table::Gpt,
        size: 300,
        fat: "32",
        sector: 4_096,
    };
    let large = FatStick::make(&work_dir()?.join("stick-large.img"), plan, &files)?;
    let slow = make("slow", Table::None, "16", &files)?;
    let nodes = [
        node("large", &large.path),
        node("behind", &slow.path),
        "driver=throttle,node-name=slow,throttle-group=brake,file=behind".to_owned(),
    ];
    let brake = format!("throttle-group,id=brake,x-bps-total={SLOW}");
    let mut devices = vec!["-object", &*brake];
    devices.extend(computer(
        "qemu-xhci,id=usb,p3=0,msix=off,msi=on",
        &[&nodes[0], &nodes[1], &nodes[2]],
    ));
    let mut person = start(Build::Debug, Iommu::Intel, &devices)?;
    let person = &mut person;

    plug(person, "large", "2", &large)?;
    person.expect(
        "cp /usb/long /usb/copy; cat /usb/readme.txt > /usb/b; ls /usb",
        &["b  copy  long  readme.txt"],
    )?;
    thread::sleep(CLEAN);
    pull(person, "large")?;
    let system = large.take_out()?;
    system.check()?;
    system.expect(&[("copy", Some(long)), ("b", Some(FROM_LINUX))])?;
    large.check_around()?;

    person.control.plug("usb-hub", "hub", "usb", "3")?;
    wait_for_log(person, ": a hub with 8 ports, ", 1)?;
    plug(person, "slow", "3.4", &slow)?;
    person.type_line("cp /usb/long /usb/new")?;
    person.control.press(&["ret"])?;
    thread::sleep(COPYING);
    person.switch("2")?;
    person.wait_for("terminal 2", COMMAND, is_waiting)?;
    // The keys of the same controller and the files in `/home` go on.
    let line = "echo x > y; cat y; rm y";
    person.type_line(line)?;
    let since = Instant::now();
    person.control.press(&["ret"])?;
    person.wait_for("the end of a small command", COMMAND, |rows| {
        rows.len() > 2 && is_waiting(rows)
    })?;
    let took = since.elapsed();
    check(
        took < NOT_HELD_UP,
        &format!("a slow stick has held up another terminal for {took:?}"),
        &[],
    )?;
    person.switch("1")?;
    let rows = person.look()?;
    check(
        !is_waiting(&rows),
        "the copy was too fast for this test",
        &rows,
    )?;
    pull(person, "slow")?;
    let rows = person.wait_for("the end of the copy", COMMAND, is_waiting)?;
    let says_why = rows
        .iter()
        .any(|row| row.starts_with("cp: ") && row.contains("does not work"));
    check(says_why, "`cp` does not say that it has failed", &rows)?;
    person.expect("echo alive; ls /", &["alive", "bin  home  tmp"])?;
    // Only the copy may be harmed, before and after a repair.
    let system = slow.take_out()?;
    system.expect(&[("readme.txt", Some(FROM_LINUX)), ("long", Some(long))])?;
    system.repair()?;
    system.expect(&[("readme.txt", Some(FROM_LINUX)), ("long", Some(long))])?;
    system.check()?;
    slow.check_around()?;
    Ok(2)
}

/// A stick without a file system that Hyle knows, and one that is protected against writing. Not a
/// byte of them may change.
fn unusable() -> Result<usize> {
    let foreign = make("foreign", Table::Mbr("7"), "16", &[("a", b"1")])?;
    let protected = make("protected", Table::Mbr("6"), "16", &[("a", b"1\n")])?;
    let nodes = [
        node("foreign", &foreign.path),
        node("protected", &protected.path) + ",read-only=on",
    ];
    let devices = computer("nec-usb-xhci,id=usb", &[&nodes[0], &nodes[1]]);
    let mut person = start(Build::Release, Iommu::None, &devices)?;
    let person = &mut person;
    let read = |stick: &FatStick| {
        std::fs::read(&stick.path).map_err(|e| format!("cannot read a stick: {e}"))
    };
    let before = [read(&foreign)?, read(&protected)?];

    person
        .control
        .plug_stick("foreign", "usb", "2", foreign.sector)?;
    wait_for_log(person, "WARN stick: Hyle cannot use the stick ", 1)?;
    no_stick(person)?;
    person.control.pull_out("foreign-stick")?;
    plug(person, "protected", "2", &protected)?;
    person.expect("cat /usb/a", &["1"])?;
    let printed = person.run("echo 2 > /usb/a; echo $?; rm /usb/a; echo $?")?;
    let failed = printed.iter().filter(|row| *row == "1").count();
    check(failed == 2, "a protected stick was written", &printed)?;
    thread::sleep(CLEAN);
    pull(person, "protected")?;
    check(
        before == [read(&foreign)?, read(&protected)?],
        "a stick has changed that nobody may write",
        &[],
    )?;
    Ok(2)
}
