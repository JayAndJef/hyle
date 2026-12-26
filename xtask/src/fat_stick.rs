//! USB sticks as Linux makes them: a table from `sfdisk`, a file system from `mkfs.fat`, and files
//! from `mcopy`. None of that is code of ours, so Hyle has to understand what others write, and
//! others judge what Hyle has written.
//!
//! **Everything outside of the file system is noise,** and a test can compare every byte of it
//! afterwards.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::Result;
use crate::disk;
use crate::real_disk::{create, failed, put, run};
use crate::run::command;

/// Where the partition begins, and how much room there is behind it.
const GAP: u64 = 1 << 20;

/// The table of partitions on a stick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    /// The file system begins in sector 0.
    None,
    /// The old kind, with this type for the only partition, such as `c`.
    Mbr(&'static str),
    /// The new kind, with the type "basic data".
    Gpt,
}

/// How a stick is made.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// Its table.
    pub table: Table,
    /// How many MiB the file system has.
    pub size: u64,
    /// The kind of FAT: `12`, `16` or `32`.
    pub fat: &'static str,
    /// The size of a sector.
    pub sector: u64,
}

/// A stick in a file.
#[derive(Debug)]
pub struct FatStick {
    /// The file.
    pub path: PathBuf,
    /// The size of a sector.
    pub sector: u64,
    /// Where the file system is, in bytes.
    place: Range<u64>,
    /// Everything before the file system, and everything behind it.
    around: [Vec<u8>; 2],
}

impl FatStick {
    /// Makes a stick with these files. A path such as `folder/file` makes the folder too.
    ///
    /// # Errors
    /// Fails if a tool is missing, or if the files do not fit.
    pub fn make(path: &Path, plan: Plan, files: &[(&str, &[u8])]) -> Result<Self> {
        let size = plan.size << 20;
        let place = match plan.table {
            Table::None => 0..size,
            Table::Mbr(_) | Table::Gpt => GAP..GAP + size,
        };
        let mut file = create(path)?;
        let noise = disk::noise(1 << 20);
        while file.stream_position().map_err(failed("write", path))? < place.end + GAP {
            file.write_all(&noise).map_err(failed("write", path))?;
        }
        let kind = match plan.table {
            Table::None => None,
            Table::Mbr(kind) => Some(("dos", kind)),
            // The number of "basic data".
            Table::Gpt => Some(("gpt", "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7")),
        };
        if let Some((label, kind)) = kind {
            let [start, count] = [place.start, size].map(|bytes| bytes / plan.sector);
            let text = format!("label: {label}\nstart={start}, size={count}, type={kind}\n");
            write_table(path, plan.sector, &text)?;
        }
        let part = path.with_extension("part");
        create(&part)?
            .set_len(size)
            .map_err(failed("make", &part))?;
        let sector = plan.sector.to_string();
        run(command("mkfs.fat", &["-F", plan.fat, "-S", &sector]).arg(&part))?;
        for (name, contents) in files {
            copy_in(&part, name, contents)?;
        }
        put(&part, &mut file, place.start)?;
        file.sync_all().map_err(failed("write", path))?;
        let mut stick = Self {
            path: path.to_path_buf(),
            sector: plan.sector,
            place,
            around: Default::default(),
        };
        stick.around = stick.read_around()?;
        Ok(stick)
    }

    /// Reads everything outside of the file system.
    fn read_around(&self) -> Result<[Vec<u8>; 2]> {
        let mut file = File::open(&self.path).map_err(failed("open", &self.path))?;
        let mut before = vec![0; usize::try_from(self.place.start).unwrap_or(0)];
        let mut behind = Vec::new();
        file.read_exact(&mut before)
            .and_then(|()| file.seek(SeekFrom::Start(self.place.end)))
            .and_then(|_| file.read_to_end(&mut behind))
            .map_err(failed("read", &self.path))?;
        Ok([before, behind])
    }

    /// Checks that nothing outside of the file system has changed.
    ///
    /// # Errors
    /// Fails if something has.
    pub fn check_around(&self) -> Result {
        if self.read_around()? == self.around {
            return Ok(());
        }
        let path = self.path.display();
        Err(format!(
            "something outside of the file system on {path} has changed"
        ))
    }

    /// Copies the file system as it is now into a file of its own, so that tools can look at it
    /// and repair it.
    ///
    /// # Errors
    /// Fails if a file cannot be read or written.
    pub fn take_out(&self) -> Result<FileSystem> {
        let path = self.path.with_extension("part");
        let mut file = File::open(&self.path).map_err(failed("open", &self.path))?;
        let mut copy = create(&path)?;
        file.seek(SeekFrom::Start(self.place.start))
            .and_then(|_| {
                std::io::copy(&mut file.take(self.place.end - self.place.start), &mut copy)
            })
            .map_err(failed("copy", &path))?;
        Ok(FileSystem(path))
    }

    /// Writes a file system that was repaired back to the stick. That one must be pulled out.
    ///
    /// # Errors
    /// Fails if a file cannot be read or written.
    pub fn put_back(&self, system: &FileSystem) -> Result {
        let mut copy = File::open(&system.0).map_err(failed("open", &system.0))?;
        let mut file = OpenOptions::new()
            .write(true)
            .open(&self.path)
            .map_err(failed("open", &self.path))?;
        file.seek(SeekFrom::Start(self.place.start))
            .and_then(|_| std::io::copy(&mut copy, &mut file))
            .map_err(failed("write", &self.path))?;
        Ok(())
    }
}

