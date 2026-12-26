//! The same system on NVMe disks as real computers have them, where Hyle's partition is one of
//! several.
//!
//! After each computer, the host compares every byte outside of that partition with a copy from
//! before. If Hyle must not use the disk at all, that is every byte.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use super::{
    COMMAND, KEPT, Part, Person, after_a_cut, check, check_from_outside, crash_of_the_driver,
    editing, files, four_terminals, go_through, in_ram, is_waiting, limits_of_the_disk, restart,
    wrong_address,
};
use crate::Result;
use crate::qemu::{self, Build, Disk, Image, Iommu, Kind, Machine, Slot};
use crate::real_disk::{PARTITION, RealDisk};
use crate::run::work_dir;
use crate::{disk, laptop};

/// The size of a file that takes long enough to copy that the power can be cut meanwhile.
const LONG: usize = 24 << 20;

/// How long Hyle copies before that.
const COPYING: Duration = Duration::from_millis(300);

/// Where a computer finds its bootloader.
#[derive(Clone, Copy)]
enum Start<'a> {
    /// On this disc.
    Disc(&'a Path),
    /// On the first disk.
    FirstDisk,
}

/// Uses Hyle on several computers with NVMe disks.
///
/// # Errors
/// Says what was different from what a person expects, or which byte has changed.
pub fn test() -> Result<String> {
    let started_from = started_from_the_disk()?;
    let named = named_in_the_settings()?;
    let refused = disks_that_are_not_for_hyle()?;
    Ok(format!(
        "{} computers, no byte outside of the partition has changed",
        started_from + named + refused
    ))
}

/// Hyle starts from the EFI partition of the disk, and nobody has named a partition. Returns how
/// many computers there were, as the next two do.
fn started_from_the_disk() -> Result<usize> {
    let built = qemu::build_files(Image::SystemWithProbe, Build::Release)?;
    let efi = laptop::build_first("nvme-first", &built)?;
    let path = work_dir()?.join("nvme-first.img");
    let disk = RealDisk::make(&path, 512, Some(&efi), &[])?;
    // This one also has the mark, but Hyle has not started from it.
    let other = RealDisk::make(&work_dir()?.join("nvme-other.img"), 512, None, &[])?;

    let first: [(&str, Part); 7] = [
        ("four terminals", four_terminals),
        ("files", files),
        ("what the disk reaches", limits_of_the_disk),
        ("a wrong address for the disk", wrong_address),
        ("the crash of the disk's driver", crash_of_the_driver),
        ("restart", restart_with_x),
        ("editing", editing),
    ];
    let start = Start::FirstDisk;
    let disks = [
        nvme(&disk, Slot::FirstBus),
        nvme(&other, Slot::BehindBridge),
    ];
    use_computer(start, Iommu::Amd, &disks, &first)?;
    disk.check_others()?;
    other.check_all()?;

    // The computer was turned off without a warning. Now the disk is in another place.
    let second: [(&str, Part); 2] = [
        ("after the power was cut", after_a_cut),
        ("what the disk reaches there", limits_of_the_disk),
    ];
    let disks = [nvme(&disk, Slot::BehindBridge)];
    use_computer(start, Iommu::Intel, &disks, &second)?;
    disk.check_others()?;
    disk.extract(&path.with_extension("home"))?;
    check_from_outside(&path.with_extension("home"))?;
    Ok(2)
}

/// Hyle starts from a disc, and `system.conf` names the partition. The sectors have 4,096 bytes.
fn named_in_the_settings() -> Result<usize> {
    let long = disk::noise(LONG);
    let kept = format!("{KEPT}\n");
    let files: [(&str, &[u8]); 2] = [("kept", kept.as_bytes()), ("long", &long)];
    let path = work_dir()?.join("nvme-named.img");
    let disk = RealDisk::make(&path, 4_096, None, &files)?;
    let disks = [nvme(&disk, Slot::FirstBus)];

    let iso = disc(Build::Debug, true)?;
    let first: [(&str, Part); 2] = [
        ("the start with a named partition", four_terminals),
        ("a cut while files are copied", cut_while_copying),
    ];
    use_computer(Start::Disc(&iso), Iommu::None, &disks, &first)?;
    disk.check_others()?;

    let iso = disc(Build::Release, true)?;
    let second: [(&str, Part); 1] = [("after a cut while files were copied", after_copying)];
    use_computer(Start::Disc(&iso), Iommu::Amd, &disks, &second)?;
    disk.check_others()?;
    let found = disk.files()?;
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
    Ok(2)
}

