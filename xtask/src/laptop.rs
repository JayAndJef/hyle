//! Makes a folder with which a real computer starts Hyle, and says how to use it.
//!
//! Nothing here writes outside `target`. The user runs the commands, because they change how the
//! computer starts.

use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::qemu::{self, Build, Built, Image};
use crate::run::{root, work_dir};
use crate::system::Person;

/// The name of the folder on the EFI partition.
const FOLDER: &str = "hyle";

/// The bootloader for 64-bit x86 with UEFI. Limine looks for `limine.conf` beside it first.
const BOOTLOADER: &str = "BOOTX64.EFI";

/// The entry in the menu of GRUB. GRUB searches all partitions for the bootloader, so the entry
/// does not depend on the names of disks.
const ENTRY: &str = "\
# Starts Hyle. GRUB reads this file by itself, so grub.cfg stays as it is.
menuentry 'Hyle' {
    insmod part_gpt
    insmod fat
    insmod chain
    search --no-floppy --file --set=root /hyle/BOOTX64.EFI
    chainloader /hyle/BOOTX64.EFI
}
";

/// Builds the folder, and returns where it is. In it are the folder for the EFI partition and the
/// entry for GRUB.
fn build(build: Build) -> Result<PathBuf> {
    let files = qemu::build_files(Image::System, build)?;
    let all = work_dir()?.join("laptop");
    fill(&all, &files)?;
    qemu::write(&all.join("custom.cfg"), ENTRY.as_bytes())?;
    Ok(all)
}

/// Makes a folder whose firmware needs no other bootloader: a computer that finds it on the EFI
/// partition of its first disk starts Hyle at once. Never for the disk of a computer, because it would take the
/// place of the bootloader that is there. An image for a stick uses it too.
///
/// # Errors
/// Fails if something cannot be built or written.
pub fn build_first(name: &str, files: &Built) -> Result<PathBuf> {
    let all = work_dir()?.join(name);
    fill(&all, files)?;
    let first = all.join("EFI/BOOT");
    qemu::empty_folder(&first)?;
    for file in [BOOTLOADER, "limine.conf"] {
        qemu::copy(&all.join(FOLDER).join(file), &first.join(file))?;
    }
    Ok(all)
}

/// Makes the folder `all`, with a folder for the EFI partition in it.
fn fill(all: &Path, files: &Built) -> Result {
    let limine = qemu::fetch_limine()?;
    let folder = all.join(FOLDER);
    qemu::empty_folder(all)?;
    qemu::empty_folder(&folder)?;
    files.copy_to(&folder)?;
    qemu::copy(&limine.join(BOOTLOADER), &folder.join(BOOTLOADER))?;
    let path = root().join("kernel/limine.conf");
    let settings =
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    qemu::write(
        &folder.join("limine.conf"),
        settings_for(&settings).as_bytes(),
    )
}

/// Changes the settings of the bootloader from the folder on our disc to the one on an EFI
/// partition.
fn settings_for(disc: &str) -> String {
    disc.replace("boot():/boot/", &format!("boot():/{FOLDER}/"))
}

/// Builds the folder and prints the commands for it.
///
/// # Errors
/// Fails if something cannot be built or written.
pub fn prepare() -> Result {
    let folder = build(Build::Release)?;
    println!("{}", instructions(&folder));
    Ok(())
}

/// Returns a path as one word for a shell, also if there is a space or a quote in it.
pub fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

/// Returns what the user has to know and to type. `folder` is what [`build`] returns.
fn instructions(folder: &Path) -> String {
    let files = quoted(&folder.join(FOLDER));
    let entry = quoted(&folder.join("custom.cfg"));
    format!(
        "\
Built {files}. Nothing outside of target/ has changed.

This is for a computer with UEFI, without Secure Boot, that starts with GRUB and has its EFI
partition at /boot/efi. Hyle has run only in QEMU so far.

Install it, or replace an older one:
    sudo rm -rf /boot/efi/{FOLDER}
    sudo cp -r {files} /boot/efi/

Only the first time, add it to the end of GRUB's menu. The first command must print nothing.
If it prints a name, you have such a file already: add the text to it instead.
    ls /boot/grub/custom.cfg 2>/dev/null
    sudo cp {entry} /boot/grub/custom.cfg

Then restart and choose Hyle. Linux stays the first choice.

Remove it:
    sudo rm -rf /boot/efi/{FOLDER}
    sudo rm /boot/grub/custom.cfg"
    )
}

/// Starts the folder in QEMU, as from an EFI partition, and uses the shell.
///
/// # Errors
/// Fails if the system does not start or the shell does not answer.
pub fn test() -> Result<String> {
    let folder = build(Build::Release)?;
    // The firmware starts the file with this name from a disk that it does not know. Here it is
    // its own shell, which takes the place of GRUB and runs `startup.nsh`.
    let first = folder.join("EFI/BOOT");
    qemu::empty_folder(&first)?;
    qemu::copy(
        &qemu::fetch_ovmf()?.join("x64/shell.efi"),
        &first.join(BOOTLOADER),
    )?;
    let start = format!("fs0:\\{FOLDER}\\{BOOTLOADER}\r\n");
    qemu::write(&folder.join("startup.nsh"), start.as_bytes())?;
    let mut person = Person::from_folder(&folder)?;
    person.wait_for_start()?;
    // The log has everything from the first line of the kernel on. `init` is program 1.
    person.expect("log | head -n 1", &["[1] kernel: booted"])?;
    let last = "[1] kernel: starting the first program";
    person.expect("log | grep starting", &[last])?;
    person.shut_down()?;
    Ok("the folder starts with UEFI, and `log` and `shutdown` work".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bootloader_finds_all_files_in_the_folder() {
        let disc = include_str!("../../kernel/limine.conf");
        let settings = settings_for(disc);
        let paths: Vec<_> = settings
            .lines()
            .filter(|line| line.contains("boot()"))
            .collect();
        assert_eq!(paths.len(), 3);
        for (path, name) in paths
            .iter()
            .zip(["kernel.elf", "program.elf", "programs.archive"])
        {
            assert!(path.ends_with(&format!("boot():/hyle/{name}")), "{path}");
        }
    }

    #[test]
    fn the_entry_names_the_folder() {
        assert_eq!(ENTRY.matches(&format!("/{FOLDER}/{BOOTLOADER}")).count(), 2);
    }

    #[test]
    fn a_strange_path_stays_one_word() {
        let text = instructions(Path::new("/a b/it's"));
        assert!(
            text.contains("sudo cp -r '/a b/it'\\''s/hyle' /boot/efi/"),
            "{text}"
        );
    }
}