/// A file system with FAT in a file.
#[derive(Debug)]
pub struct FileSystem(PathBuf);

impl FileSystem {
    /// Lets `fsck.fat` look for mistakes, without changing anything.
    ///
    /// # Errors
    /// Fails with what it has found.
    pub fn check(&self) -> Result {
        let output = command("fsck.fat", &["-n"])
            .arg(&self.0)
            .output()
            .map_err(|e| format!("cannot start `fsck.fat`: {e}"))?;
        let text = String::from_utf8_lossy(&output.stdout);
        // It ends with 0 too if it only gives advice, and that has a line of its own.
        let is_clean = output.status.success() && !text.contains("Dirty bit is set");
        is_clean
            .then_some(())
            .ok_or_else(|| format!("`fsck.fat` {}:\n{text}", output.status))
    }

    /// Lets `fsck.fat` repair what it can, as somebody would after pulling out a stick too early.
    ///
    /// # Errors
    /// Fails if it cannot repair it.
    pub fn repair(&self) -> Result {
        let output = command("fsck.fat", &["-a"])
            .arg(&self.0)
            .output()
            .map_err(|e| format!("cannot start `fsck.fat`: {e}"))?;
        // 1 means that it has repaired something.
        let is_good = matches!(output.status.code(), Some(0 | 1));
        is_good.then_some(()).ok_or_else(|| {
            let text = String::from_utf8_lossy(&output.stdout);
            format!("`fsck.fat -a` {}:\n{text}", output.status)
        })
    }

    /// Returns the contents of a file, or `None` if there is no such file.
    ///
    /// # Errors
    /// Fails if `mcopy` cannot be started.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let output = command("mcopy", &["-i"])
            .arg(&self.0)
            .args([&format!("::/{name}"), "-"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot start `mcopy`: {e}"))?;
        Ok(output.status.success().then_some(output.stdout))
    }

    /// Checks the contents of files. `None` means that there must be no such file.
    ///
    /// # Errors
    /// Fails if one is different.
    pub fn expect(&self, files: &[(&str, Option<&[u8]>)]) -> Result {
        for (name, contents) in files {
            let found = self.read(name)?;
            if found.as_deref() != *contents {
                let size = |bytes: Option<&[u8]>| {
                    bytes.map_or("nothing".to_owned(), |bytes| {
                        format!("{} bytes", bytes.len())
                    })
                };
                return Err(format!(
                    "{name} on the stick is wrong: {} instead of {}",
                    size(found.as_deref()),
                    size(*contents)
                ));
            }
        }
        Ok(())
    }
}

/// Copies a file into a file system, and makes its folder first.
fn copy_in(part: &Path, name: &str, contents: &[u8]) -> Result {
    if let Some((folder, _)) = name.rsplit_once('/') {
        // It says nothing useful if the folder exists. If it is missing, the copy fails.
        let _ = run(command("mmd", &["-D", "s", "-i"])
            .arg(part)
            .arg(format!("::/{folder}")));
    }
    let source = part.with_extension("source");
    fs::write(&source, contents).map_err(failed("write", &source))?;
    run(command("mcopy", &["-i"])
        .arg(part)
        .arg(&source)
        .arg(format!("::/{name}")))?;
    fs::remove_file(&source).map_err(failed("remove", &source))
}

/// Lets `sfdisk` write this table.
fn write_table(path: &Path, sector: u64, text: &str) -> Result {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The checks notice what they are there for. Otherwise a test of Hyle would always pass.
    #[test]
    fn mistakes_on_a_stick_are_noticed() {
        let folder = std::env::temp_dir().join(format!("hyle-stick-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        for (table, sector, fat) in [
            (Table::None, 512, "16"),
            (Table::Mbr("83"), 512, "16"),
            (Table::Gpt, 4_096, "12"),
        ] {
            let plan = Plan {
                table,
                size: 16,
                fat,
                sector,
            };
            let files: [(&str, &[u8]); 2] = [("a", b"1"), ("Folder/a long name.text", b"22")];
            let stick = FatStick::make(&folder.join("stick"), plan, &files).unwrap();
            stick.check_around().unwrap();
            let system = stick.take_out().unwrap();
            system.check().unwrap();
            let long: (&str, Option<&[u8]>) = ("folder/A long name.text", Some(b"22"));
            system
                .expect(&[("a", Some(b"1")), long, ("b", None)])
                .unwrap();
            assert!(system.expect(&[("a", Some(b"2"))]).is_err());
            assert!(system.expect(&[("a", None)]).is_err());

            let change = |path: &Path, place: u64| {
                let mut file = File::options().read(true).write(true).open(path).unwrap();
                let mut byte = [0];
                file.seek(SeekFrom::Start(place)).unwrap();
                file.read_exact(&mut byte).unwrap();
                file.seek(SeekFrom::Start(place)).unwrap();
                file.write_all(&[!byte[0]]).unwrap();
            };
            // The first copy of the table differs from the second one.
            let table = u64::from(u16::from_le_bytes(
                fs::read(&system.0).unwrap()[14..16].try_into().unwrap(),
            ));
            change(&system.0, table * sector + 100);
            assert!(system.check().is_err());

            change(&stick.path, stick.place.end);
            assert!(stick.check_around().is_err());
            change(&stick.path, stick.place.end);
            stick.check_around().unwrap();
            if stick.place.start > 0 {
                change(&stick.path, stick.place.start - 1);
                assert!(stick.check_around().is_err());
            }
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
