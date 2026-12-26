//! Makes an image for a USB stick from which a computer starts Hyle, with `/home` on the same
//! stick.
//!
//! Nothing here writes to a stick. The user runs the command for that, because a wrong name there
//! deletes another disk.

use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::disk;
use crate::laptop;
use crate::qemu::{self, Build, Built, Image};
use crate::real_disk::{EFI, HYLE, create, failed, make_efi, put, read_table, write_table};
use crate::run::work_dir;

/// How many MiB the partition for the firmware has. The kernel and all programs need less than 32.
const EFI_SIZE: u64 = 64;

/// How many MiB stay free at both ends for the table.
const FOR_THE_TABLE: u64 = 2;

/// The smallest size of an image in MiB. Below that, there is hardly any room for files.
pub const SMALLEST: u64 = 128;

/// Builds the image with so many MiB, and prints how to write it to a stick.
///
/// # Errors
/// Fails if something cannot be built or written.
pub fn prepare(size: u64) -> Result {
    let settings =
        fs::read_to_string(qemu::SETTINGS).map_err(failed("read", Path::new(qemu::SETTINGS)))?;
    if let Some(problem) = problem_in(&settings) {
        return Err(format!("{}: {problem}", qemu::SETTINGS).into());
    }
    let files = qemu::build_files(Image::System, Build::Release)?;
    let path = make("hyle-stick", &files, size)?;
    println!("{}", instructions(&path, size));
    Ok(())
}

/// Makes the image from these files, with so many MiB, and returns where it is.
///
/// # Errors
/// Fails if a tool is missing, or if the files do not fit.
pub fn make(name: &str, files: &Built, size: u64) -> Result<PathBuf> {
    let folder = laptop::build_first(name, files)?;
    let path = work_dir()?.join(format!("{name}.img"));
    let home = size
        .checked_sub(EFI_SIZE + FOR_THE_TABLE)
        .ok_or("the image is too small")?;
    let mut file = create(&path)?;
    // Zeros take no room on the disk of this computer.
    file.set_len(size << 20).map_err(failed("make", &path))?;
    // `sfdisk` gives the disk and the partitions new numbers each time. So sticks with different
    // images never look like copies of each other. Two with the same image do.
    let table = format!("size={EFI_SIZE}M, type={EFI}\nsize={home}M, type={HYLE}\n");
    write_table(&path, 512, &table)?;
    let [efi, home]: [_; 2] = read_table(&path, 512, 2)?
        .try_into()
        .map_err(|_| "the image has other partitions than ordered".to_owned())?;

    let part = path.with_extension("efi");
    make_efi(&part, 512, efi.clone(), &folder)?;
    put(&part, &mut file, efi.start)?;
    let part = path.with_extension("home");
    disk::make(&part, home.end - home.start, &[])?;
    put(&part, &mut file, home.start)?;
    file.sync_all().map_err(failed("write", &path))?;
    fs::remove_dir_all(&folder).map_err(failed("remove", &folder))?;
    Ok(path)
}

/// Returns what in the settings of the system would keep Hyle from using the `/home` on the stick.
/// It would only say so in the log, and lose all files at the end.
fn problem_in(settings: &str) -> Option<&'static str> {
    settings.lines().find_map(|line| {
        let line = line.split('#').next().unwrap_or_default();
        let (name, value) = line.split_once('=')?;
        match (name.trim(), value.trim()) {
            ("usb.interrupts", "none") => Some(
                "with \"usb.interrupts = none\", Hyle uses no USB stick, so /home would be in RAM \
                 and its files would be lost. Remove this line for a stick",
            ),
            ("disk.partition", _) => Some(
                "\"disk.partition\" names another partition than the one that this image gets, so \
                 Hyle would not use the /home on the stick. Remove this line for a stick",
            ),
            _ => None,
        }
    })
}

/// Returns what the user has to know and to type.
fn instructions(image: &Path, size: u64) -> String {
    let file = laptop::quoted(image);
    format!(
        "\
Built {file}. Nothing outside of target/ has changed.

It holds Hyle, and {size} MiB together with an empty /home. It is for a computer with UEFI, without
Secure Boot. Hyle has run only in QEMU so far.

Writing it DELETES EVERYTHING on the stick. Plug the stick in, and look for its name. It is the one
whose size fits, such as sdb. It must have at least {size} MiB. A wrong name deletes that disk instead:
    lsblk -d -o NAME,SIZE,MODEL,TRAN

Put this name in the place of sdX. The first line may say that nothing is mounted:
    sudo umount /dev/sdX*
    sudo dd if={file} of=/dev/sdX bs=4M conv=fsync,nocreat status=progress

Build a new image for each further stick. Hyle takes two sticks with the same one for copies, and
uses neither if both are plugged in.

Then restart the computer with the stick in it, and choose the stick in the menu of the firmware.
Leave it plugged in as long as Hyle runs: your files are on it."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strange_path_stays_one_word() {
        let text = instructions(Path::new("/a b/it's.img"), 512);
        assert!(
            text.contains("if='/a b/it'\\''s.img' of=/dev/sdX "),
            "{text}"
        );
    }

    /// Whoever copies the lines without reading them must not lose a disk.
    #[test]
    fn no_line_names_a_real_disk() {
        let text = instructions(Path::new("/a.img"), 512);
        let names = text.matches("/dev/").count();
        assert_eq!(text.matches("/dev/sdX").count(), names);
        assert!(text.contains("of=/dev/sdX "));
    }

    #[test]
    fn settings_that_leave_the_stick_alone_are_refused() {
        let ours = include_str!("../../user/init/system.conf");
        assert_eq!(problem_in(ours), None);
        for line in [
            "usb.interrupts = none",
            "  usb.interrupts=none # for the keyboard",
            "disk.partition = 1b4e28ba-2fa1-41d2-883f-0016d3cca427",
        ] {
            assert!(problem_in(&format!("{ours}\n{line}\n")).is_some(), "{line}");
        }
    }
}
