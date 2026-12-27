//! Reading and writing files, against a model: a list of bytes, and one position for each opened
//! stream.

use proptest::prelude::*;
use protocol::files::How;
use protocol::start_page::Use;
use unix::errno::Errno;
use unix::numbers::{file, request};
use unix::table::{Description, Object, Open};

use crate::memory::{address, place};
use crate::program::{BOTH, MAKE, Program, READ};
use crate::world::{PROGRAM, name, number};

/// Something that a program does with one of its descriptors.
#[derive(Clone, Debug)]
enum Action {
    /// `read`.
    Read(usize),
    /// `write`.
    Write(Vec<u8>),
    /// `pread`.
    ReadAt(usize, u64),
    /// `pwrite`.
    WriteAt(Vec<u8>, u64),
    /// `lseek`, by so much, from the start, the position or the end.
    Seek(i64, u64),
    /// `ftruncate`.
    Cut(u64),
}

/// Returns a strategy for actions.
fn action() -> impl Strategy<Value = Action> {
    let bytes = || prop::collection::vec(any::<u8>(), 0..40);
    prop_oneof![
        (0..50_usize).prop_map(Action::Read),
        bytes().prop_map(Action::Write),
        (0..50_usize, 0..90_u64).prop_map(|(most, at)| Action::ReadAt(most, at)),
        (bytes(), 0..90_u64).prop_map(|(bytes, at)| Action::WriteAt(bytes, at)),
        (-60..90_i64, 0..4_u64).prop_map(|(by, from)| Action::Seek(by, from)),
        (0..90_u64).prop_map(Action::Cut),
    ]
}

/// Writes into the bytes of the model. A gap is filled with zeros.
fn write(file: &mut Vec<u8>, bytes: &[u8], at: usize) {
    if bytes.is_empty() {
        return;
    }
    let end = at + bytes.len();
    if file.len() < end {
        file.resize(end, 0);
    }
    file[at..end].copy_from_slice(bytes);
}

/// Returns bytes of the model.
fn read(file: &[u8], most: usize, at: usize) -> Vec<u8> {
    file.iter().skip(at).take(most).copied().collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Descriptors 0 and 1 are the same stream, 2 is another one, and 3 has `O_APPEND`.
    #[test]
    fn a_file_is_like_the_model(actions in prop::collection::vec((0..4_u64, action()), 1..40)) {
        let p = Program::new();
        for (number, flags) in [(0, MAKE), (2, BOTH), (3, BOTH | file::APPEND)] {
            let opened = p.open("a", flags).unwrap();
            p.ask(request::DUP2, [opened, number]).unwrap();
            if number == 0 {
                p.ask(request::DUP2, [0, 1]).unwrap();
            }
        }
        let mut bytes = Vec::new();
        let mut positions = [0_usize; 4];
        for (number, action) in actions {
            // Which position it uses.
            let own = usize::try_from(if number == 1 { 0 } else { number }).unwrap();
            let at = positions[own];
            match action.clone() {
                Action::Read(most) => {
                    let expected = read(&bytes, most, at);
                    positions[own] += expected.len();
                    prop_assert_eq!(p.read(number, most), Ok(expected), "{:?}", action);
                }
                Action::Write(new) => {
                    let at = if own == 3 { bytes.len() } else { at };
                    write(&mut bytes, &new, at);
                    if !new.is_empty() {
                        positions[own] = at + new.len();
                    }
                    prop_assert_eq!(p.write(number, &new), Ok(new.len() as u64));
                }
                Action::ReadAt(most, at) => {
                    let expected = read(&bytes, most, usize::try_from(at).unwrap());
                    prop_assert_eq!(p.read_at(number, most, at), Ok(expected), "{:?}", action);
                }
                // What `pwrite` does with `O_APPEND` has a test of its own.
                Action::WriteAt(..) if own == 3 => {}
                Action::WriteAt(new, at) => {
                    write(&mut bytes, &new, usize::try_from(at).unwrap());
                    prop_assert_eq!(p.write_at(number, &new, at), Ok(new.len() as u64));
                }
                Action::Seek(by, from) => {
                    let base = [0, at, bytes.len()].get(usize::try_from(from).unwrap()).copied();
                    let new = base.and_then(|base| base.checked_add_signed(isize::try_from(by).unwrap()));
                    // 3 is `SEEK_DATA`, which has a test of its own.
                    if from < 3 {
                        let expected = new.map(|new| new as u64).ok_or(Errno::EINVAL);
                        prop_assert_eq!(p.seek(number, by, from), expected, "{:?}", action);
                        positions[own] = new.unwrap_or(at);
                    }
                }
                Action::Cut(size) => {
                    bytes.resize(usize::try_from(size).unwrap(), 0);
                    prop_assert_eq!(p.ask(request::FTRUNCATE, [number, size]), Ok(0));
                }
            }
            prop_assert_eq!(p.stat_of(number).unwrap().size, i64::try_from(bytes.len()).unwrap());
        }
        for (number, own) in [(0, 0), (1, 0), (2, 2), (3, 3)] {
            prop_assert_eq!(p.seek(number, 0, 1), Ok(positions[own] as u64));
        }
        prop_assert_eq!(p.read_at(2, 1_000, 0), Ok(bytes));
        p.finish();
    }
}

