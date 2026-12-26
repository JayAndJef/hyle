//! The same system with `/home` on a USB stick.
//!
//! After each computer, the host compares every byte outside of Hyle's partition with a copy from
//! before. If Hyle must not use the stick at all, that is every byte.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use super::nvme::{after_copying, cut_while_copying, disc, restart_with_x};
use super::usb::wait_for_log;
use super::{
    COMMAND, KEPT, Part, Person, after_a_cut, check, check_from_outside, editing, files,
    four_terminals, go_through, in_ram, is_waiting,
};
use crate::Result;
use crate::fat_stick::{FatStick, Plan, Table};
use crate::qemu::{self, Build, Disk, Image, Iommu, Kind, Machine, Slot};
use crate::real_disk::RealDisk;
use crate::run::work_dir;
use crate::{disk, laptop, stick_image};

/// The size of a file that takes long enough to copy that something can happen meanwhile.
const LONG: usize = 24 << 20;

/// What `stick-disk` writes when it has found `/home`.
const FOUND: &str = "stick-disk: /home is on the stick ";

/// What it writes when the stick is gone.
const GONE: &str = "stick-disk: the stick with /home is gone";

/// Uses Hyle on several computers with `/home` on a stick.
///
/// # Errors
/// Says what was different from what a person expects, or which byte has changed.
pub fn test() -> Result<String> {
    let started_from = started_from_the_stick().map_err(|e| format!("a start from it: {e}"))?;
    let named = named_in_the_settings().map_err(|e| format!("a named stick: {e}"))?;
    let image = image_of_a_user().map_err(|e| format!("the image for a stick: {e}"))?;
    let refused = sticks_that_are_not_for_hyle().map_err(|e| format!("a wrong stick: {e}"))?;
    Ok(format!(
        "{} computers, no byte outside of the partition has changed",
        started_from + named + image + refused
    ))
}

/// Hyle starts from the EFI partition of the stick. Two other sticks are there too: one that
/// belongs to another Hyle, and one with photos. Returns how many computers there were, as the
/// next two do.
fn started_from_the_stick() -> Result<usize> {
    let built = qemu::build_files(Image::SystemWithProbe, Build::Release)?;
    let efi = laptop::build_first("home-stick", &built)?;
    let path = work_dir()?.join("home-stick.img");
    let stick = RealDisk::make(&path, 512, Some(&efi), &[])?;
    let other = RealDisk::make(&work_dir()?.join("home-other.img"), 512, None, &[])?;
    let plan = Plan {
        table: Table::Mbr("c"),
        size: 64,
        fat: "32",
        sector: 512,
    };
    let photos = [("photo.txt", &b"a photo\n"[..])];
    let photos = FatStick::make(&work_dir()?.join("home-photos.img"), plan, &photos)?;

    let first: [(&str, Part); 6] = [
        ("four terminals", four_terminals),
        ("the log", what_the_log_says),
        ("files", files),
        ("another stick", beside_another_stick),
        ("restart", |person| {
            person.expect(&format!("echo {KEPT} > kept"), &[])?;
            restart_with_x(person)
        }),
        ("editing", editing),
    ];
    let sticks = [
        usb(&other.path, 512),
        usb(&stick.path, 512),
        usb(&photos.path, 512),
    ];
    use_computer(None, Iommu::Amd, &sticks, &first)?;
    stick.check_others()?;
    other.check_all()?;

    // The computer was turned off without a warning.
    let second: [(&str, Part); 1] = [("after the power was cut", after_a_cut)];
    use_computer(None, Iommu::Intel, &[usb(&stick.path, 512)], &second)?;
    stick.check_others()?;
    stick.extract(&path.with_extension("home"))?;
    check_from_outside(&path.with_extension("home"))?;
    Ok(2)
}

/// The log says where `/home` is, and `stick-disk` has nothing to complain about.
fn what_the_log_says(person: &mut Person) -> Result {
    wait_for_log(person, FOUND, 1)?;
    let serial = person.machine.serial()?;
    let is_quiet = !serial.contains("WARN stick-disk") && !serial.contains("ERROR stick-disk");
    check(
        is_quiet,
        "there is a warning about a usual stick",
        &[serial],
    )
}

