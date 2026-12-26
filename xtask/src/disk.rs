//! Making and reading disks for virtual computers, with the file system RedoxFS.
//!
//! Hyle never makes a file system itself, because the library can do that only on the host.
//! `docs/design/disk.md` says more.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use redoxfs::{DiskFile, FileSystem, Node, Transaction, TreePtr};

use crate::Result;
use crate::run::root;

/// The disk for `cargo xtask run`, in the main folder. It is not in `target`, because
/// `cargo clean` would delete the files of the user.
const USER_DISK: &str = "disk.img";

/// The size of this disk: 1 GiB. The file takes only as much room as is used.
const USER_SIZE: u64 = 1 << 30;

/// The size of a disk for a test: 64 MiB.
pub const TEST_SIZE: u64 = 64 << 20;

/// How many bytes at the start of a disk hold its headers. The newest one leads to everything
/// else.
pub const HEADERS_SIZE: usize = 256 * 4_096;

/// The folder of the user on every disk.
const HOME: &str = "home";

/// The most bytes that are written or read at once.
const PIECE: usize = 1 << 20;

/// An error of the library, with what was being done.
fn failed(what: &str, path: &Path) -> impl FnOnce(syscall::error::Error) -> String {
    let text = format!("cannot {what} {}", path.display());
    move |error| format!("{text}: {error}")
}

/// Returns the disk of the user. Makes one if there is none, or if `is_new` and the user agrees.
///
/// # Errors
/// Fails if it cannot be made, or if the user does not agree.
pub fn user_disk(is_new: bool) -> Result<PathBuf> {
    keep(USER_DISK, is_new, |path| make(path, USER_SIZE, &[]))
}

/// Returns the file with this name in the main folder. Makes it if there is none, or if `is_new`
/// and the user agrees.
///
/// # Errors
/// As for [`user_disk`].
pub fn keep(name: &str, is_new: bool, make: impl FnOnce(&Path) -> Result) -> Result<PathBuf> {
    let path = root().join(name);
    let exists = path
        .try_exists()
        .map_err(|e| format!("cannot look for {}: {e}", path.display()))?;
    if exists && !is_new {
        return Ok(path);
    }
    if exists && !agrees(&path, &mut io::stdin().lock())? {
        return Err(format!("{} was not replaced", path.display()));
    }
    make(&path)?;
    println!("made a new disk: {}", path.display());
    Ok(path)
}

/// Asks whether a disk can be replaced. Only `yes` means yes.
fn agrees(path: &Path, input: &mut impl BufRead) -> Result<bool> {
    print!(
        "This deletes all files of Hyle in {}. Type yes to go on: ",
        path.display()
    );
    let mut line = String::new();
    io::stdout()
        .flush()
        .and_then(|()| input.read_line(&mut line))
        .map_err(|e| format!("cannot ask: {e}"))?;
    Ok(line.trim() == "yes")
}

/// Makes a disk with these files in `/home`. It replaces an old one only when it is finished.
///
/// # Errors
/// Fails if the disk cannot be written, or if the files do not fit.
pub fn make(path: &Path, size: u64, files: &[(&str, &[u8])]) -> Result {
    let new = path.with_extension("new");
    let fail = |e| format!("cannot write {}: {e}", new.display());
    // What an earlier attempt has left would otherwise shine through.
    match fs::remove_file(&new) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(fail(e)),
        _ => {}
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |time| time.as_secs());
    let disk = DiskFile::create(&new, size).map_err(failed("make", &new))?;
    let mut system = FileSystem::create(disk, None, now, 0).map_err(failed("format", &new))?;
    let home = system
        .tx(|tx| {
            let mode = Node::MODE_DIR | 0o755;
            tx.create_node(TreePtr::root(), HOME, mode, now, 0)
        })
        .map_err(failed("make /home in", &new))?;
    for (name, contents) in files {
        system
            .tx(|tx| {
                let mode = Node::MODE_FILE | 0o644;
                let file = tx.create_node(home.ptr(), name, mode, now, 0)?;
                let mut place = 0;
                for piece in contents.chunks(PIECE) {
                    tx.write_node(file.ptr(), place, piece, now, 0)?;
                    place += piece.len() as u64;
                }
                Ok(())
            })
            .map_err(failed(&format!("put {name} into"), &new))?;
    }
    system.disk.file.sync_all().map_err(fail)?;
    drop(system);
    // Without the last step, a power cut soon after this could take the new name away again.
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty());
    fs::rename(&new, path)
        .and_then(|()| fs::File::open(folder.unwrap_or(Path::new(".")))?.sync_all())
        .map_err(|e| format!("cannot make {}: {e}", path.display()))
}