/// "`SEEK_HOLE` and `SEEK_DATA` treat the whole file as data."
#[test]
fn a_file_has_no_holes() {
    let p = Program::new();
    p.make_file("a", b"abcdef");
    let a = p.open("a", READ).unwrap();
    assert_eq!(p.seek(a, 2, 3), Ok(2));
    assert_eq!(p.seek(a, 2, 4), Ok(6));
    assert_eq!(p.seek(a, 6, 3), Err(Errno::ENXIO));
    assert_eq!(p.seek(a, 6, 4), Err(Errno::ENXIO));
    assert_eq!(p.seek(a, 0, 5), Err(Errno::EINVAL));
}

/// POSIX: `pwrite` writes at its place, "except that if `O_APPEND` is set", what Linux does with
/// that is no part of it.
#[test]
fn pwrite_ignores_append() {
    let p = Program::new();
    p.make_file("a", b"abcdef");
    let a = p.open("a", BOTH | file::APPEND).unwrap();
    assert_eq!(p.write_at(a, b"X", 1), Ok(1));
    let found = p.read_at(a, 9, 0).unwrap();
    // Linux itself appends, against POSIX. Hyle promises POSIX.
    assert_eq!(found, b"aXcdef");
}

/// A stream for reading cannot be written, and the other way round.
#[test]
fn access_of_a_descriptor() {
    let p = Program::new();
    p.make_file("a", b"abc");
    let reads = p.open("a", READ).unwrap();
    let writes = p.open("a", file::WRITE_ONLY).unwrap();
    assert_eq!(p.write(reads, b"x"), Err(Errno::EBADF));
    assert_eq!(p.write_at(reads, b"x", 0), Err(Errno::EBADF));
    assert_eq!(p.read(writes, 1), Err(Errno::EBADF));
    assert_eq!(p.read_at(writes, 1, 0), Err(Errno::EBADF));
    assert_eq!(p.read(99, 1), Err(Errno::EBADF));
    assert_eq!(p.write(99, b""), Err(Errno::EBADF));
    // POSIX: `EBADF` or `EINVAL`.
    assert!(matches!(
        p.ask(request::FTRUNCATE, [reads, 0]),
        Err(Errno::EINVAL | Errno::EBADF)
    ));
    assert_eq!(
        p.ask(request::FTRUNCATE, [writes, u64::MAX]),
        Err(Errno::EINVAL)
    );
    assert_eq!(p.read_at(reads, 1, u64::MAX), Err(Errno::EINVAL));
    assert_eq!(p.with_path(request::TRUNCATE, "a", [1, 0]), Ok(0));
    assert_eq!(p.read(reads, 9), Ok(b"a".to_vec()));
}

