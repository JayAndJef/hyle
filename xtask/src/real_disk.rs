//! Disks as real computers have them: a table with partitions of several systems, and Hyle's is
//! only one of them.
//!
//! **Everything outside of Hyle's partition is noise,** also the gaps between the partitions. A
//! copy of the whole disk stays beside it, so a test can compare every byte afterwards. The
//! table comes from `sfdisk`, and not from code of ours, so Hyle has to understand what others
//! write.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::Result;
use crate::disk;
use crate::run::command;

/// The type of Hyle's partitions, from `docs/spec/partitions.md`. It is written here again, so
/// that a mistake in the crate `partitions` does not hide itself.
pub const HYLE: &str = "76a45115-a19f-447e-b77c-79a0b278db7c";

/// The type of partitions for the firmware.
pub const EFI: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";

/// The type of partitions of Linux.
const LINUX: &str = "0fc63daf-8483-4772-8e79-3d69d8477de4";

/// The number of the partition of Hyle. Tests name it in `system.conf`.
pub const PARTITION: &str = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";

/// The size of the whole disk. The partitions leave room at its end.
const SIZE: u64 = 192 << 20;

/// How many MiB each partition has, with its type. The third one is Hyle's.
const PARTITIONS: [(u64, &str); 4] = [(64, EFI), (16, LINUX), (64, HYLE), (16, LINUX)];

/// Which of them is for the firmware, and which one is Hyle's.
const EFI_INDEX: usize = 0;
/// As [`EFI_INDEX`].
const HYLE_INDEX: usize = 2;

/// How many bytes are copied or compared at once.
const PIECE: usize = 1 << 20;

/// A disk in a file, and what it was at first.
#[derive(Debug)]
pub struct RealDisk {
    /// The file.
    pub path: PathBuf,
    /// The size of a sector, 512 or 4,096.
    pub sector: u64,
    /// A copy from before anybody has used the disk.
    copy: PathBuf,
    /// Where Hyle's partition is, in bytes.
    hyle: Range<u64>,
}

impl RealDisk {
    /// Makes a disk with these files in `/home`. If there is a folder `efi`, its contents go to
    /// the partition for the firmware, so that a computer can start from this disk.
    ///
    /// # Errors
    /// Fails if a tool is missing, or if the files do not fit.
    pub fn make(
        path: &Path,
        sector: u64,
        efi: Option<&Path>,
        files: &[(&str, &[u8])],
    ) -> Result<Self> {
        let noise = disk::noise(PIECE);
        let mut file = create(path)?;
        for _ in 0..SIZE / PIECE as u64 {
            file.write_all(&noise).map_err(failed("write", path))?;
        }
        write_table(path, sector, &partitions())?;
        let places = read_table(path, sector, PARTITIONS.len())?;
        let place = |index: usize| {
            let place = places.get(index).cloned();
            place.ok_or_else(|| format!("{} has too few partitions", path.display()))
        };
        if let Some(folder) = efi {
            let part = path.with_extension("efi");
            make_efi(&part, sector, place(EFI_INDEX)?, folder)?;
            put(&part, &mut file, place(EFI_INDEX)?.start)?;
        }
        let hyle = place(HYLE_INDEX)?;
        let part = path.with_extension("hyle");
        disk::make(&part, hyle.end - hyle.start, files)?;
        put(&part, &mut file, hyle.start)?;
        file.sync_all().map_err(failed("write", path))?;
        let copy = path.with_extension("copy");
        fs::copy(path, &copy).map_err(failed("copy", path))?;
        Ok(Self {
            path: path.to_path_buf(),
            sector,
            copy,
            hyle,
        })
    }

    /// Takes the mark of Hyle off the partition, whose number and contents stay. That becomes the
    /// new state with which the disk is compared.
    ///
    /// # Errors
    /// Fails if `sfdisk` is missing.
    pub fn take_mark_off(&self) -> Result {
        let mut tool = command("sfdisk", &["--quiet", "--wipe", "never", "--sector-size"]);
        tool.arg(self.sector.to_string());
        tool.arg("--part-type").arg(&self.path);
        run(tool.args([&(HYLE_INDEX + 1).to_string(), LINUX]))?;
        fs::copy(&self.path, &self.copy)
            .map(drop)
            .map_err(failed("copy", &self.path))
    }

    /// Makes a second disk with the same contents, also the same numbers.
    ///
    /// # Errors
    /// Fails if it cannot be written.
    pub fn duplicate(&self, path: &Path) -> Result<Self> {
        let copy = path.with_extension("copy");
        for to in [path, &copy] {
            fs::copy(&self.path, to).map_err(failed("copy", &self.path))?;
        }
        Ok(Self {
            path: path.to_path_buf(),
            sector: self.sector,
            copy,
            hyle: self.hyle.clone(),
        })
    }