/// Returns the names and contents of all files directly in `/home`, sorted by name. Folders have
/// no contents.
///
/// This is another reader than Hyle, so it shows whether others can use the disk too.
///
/// # Errors
/// Fails if there is no file system, or if something in it cannot be read.
pub fn read(path: &Path) -> Result<Vec<(String, Option<Vec<u8>>)>> {
    let disk = DiskFile::open(path).map_err(failed("open", path))?;
    let mut system =
        FileSystem::open(disk, None, None, false).map_err(failed("read the disk", path))?;
    let mut result = Ok(Vec::new());
    let look = |tx: &mut Transaction<'_, DiskFile>| {
        let home = tx.find_node(TreePtr::root(), HOME)?;
        let mut entries = Vec::new();
        tx.child_nodes(home.ptr(), &mut entries)?;
        let mut found = Vec::new();
        for entry in entries {
            let node = tx.read_tree(entry.node_ptr())?;
            let contents = if node.data().is_file() {
                let size = usize::try_from(node.data().size()).unwrap_or(usize::MAX);
                let mut contents = vec![0; size];
                let mut place = 0;
                for piece in contents.chunks_mut(PIECE) {
                    tx.read_node_inner(&node, place, piece)?;
                    place += piece.len() as u64;
                }
                Some(contents)
            } else {
                None
            };
            found.push((entry.name().unwrap_or("?").to_owned(), contents));
        }
        Ok(found)
    };
    // This is only a look. After a success, the library can write its list of free blocks afresh.
    let _ = system.tx(|tx| {
        result = look(tx);
        Err::<(), _>(syscall::error::Error::new(syscall::error::EIO))
    });
    let mut found = result.map_err(failed("read the files on", path))?;
    found.sort();
    Ok(found)
}

/// Returns bytes that cannot be compressed. RedoxFS tries that, so others would take less room.
pub fn noise(count: usize) -> Vec<u8> {
    let mut state = 1_u64;
    let words = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()
    });
    words.flatten().take(count).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a new path in the folder for temporary files.
    fn path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("hyle-{}-{name}.img", std::process::id()))
    }

    #[test]
    fn what_is_put_on_a_disk_is_there() {
        let path = path("files");
        let large: Vec<u8> = (0..3_000_000_u32).flat_map(u32::to_le_bytes).collect();
        let files: [(&str, &[u8]); 3] = [("b", b"text"), ("a", &large), ("empty", b"")];
        make(&path, TEST_SIZE, &files).unwrap();
        let expected = [
            ("a".to_owned(), Some(large.clone())),
            ("b".to_owned(), Some(b"text".to_vec())),
            ("empty".to_owned(), Some(Vec::new())),
        ];
        assert_eq!(read(&path).unwrap(), expected);
        assert_eq!(fs::metadata(&path).unwrap().len(), TEST_SIZE);

        // A new one has nothing of the old one.
        make(&path, TEST_SIZE, &[]).unwrap();
        assert_eq!(read(&path).unwrap(), []);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_disk_that_cannot_be_made_leaves_the_old_one() {
        let path = path("old");
        make(&path, TEST_SIZE, &[("kept", b"1")]).unwrap();
        let too_much = noise(65 << 20);
        assert!(make(&path, TEST_SIZE, &[("large", &too_much)]).is_err());
        assert_eq!(read(&path).unwrap().len(), 1);
        fs::remove_file(path.with_extension("new")).unwrap();
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn only_yes_replaces_a_disk() {
        for (text, expected) in [("yes\n", true), ("y\n", false), ("\n", false), ("", false)] {
            let answer = agrees(Path::new("disk.img"), &mut text.as_bytes());
            assert_eq!(answer, Ok(expected), "{text:?}");
        }
    }
}