/// Both sticks work at the same time.
fn beside_another_stick(person: &mut Person) -> Result {
    wait_for_log(person, "stick: /usb is a stick with ", 1)?;
    person.expect("cat /usb/photo.txt", &["a photo"])?;
    person.expect("cp /usb/photo.txt p; cat p; rm p", &["a photo"])
}

/// Hyle starts from a disc, and `system.conf` names the partition. The sectors have 4,096 bytes.
fn named_in_the_settings() -> Result<usize> {
    let long = disk::noise(LONG);
    let kept = format!("{KEPT}\n");
    let files: [(&str, &[u8]); 2] = [("kept", kept.as_bytes()), ("long", &long)];
    let path = work_dir()?.join("home-named.img");
    let stick = RealDisk::make(&path, 4_096, None, &files)?;
    let sticks = [usb(&stick.path, 4_096)];

    let iso = disc(Build::Debug, true)?;
    let first: [(&str, Part); 2] = [
        ("the start with a named partition", four_terminals),
        ("a cut while files are copied", cut_while_copying),
    ];
    use_computer(Some(&iso), Iommu::None, &sticks, &first)?;
    stick.check_others()?;

    let iso = disc(Build::Release, true)?;
    let second: [(&str, Part); 2] = [
        ("after a cut while files were copied", after_copying),
        ("pulling it out", pulled_out),
    ];
    use_computer(Some(&iso), Iommu::Amd, &sticks, &second)?;
    stick.check_others()?;

    let third: [(&str, Part); 1] = [("after it was pulled out", |person| {
        person.wait_for_start()?;
        person.expect("cat kept new", &[KEPT, "new"])
    })];
    use_computer(Some(&iso), Iommu::Amd, &sticks, &third)?;
    stick.check_others()?;
    let found = stick.files()?;
    for (name, contents) in files {
        let is_same = found
            .iter()
            .any(|(other, found)| other == name && found.as_deref() == Some(contents));
        check(
            is_same,
            "a file has changed that nobody wrote",
            &[name.to_owned()],
        )?;
    }
    Ok(3)
}

/// Somebody pulls the stick out while files are copied, and plugs it in again. Its files stay
/// away, and everything else goes on.
fn pulled_out(person: &mut Person) -> Result {
    cut_while_copying(person)?;
    person.control.pull_out("disk0-stick")?;
    wait_for_log(person, GONE, 1)?;
    person.wait_for("the prompt again", COMMAND, is_waiting)?;
    has_failed(person, "cat kept")?;
    has_failed(person, "echo x > x")?;
    // In a folder that is gone, no program can begin. Everywhere else, all goes on.
    let printed = run_in_the_root(person, "cd /; ls /bin | grep shut")?;
    check(
        printed == ["shutdown"],
        "programs do not run any more",
        &printed,
    )?;

    person.control.plug_stick("disk0", "usb", "1", 4_096)?;
    // Long enough for the driver and for `stick`, which find nothing for them on it.
    thread::sleep(Duration::from_secs(3));
    let printed = run_in_the_root(person, "echo x > /home/x; echo $?")?;
    let is_failed = printed.last().is_some_and(|row| row == "1");
    check(is_failed, "this works without the stick", &printed)?;
    let serial = person.machine.serial()?;
    let found = serial.matches(FOUND).count();
    check(found == 1, "a stick came back as /home", &[serial])
}

/// Runs a line after which the shell is in `/`, and returns what it prints.
fn run_in_the_root(person: &mut Person, line: &str) -> Result<Vec<String>> {
    person.control.type_text(line)?;
    let typed = person.wait_for("the typed line", COMMAND, |rows| {
        rows.last().is_some_and(|row| row.ends_with(line))
    })?;
    let typed = typed.len();
    person.control.press(&["ret"])?;
    let rows = person.wait_for("the prompt in `/`", COMMAND, |rows| {
        rows.len() > typed && rows.last().is_some_and(|row| row == "/$")
    })?;
    Ok(rows[typed..rows.len() - 1].to_vec())
}