    /// Checks that nothing outside of Hyle's partition has changed.
    ///
    /// # Errors
    /// Names the first byte that has.
    pub fn check_others(&self) -> Result {
        self.check(&self.hyle)
    }

    /// Checks that nothing at all has changed.
    ///
    /// # Errors
    /// As for [`check_others`](Self::check_others).
    pub fn check_all(&self) -> Result {
        self.check(&(0..0))
    }

    /// Compares the disk with its copy, apart from these bytes.
    fn check(&self, apart: &Range<u64>) -> Result {
        let open = |path: &Path| File::open(path).map_err(failed("open", path));
        let (mut now, mut before) = (open(&self.path)?, open(&self.copy)?);
        let size = now.metadata().map_err(failed("look at", &self.path))?.len();
        if size != SIZE {
            return Err(format!("{} has {size} bytes now", self.path.display()));
        }
        let (mut a, mut b) = (vec![0; PIECE], vec![0; PIECE]);
        for start in (0..SIZE).step_by(PIECE) {
            now.read_exact(&mut a).map_err(failed("read", &self.path))?;
            before
                .read_exact(&mut b)
                .map_err(failed("read", &self.copy))?;
            if a == b {
                continue;
            }
            let changed = (start..).zip(a.iter().zip(&b));
            let mut changed = changed.filter(|(place, (a, b))| a != b && !apart.contains(place));
            if let Some((place, _)) = changed.next() {
                return Err(format!(
                    "byte {place} of {} has changed, and Hyle's partition is {} to {}",
                    self.path.display(),
                    self.hyle.start,
                    self.hyle.end - 1
                ));
            }
        }
        Ok(())
    }

    /// Returns the names and contents of all files in `/home`, as [`disk::read`] does.
    ///
    /// # Errors
    /// Fails if the partition cannot be read.
    pub fn files(&self) -> Result<Vec<(String, Option<Vec<u8>>)>> {
        let part = self.path.with_extension("hyle");
        self.extract(&part)?;
        disk::read(&part)
    }

    /// Copies the partition of Hyle into a file of its own.
    ///
    /// # Errors
    /// Fails if it cannot be read or written.
    pub fn extract(&self, part: &Path) -> Result {
        let mut file = File::open(&self.path).map_err(failed("open", &self.path))?;
        file.seek(SeekFrom::Start(self.hyle.start))
            .map_err(failed("read", &self.path))?;
        let mut copy = create(part)?;
        std::io::copy(&mut file.take(self.hyle.end - self.hyle.start), &mut copy)
            .map(drop)
            .map_err(failed("copy", part))
    }
}

/// Returns the NVMe disk of the user, as [`disk::user_disk`] does with the usual one.
///
/// # Errors
/// Fails if it cannot be made, or if the user does not agree.
pub fn user_disk(is_new: bool) -> Result<PathBuf> {
    disk::keep("disk-nvme.img", is_new, |path| {
        // An attempt that fails must not leave half a disk behind. `disk::make` uses "new" itself.
        let new = path.with_extension("unfinished");
        let made = RealDisk::make(&new, 512, None, &[])?;
        // Only tests compare.
        fs::remove_file(&made.copy).map_err(failed("remove", &made.copy))?;
        fs::rename(&new, path).map_err(failed("make", path))
    })
}

/// Says what was being done with a file when something has failed.
pub fn failed(what: &str, path: &Path) -> impl FnOnce(std::io::Error) -> String {
    let text = format!("cannot {what} {}", path.display());
    move |error| format!("{text}: {error}")
}

/// Makes an empty file that can also be read.
pub fn create(path: &Path) -> Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(true);
    options.open(path).map_err(failed("make", path))
}

/// Copies a whole file to a place in another one, and removes the first.
pub fn put(part: &Path, file: &mut File, place: u64) -> Result {
    let mut source = File::open(part).map_err(failed("open", part))?;
    file.seek(SeekFrom::Start(place))
        .and_then(|_| std::io::copy(&mut source, file))
        .and_then(|_| fs::remove_file(part))
        .map_err(failed("copy", part))
}

/// Returns the lines for `sfdisk` that describe [`PARTITIONS`].
fn partitions() -> String {
    let mut text = String::new();
    for (index, (size, kind)) in PARTITIONS.iter().enumerate() {
        text += &format!("size={size}M, type={kind}");
        if index == HYLE_INDEX {
            text += &format!(", uuid={PARTITION}");
        }
        text += "\n";
    }
    text
}