/// `readv` and `writev` are one request with several places.
#[test]
fn several_places_at_once() {
    let p = Program::new();
    let a = p.open("a", MAKE).unwrap();
    let parts = [&b"one"[..], b"", b"three"];
    let list = parts.map(|part| [address(part), part.len() as u64]);
    assert_eq!(p.ask(request::WRITEV, [a, address(&list), 3]), Ok(8));
    p.seek(a, 0, 0).unwrap();
    let (mut first, mut second) = ([0_u8; 2], [0xee_u8; 9]);
    let list = [[place(&mut first), 2], [place(&mut second), 9]];
    assert_eq!(p.ask(request::READV, [a, address(&list), 2]), Ok(8));
    assert_eq!((&first, &second), (b"on", b"ethree\xee\xee\xee"));
    // Too many places, and lengths that nobody can add.
    assert_eq!(
        p.ask(request::WRITEV, [a, address(&list), 1_025]),
        Err(Errno::EINVAL)
    );
    let list = [[0, u64::MAX / 2], [0, u64::MAX / 2 + 9]];
    assert_eq!(
        p.ask(request::READV, [a, address(&list), 2]),
        Err(Errno::EINVAL)
    );
}

/// A large file needs several requests to the server, and the program does not notice.
#[test]
fn large_files() {
    let p = Program::new();
    let bytes: Vec<u8> = (0..700_001_u32)
        .map(|number| (number % 253) as u8)
        .collect();
    p.make_file("a", &bytes);
    let a = p.open("a", READ).unwrap();
    let mut found = Vec::new();
    loop {
        let more = p.read(a, 300_000).unwrap();
        if more.is_empty() {
            break;
        }
        found.extend(more);
    }
    assert!(found == bytes);
    assert_eq!(p.stat("a").unwrap().size, 700_001);
}

/// "What it has written is on the disk", so `fsync` works for files and folders, and is `EINVAL`
/// for the rest. `posix_fallocate` is missing.
#[test]
fn sync_and_its_relatives() {
    let p = Program::new();
    p.make_file("a", b"");
    let [from, to] = p.pipe(0).unwrap();
    let a = p.open("a", BOTH).unwrap();
    let folder = p.open(".", file::FOLDER).unwrap();
    for number in [request::FSYNC, request::FDATASYNC] {
        assert_eq!(p.ask(number, [a]), Ok(0));
        assert_eq!(p.ask(number, [folder]), Ok(0));
        assert_eq!(p.ask(number, [from]), Err(Errno::EINVAL));
        assert_eq!(p.ask(number, [to]), Err(Errno::EINVAL));
        assert_eq!(p.ask(number, [99]), Err(Errno::EBADF));
    }
    assert_eq!(p.ask(request::FALLOCATE, [a, 0, 0, 9]), Err(Errno::ENOTSUP));
    assert_eq!(p.ask(request::FADVISE64, [a, 0, 0, 0]), Ok(0));
    assert_eq!(
        p.ask(request::FADVISE64, [from, 0, 0, 0]),
        Err(Errno::ESPIPE)
    );
}