/// Disks that Hyle must leave alone. There is a shell each time, with files in RAM.
fn disks_that_are_not_for_hyle() -> Result<usize> {
    let path = work_dir()?.join("nvme-foreign.img");
    let disk = RealDisk::make(&path, 512, None, &[("a", b"1")])?;
    let twin = disk.duplicate(&work_dir()?.join("nvme-twin.img"))?;
    let named = disc(Build::Release, true)?;
    let not_named = disc(Build::Release, false)?;
    let one = [nvme(&disk, Slot::FirstBus)];
    let both = [nvme(&disk, Slot::FirstBus), nvme(&twin, Slot::FirstBus)];

    let parts: [(&str, Part); 1] = [("a disk that nobody has named", |person| {
        // Our disc has a table of partitions too, and so a number of its own.
        in_ram(person, "Hyle has not started from it")
    })];
    use_computer(Start::Disc(&not_named), Iommu::Amd, &one, &parts)?;
    disk.check_all()?;

    let parts: [(&str, Part); 1] = [("a disk and its copy", |person| {
        in_ram(person, "several NVMe disks have the partition for Hyle")
    })];
    use_computer(Start::Disc(&named), Iommu::Amd, &both, &parts)?;
    disk.check_all()?;
    twin.check_all()?;

    disk.take_mark_off()?;
    let parts: [(&str, Part); 1] = [("a named partition of another system", |person| {
        in_ram(person, "no NVMe disk has a partition that Hyle can use")
    })];
    use_computer(Start::Disc(&named), Iommu::Amd, &one, &parts)?;
    disk.check_all()?;
    Ok(3)
}

/// Returns this disk as a part of a computer.
fn nvme(disk: &RealDisk, slot: Slot) -> Disk<'_> {
    Disk {
        path: &disk.path,
        slot,
        kind: Kind::Nvme {
            sector: disk.sector,
        },
    }
}

/// Makes a disc from which Hyle starts, whose settings name the partition or not.
pub fn disc(build: Build, is_named: bool) -> Result<std::path::PathBuf> {
    let (name, line) = if is_named {
        ("named", format!("disk.partition = {PARTITION}\n"))
    } else {
        ("not-named", String::new())
    };
    let files = qemu::build_files_with(Image::SystemWithProbe, build, &line)?;
    qemu::make_iso(&format!("nvme-{name}-{}", build.name()), &files, "")
}

/// Turns on a computer, goes through parts of the test, and turns it off without a warning.
fn use_computer(
    start: Start,
    iommu: Iommu,
    disks: &[Disk],
    parts: &[(&str, Part)],
) -> Result<String> {
    let socket = work_dir()?.join("qemu.sock");
    let machine = match start {
        Start::Disc(iso) => Machine::start_from_disc(iso, &socket, iommu, disks, &[]),
        Start::FirstDisk => Machine::start_from_disk(&socket, iommu, disks),
    }?;
    let person = Person::sit_down(machine, iommu, disks, &socket)?;
    // A copy of the last log helps if a comparison fails afterwards.
    let serial = go_through(person, parts)?;
    fs::write(work_dir()?.join("nvme-serial.log"), &serial)
        .map_err(|e| format!("cannot write the log: {e}"))?;
    Ok(serial)
}

/// The part [`restart`] expects a file `x`, which the parts for tools leave behind elsewhere.
pub fn restart_with_x(person: &mut Person) -> Result {
    person.expect("echo 1 > x", &[])?;
    restart(person)
}

/// Copies a long file again and again. The computer is turned off in the middle.
pub fn cut_while_copying(person: &mut Person) -> Result {
    person.type_line(&["cp long copy"; 20].join("; "))?;
    person.control.press(&["ret"])?;
    thread::sleep(COPYING);
    let rows = person.look()?;
    check(
        !is_waiting(&rows),
        "all copies are finished, so this cut nothing",
        &rows,
    )
}

/// What was there before is there. The copy may have any length.
pub fn after_copying(person: &mut Person) -> Result {
    person.wait_for_start()?;
    person.expect("cat kept", &[KEPT])?;
    person.wait_for("the prompt", COMMAND, is_waiting)?;
    person.expect("echo new > new; cat new", &["new"])
}