/// Lets `sfdisk` write a table with these partitions, one in each line.
///
/// # Errors
/// Fails if `sfdisk` is missing or refuses them.
pub fn write_table(path: &Path, sector: u64, partitions: &str) -> Result {
    let text = format!("label: gpt\n{partitions}");
    let mut tool = command("sfdisk", &["--quiet", "--wipe", "never", "--sector-size"])
        .arg(sector.to_string())
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start `sfdisk`: {e}"))?;
    if let Some(mut input) = tool.stdin.take() {
        input
            .write_all(text.as_bytes())
            .map_err(|e| format!("cannot write to `sfdisk`: {e}"))?;
    }
    let status = tool
        .wait()
        .map_err(|e| format!("cannot wait for `sfdisk`: {e}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("`sfdisk` {status}"))
}

/// Asks `sfdisk` where the partitions are, in bytes. There must be `count` of them.
///
/// # Errors
/// Fails if `sfdisk` is missing or finds others.
pub fn read_table(path: &Path, sector: u64, count: usize) -> Result<Vec<Range<u64>>> {
    let output = command("sfdisk", &["--dump", "--sector-size"])
        .arg(sector.to_string())
        .arg(path)
        .output()
        .map_err(|e| format!("cannot start `sfdisk`: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let places: Vec<_> = text
        .lines()
        .filter_map(|line| place_in(line, sector))
        .collect();
    if places.len() == count {
        Ok(places)
    } else {
        Err(format!("`sfdisk` describes the disk as {text}"))
    }
}

/// Reads one line such as `disk.img1 : start= 2048, size= 40960, type=…`.
fn place_in(line: &str, sector: u64) -> Option<Range<u64>> {
    let number = |name: &str| {
        let (_, rest) = line.split_once(name)?;
        let number = rest.split(',').next()?.trim();
        number.parse::<u64>().ok()?.checked_mul(sector)
    };
    let start = number("start=")?;
    Some(start..start.checked_add(number("size=")?)?)
}

/// Makes the file system for the firmware, with everything in `folder`.
///
/// # Errors
/// Fails if a tool is missing, or if the files do not fit.
pub fn make_efi(part: &Path, sector: u64, place: Range<u64>, folder: &Path) -> Result {
    let file = create(part)?;
    file.set_len(place.end - place.start)
        .map_err(failed("make", part))?;
    run(command("mkfs.fat", &["-S"])
        .arg(sector.to_string())
        .arg(part))?;
    let entries = fs::read_dir(folder).map_err(failed("read", folder))?;
    let mut copy = command("mcopy", &["-s", "-i"]);
    copy.arg(part);
    for entry in entries {
        copy.arg(entry.map_err(failed("read", folder))?.path());
    }
    run(copy.arg("::/"))
}

/// Runs a tool, and returns what it prints if it fails.
pub fn run(tool: &mut std::process::Command) -> Result {
    let name = tool.get_program().to_string_lossy().into_owned();
    let output = tool
        .output()
        .map_err(|e| format!("cannot start `{name}`: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&output.stderr);
    Err(format!("`{name}` {}: {}", output.status, text.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Changes one byte of the disk.
    fn change(disk: &RealDisk, place: u64) {
        let mut file = File::options()
            .read(true)
            .write(true)
            .open(&disk.path)
            .unwrap();
        let mut byte = [0];
        file.seek(SeekFrom::Start(place)).unwrap();
        file.read_exact(&mut byte).unwrap();
        file.seek(SeekFrom::Start(place)).unwrap();
        file.write_all(&[!byte[0]]).unwrap();
    }

    #[test]
    fn every_byte_outside_of_the_partition_counts() {
        let folder = std::env::temp_dir().join(format!("hyle-real-{}", std::process::id()));
        fs::create_dir_all(folder.join("efi/hyle")).unwrap();
        fs::write(folder.join("efi/hyle/file"), b"text").unwrap();
        for sector in [512, 4_096] {
            let path = folder.join("disk.img");
            let efi = folder.join("efi");
            let disk = RealDisk::make(&path, sector, Some(&efi), &[("a", b"1")]).unwrap();
            assert_eq!(
                disk.files().unwrap(),
                [("a".to_owned(), Some(b"1".to_vec()))]
            );
            disk.check_all().unwrap();

            // Inside of the partition, only the strict check sees it.
            change(&disk, disk.hyle.start);
            change(&disk, disk.hyle.end - 1);
            disk.check_others().unwrap();
            assert!(disk.check_all().is_err());

            // The first sector, the table, both neighbours, and the second table at the end.
            for place in [
                0,
                sector,
                2 * sector,
                disk.hyle.start - 1,
                disk.hyle.end,
                SIZE - sector,
                SIZE - 1,
            ] {
                change(&disk, place);
                let error = disk.check_others().unwrap_err();
                assert!(error.starts_with(&format!("byte {place} ")), "{error}");
                change(&disk, place);
            }
            disk.check_others().unwrap();
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_line_of_the_table_is_read() {
        let line = "d.img3 : start=      165888, size=      131072, type=0FC6, uuid=1B4E";
        assert_eq!(place_in(line, 512), Some(84_934_656..152_043_520));
        assert_eq!(place_in("sector-size: 512", 512), None);
    }
}