/// `stat` fits together: "two different things never have the same pair".
#[test]
fn what_stat_says() {
    let p = Program::new();
    p.put("/bin/ls", b"xyz");
    p.make_file("a", b"abc");
    p.make_folder("folder").unwrap();
    p.link("a", "link").unwrap();
    p.make_file("/tmp/t", b"");
    let kind = |path: &str| {
        let stat = p
            .stat_at(crate::program::HERE, path, file::AT_NO_LINK)
            .unwrap();
        assert_eq!((stat.links, stat.block), (1, 262_144), "{path}");
        assert_eq!(
            (stat.kind_of_device, stat.user, stat.group),
            (0, 1000, 1000),
            "{path}"
        );
        (u64::from(stat.mode) & file::KIND, stat.device, stat.size)
    };
    assert_eq!(kind("a"), (file::IS_FILE, 1, 3));
    assert_eq!(kind("folder"), (file::IS_FOLDER, 1, 0));
    assert_eq!(kind("link"), (file::IS_LINK, 1, 1));
    assert_eq!(kind("/tmp/t"), (file::IS_FILE, 7, 0));
    assert_eq!(kind("/tmp"), (file::IS_FOLDER, 7, 0));
    assert_eq!(kind("/bin/ls"), (file::IS_FILE, 5, 3));
    assert_eq!(kind("/usr/bin"), (file::IS_FOLDER, 6, 0));
    let [from, to] = p.pipe(0).unwrap();
    let ends = [from, to].map(|end| p.stat_of(end).unwrap());
    for end in ends {
        assert_eq!(
            (u64::from(end.mode) & file::KIND, end.device, end.size),
            (file::IS_PIPE, 2, 0)
        );
    }
    let numbers = ["a", "folder", "link", "."].map(|path| {
        p.stat_at(crate::program::HERE, path, file::AT_NO_LINK)
            .unwrap()
            .number
    });
    let mut unique = numbers.to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 4);
    let a = p.open("a", READ).unwrap();
    assert_eq!(p.stat_of(a), p.stat("a"));
    assert_eq!(p.stat_of(99).err(), Some(Errno::EBADF));
}

/// "`utimensat` sets the time of the last change, and ignores the time of the last access."
#[test]
fn times_of_files() {
    use unix::time::Timespec;
    let p = Program::new();
    p.make_file("a", b"");
    let a = p.open("a", BOTH).unwrap();
    let time = |seconds: i64, nanoseconds: i64| Timespec {
        seconds,
        nanoseconds,
    };
    let times = [time(5, 0), time(1_000_000_000, 123_456_789)];
    assert_eq!(p.ask(request::UTIMENSAT, [a, 0, address(&times), 0]), Ok(0));
    let found = p.stat("a").unwrap().times;
    // "The other two show the same."
    assert_eq!(found[0], found[1]);
    assert_eq!(found[1], found[2]);
    assert_eq!(found[1].seconds, 1_000_000_000);
    let omit = [
        time(0, file::TIME_NOW as i64),
        time(0, file::TIME_OMIT as i64),
    ];
    assert_eq!(p.ask(request::UTIMENSAT, [a, 0, address(&omit), 0]), Ok(0));
    assert_eq!(p.stat("a").unwrap().times, found);
    let wrong = [time(0, 0), time(0, 1_000_000_000)];
    assert_eq!(
        p.ask(request::UTIMENSAT, [a, 0, address(&wrong), 0]),
        Err(Errno::EINVAL)
    );
    assert_eq!(p.ask(request::UTIMENSAT, [a, 0, 0, 0]), Ok(0));
    let now = i64::try_from(crate::world::START).unwrap();
    assert!((now..now + 5).contains(&p.stat("a").unwrap().times[1].seconds));
}

/// A file server without room for a buffer answers `LimitReached`. It signals nobody when it has room
/// again, so the layer looks again by itself.
#[test]
fn a_file_server_that_is_too_busy() {
    let p = Program::new();
    p.put("/home/a", b"text");
    let how = How::from_number(1).unwrap();
    let stream = p.init_files().open("/home/a", how).unwrap().stream;
    stream.let_in(number(PROGRAM)).unwrap();
    // The descriptor is from the start page, and this program has not asked the server yet.
    let object = Object::Stream(Open {
        service: name("files"),
        number: stream.number(),
    });
    let usage = Use::READ;
    let mut layer = p.layer.borrow_mut();
    let file = layer.table.open(Description { object, usage }, false);
    drop(layer);
    let file = file.unwrap();
    let before = p.limit_files(None);
    p.after(1_500, move || {
        p.limit_files(Some(before));
    });
    assert_eq!(p.read(file, 9), Ok(b"text".to_vec()));
    // It has waited, and has not only tried again and again.
    assert!(p.waits.get() > 0);
}