/// Checks that a line fails, whatever it prints.
fn has_failed(person: &mut Person, line: &str) -> Result {
    let printed = person.run(&format!("{line}; echo $?"))?;
    // 1 if the command itself fails, and 126 if it cannot begin in a folder that is gone.
    let is_failed = printed.last().is_some_and(|row| row == "1" || row == "126");
    check(is_failed, "this works without the stick", &printed)
}

/// The image that `cargo xtask stick` makes, as a user would start it.
fn image_of_a_user() -> Result<usize> {
    let built = qemu::build_files(Image::System, Build::Release)?;
    let path = stick_image::make("home-image", &built, stick_image::SMALLEST)?;
    let sticks = [usb(&path, 512)];
    let first: [(&str, Part); 1] = [("the first start", |person| {
        person.wait_for_start()?;
        person.expect("ls; echo mine > a; cat a", &["mine"])
    })];
    use_computer(None, Iommu::Amd, &sticks, &first)?;
    let second: [(&str, Part); 1] = [("the second start", |person| {
        person.wait_for_start()?;
        person.expect("ls; cat a", &["a", "mine"])
    })];
    use_computer(None, Iommu::Intel, &sticks, &second)?;
    Ok(2)
}

/// Sticks that Hyle must leave alone. There is a shell each time, with files in RAM.
fn sticks_that_are_not_for_hyle() -> Result<usize> {
    let path = work_dir()?.join("home-foreign.img");
    let stick = RealDisk::make(&path, 512, None, &[("a", b"1")])?;
    let twin = stick.duplicate(&work_dir()?.join("home-twin.img"))?;
    let named = disc(Build::Release, true)?;
    let not_named = disc(Build::Release, false)?;
    let one = [usb(&stick.path, 512)];
    let both = [usb(&stick.path, 512), usb(&twin.path, 512)];

    let parts: [(&str, Part); 1] = [("a stick that nobody has named", |person| {
        in_ram(person, "stick-disk: no stick has a partition for /home")
    })];
    use_computer(Some(&not_named), Iommu::Amd, &one, &parts)?;
    stick.check_all()?;

    let parts: [(&str, Part); 1] = [("a stick and its copy", |person| {
        in_ram(person, "stick-disk: two sticks fit")
    })];
    use_computer(Some(&named), Iommu::Amd, &both, &parts)?;
    stick.check_all()?;
    twin.check_all()?;

    stick.take_mark_off()?;
    let parts: [(&str, Part); 1] = [("a named partition of another system", |person| {
        in_ram(person, "stick-disk: no stick has a partition for /home")
    })];
    use_computer(Some(&named), Iommu::Amd, &one, &parts)?;
    stick.check_all()?;
    Ok(3)
}

/// Returns a stick as a part of a computer.
const fn usb(path: &Path, sector: u64) -> Disk<'_> {
    Disk {
        path,
        slot: Slot::FirstBus,
        kind: Kind::Usb { sector },
    }
}

/// Turns on a computer that starts from this disc, or without one from a stick. Goes through parts
/// of the test, and turns it off without a warning.
fn use_computer(
    disc: Option<&Path>,
    iommu: Iommu,
    sticks: &[Disk],
    parts: &[(&str, Part)],
) -> Result {
    let socket = work_dir()?.join("qemu.sock");
    let machine = match disc {
        Some(iso) => Machine::start_from_disc(iso, &socket, iommu, sticks, &[]),
        None => Machine::start_from_disk(&socket, iommu, sticks),
    }?;
    let person = Person::sit_down(machine, iommu, sticks, &socket)?;
    let serial = go_through(person, parts)?;
    fs::write(work_dir()?.join("home-stick-serial.log"), &serial)
        .map_err(|e| format!("cannot write the log: {e}"))
}
