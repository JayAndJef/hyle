//! The functions of `runtime::files` and `runtime::streams`, against the server.
//!
//! The other modules test the rules. Here it only matters that both sides understand each
//! other.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::fmt::Write as _;

use protocol::files::{
    Create, EntryKind, FULL, How, IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY, Rights, TOO_FAR,
};
use protocol::streams::{Direction, Kind};
use protocol::{Argument, Error, Failure, Name, ProgramNumber};
use runtime::files::{Files, Listed};
use runtime::links::Links;
use runtime::stand_in::{Network, Node, StandIn};
use runtime::streams::{Stream, Writer};

use crate::common::{SERVER, START, World, wrong};
use crate::place::ON_DISK;

/// Makes a file and writes into it from the start.
const MAKE: How = How::Write {
    also_read: false,
    append: false,
    create: Create::IfMissing,
    empty: false,
};

/// Does the same, and reads too.
const MAKE_AND_READ: How = How::Write {
    also_read: true,
    append: false,
    create: Create::IfMissing,
    empty: false,
};

fn number(number: u64) -> ProgramNumber {
    ProgramNumber::new(number).unwrap()
}

fn service() -> Name {
    Name::new("files").unwrap()
}

fn failure<T>(error: Error) -> Result<T, Failure> {
    Err(Failure::Error(error))
}

/// Runs a test in which every program can find the server. `init` has created all of them.
fn with_network(limit: u64, test: impl FnOnce(&Network<'_>, &World<'_>)) {
    let root = StandIn::root();
    let world = World::new(&root, limit);
    let network = Network::new(&root);
    network.add(SERVER, service(), &world.server).unwrap();
    test(&network, &world);
}

/// Runs a test with the functions of `init`.
fn with_files(limit: u64, test: impl FnOnce(Files<'_, Node<'_, '_>>, &World<'_>)) {
    with_network(limit, |network, world| {
        let links = Links::new(network.root(1));
        test(Files::new(links.get(service()).unwrap()), world);
    });
}

/// Makes a file with these contents.
fn fill(files: Files<'_, Node<'_, '_>>, path: &str, bytes: &[u8]) {
    let stream = files.open(path, MAKE).unwrap().stream;
    stream.write(bytes).unwrap();
    stream.close().unwrap();
}

#[test]
fn files_are_written_and_read() {
    with_files(400, |files, _| {
        // More than three times what fits into the buffer.
        let bytes: Vec<u8> = (0..800_000_u32)
            .map(|number| (number % 249) as u8)
            .collect();
        let opened = files.open("/home/a", MAKE_AND_READ).unwrap();
        assert_eq!(opened.size, 0);
        assert_eq!(opened.stream.write(&bytes), Ok(()));
        assert_eq!(files.read_all("/home/a"), Ok(bytes.clone()));
        assert_eq!(files.open("home/a", How::Read).unwrap().size, 800_000);

        assert_eq!(files.move_to(opened.stream, 799_998), Ok(800_000));
        let mut part = [0; 5];
        assert_eq!(opened.stream.read(&mut part), Ok(2));
        assert_eq!(part, [bytes[799_998], bytes[799_999], 0, 0, 0]);
        assert_eq!(opened.stream.read(&mut part), Ok(0));
        assert_eq!(opened.stream.close(), Ok(()));
        assert_eq!(opened.stream.close(), failure(Error::NotFound));

        assert_eq!(files.read_all("/none"), failure(Error::NotFound));
        assert_eq!(files.read_all("/home"), failure(IS_A_FOLDER));
        assert_eq!(
            files.open("", How::Read).unwrap_err(),
            Failure::Error(wrong(1))
        );
    });
}

#[test]
fn every_way_to_open_reaches_the_server() {
    with_files(100, |files, _| {
        let open = |append, create, empty| {
            let how = How::Write {
                also_read: false,
                append,
                create,
                empty,
            };
            let opened = files.open("a", how)?;
            opened.stream.write(b"ab")?;
            opened.stream.close()?;
            files.read_all("a")
        };
        assert_eq!(open(false, Create::Never, false), failure(Error::NotFound));
        assert_eq!(open(false, Create::MustBeNew, false), Ok(b"ab".to_vec()));
        assert_eq!(
            open(false, Create::MustBeNew, false),
            failure(Error::AlreadyExists)
        );
        assert_eq!(open(true, Create::Never, false), Ok(b"abab".to_vec()));
        assert_eq!(open(false, Create::IfMissing, false), Ok(b"abab".to_vec()));
        assert_eq!(open(false, Create::IfMissing, true), Ok(b"ab".to_vec()));
    });
}

#[test]
fn a_long_folder_is_listed_completely() {
    with_files(3_000, |files, world| {
        world.clock.set(2_000);
        assert_eq!(files.list("/home"), Ok(vec![]));
        // More than twice what fits into the buffer, so it takes three requests.
        let name = |number: usize| format!("{number:04}{}", "n".repeat(248));
        for number in 0..2_100 {
            files
                .make_folder(&format!("/home/{}", name(number)))
                .unwrap();
        }
        fill(files, "/home/z", b"12345");
        let list = files.list("/home/").unwrap();
        assert_eq!(list.len(), 2_101);
        for (number, listed) in list.iter().take(2_100).enumerate() {
            assert_eq!(
                (&listed.name, listed.kind),
                (&name(number), EntryKind::Folder)
            );
        }
        let last = Listed {
            name: "z".into(),
            kind: EntryKind::File,
            size: 5,
            time: 2_000,
        };
        assert_eq!(list.last(), Some(&last));
        assert_eq!(files.list("/none"), failure(Error::NotFound));
        assert_eq!(files.list("/home/z"), failure(NOT_A_FOLDER));
    });
}

#[test]
fn folders_and_files_are_made_renamed_and_removed() {
    with_files(100, |files, _| {
        assert_eq!(files.make_folder("a"), Ok(()));
        assert_eq!(files.make_folder("a"), failure(Error::AlreadyExists));
        fill(files, "a/x", b"text");
        assert_eq!(files.rename("a/x", "a/longer name"), Ok(()));
        assert_eq!(files.read_all("a/longer name"), Ok(b"text".to_vec()));
        assert_eq!(files.rename("a", "a/b"), failure(wrong(2)));
        assert_eq!(files.remove("a", EntryKind::Folder), failure(NOT_EMPTY));
        assert_eq!(
            files.remove("a/longer name", EntryKind::Folder),
            failure(NOT_A_FOLDER)
        );
        assert_eq!(files.remove("a/longer name", EntryKind::File), Ok(()));
        assert_eq!(files.remove("a", EntryKind::Folder), Ok(()));
        assert_eq!(files.look_up("a"), failure(Error::NotFound));

        // The runtime refuses these itself, with the error that the server would return.
        let too_long = "x/".repeat(513);
        assert_eq!(files.make_folder(&too_long), failure(wrong(1)));
        assert_eq!(files.rename(&too_long, "a"), failure(wrong(1)));
        assert_eq!(files.rename("a", &too_long), failure(wrong(2)));
        assert_eq!(files.rename("a", ""), failure(wrong(2)));
    });
}

#[test]
fn look_up_and_kind_name_the_same_file() {
    with_files(100, |files, world| {
        world.clock.set(5_000);
        fill(files, "/a", b"text");
        let found = files.look_up("/a").unwrap();
        assert_eq!(
            (found.kind, found.size, found.time),
            (EntryKind::File, 4, 5_000)
        );
        let folder = files.look_up("/").unwrap();
        assert_eq!((folder.kind, folder.size), (EntryKind::Folder, 0));
        assert_ne!(folder.number, found.number);

        let stream = files.open("/a", How::Read).unwrap().stream;
        assert_eq!(
            stream.kind(),
            Ok((Kind::File(found.number), Direction::Read))
        );
        let stream = files.open("/a", MAKE).unwrap().stream;
        assert_eq!(
            stream.kind(),
            Ok((Kind::File(found.number), Direction::Write))
        );
        let stream = files.open("/a", MAKE_AND_READ).unwrap().stream;
        assert_eq!(
            stream.kind(),
            Ok((Kind::File(found.number), Direction::Both))
        );
        let unknown = Stream::new(files.link(), 1_000);
        assert_eq!(unknown.kind(), failure(Error::NotFound));
    });
}

#[test]
fn a_position_that_no_file_can_have_is_too_far() {
    with_files(1_000, |files, _| {
        let stream = files.open("/a", MAKE).unwrap().stream;
        assert_eq!(files.move_to(stream, 1 << 48), failure(TOO_FAR));
        assert_eq!(files.move_to(stream, (1 << 48) - 1), Ok(0));
        assert_eq!(files.move_to(stream, (1 << 20) + 1), Ok(0));
        assert_eq!(stream.write(b"x"), failure(TOO_FAR));
        assert_eq!(files.move_to(stream, 1 << 20), Ok(0));
        assert_eq!(stream.write(b"x"), Ok(()));
        assert_eq!(files.look_up("/a").unwrap().size, (1 << 20) + 1);
    });
}

#[test]
fn space_and_a_full_server() {
    if ON_DISK {
        // This counts Pages in RAM. `failures` has a test for a full disk.
        return;
    }
    with_files(10, |files, _| {
        let (pages, start) = files.space().unwrap();
        assert_eq!(pages, 10);
        let stream = files.open("/a", MAKE).unwrap().stream;
        assert_eq!(files.space(), Ok((10, start - 1)));
        assert_eq!(stream.write(&[b'x'; 100_000]), failure(FULL));
        assert_eq!(files.space(), Ok((10, 0)));
        // What fits is written.
        assert_eq!(files.look_up("/a").unwrap().size, (start - 1) * 4_096);
        assert_eq!(files.make_folder("/b"), failure(FULL));
    });
}

#[test]
fn a_program_passes_on_folders_and_streams() {
    with_network(100, |network, _| {
        let links = Links::new(network.root(1));
        let init = Files::new(links.get(service()).unwrap());
        init.make_folder("/home/work").unwrap();
        init.make_folder("/home/work/a").unwrap();
        fill(init, "/home/work/x", b"text");
        let program = number(20);
        let (top, current) = ("/home/work", "/home/work/a");
        assert_eq!(init.let_into(program, top, current, Rights::Read), Ok(()));
        let shared = init.open("/out", MAKE).unwrap().stream;
        assert_eq!(shared.let_in(program), Ok(()));
        assert_eq!(shared.let_in(number(1)), failure(wrong(2)));

        let links = Links::new(network.root(20));
        let link = links.get(service()).unwrap();
        let files = Files::new(link);
        assert_eq!(files.folder(), Ok("/a".into()));
        assert_eq!(files.read_all("../x"), Ok(b"text".to_vec()));
        assert_eq!(files.set_folder(".."), Ok(()));
        assert_eq!(files.folder(), Ok("/".into()));
        assert_eq!(files.set_folder("x"), failure(NOT_A_FOLDER));
        assert_eq!(files.make_folder("b"), failure(Error::NotAllowed));
        assert_eq!(Stream::new(link, shared.number()).write(b"from 20"), Ok(()));
        assert_eq!(init.read_all("/out"), Ok(b"from 20".to_vec()));

        // Another one gets nothing, because all of it is taken back.
        let other = number(21);
        assert_eq!(init.let_into(other, "/", "/", Rights::ReadWrite), Ok(()));
        assert_eq!(shared.let_in(other), Ok(()));
        assert_eq!(init.link().take_back(other), Ok(()));
        let links = Links::new(network.root(21));
        let link = links.get(service()).unwrap();
        assert_eq!(Files::new(link).folder(), failure(Error::NotAllowed));
        let stream = Stream::new(link, shared.number());
        assert_eq!(stream.write(b"x"), failure(Error::NotFound));

        // The stream lives on with program 20, and ends with it.
        assert_eq!(shared.close(), Ok(()));
        assert_eq!(init.remove("/out", EntryKind::File), Ok(()));
        let (_, free) = init.space().unwrap();
        network.end(20);
        let (_, now) = init.space().unwrap();
        // The page does not say how many blocks the file had.
        assert!(if ON_DISK { now > free } else { now == free + 2 });
    });
}

#[test]
fn errors_of_let_into_name_the_right_word() {
    with_files(100, |files, _| {
        fill(files, "/file", b"");
        files.make_folder("/a").unwrap();
        let let_into =
            |top: &str, current: &str| files.let_into(number(20), top, current, Rights::ReadWrite);
        // Some of these are found by the runtime, and the others by the server.
        let too_long = "x/".repeat(513);
        for path in ["", "a\0", &too_long] {
            let [top, current] = [Argument::Word2, Argument::Word3].map(Error::InvalidArgument);
            assert_eq!(let_into(path, "/"), failure(top));
            assert_eq!(let_into("/", path), failure(current));
        }
        assert_eq!(let_into("/a", "/"), failure(wrong(3)));
        assert_eq!(let_into("/none", "/"), failure(Error::NotFound));
        assert_eq!(let_into("/", "/file"), failure(NOT_A_FOLDER));
        let itself = files.let_into(number(1), "/", "/", Rights::Read);
        assert_eq!(itself, failure(wrong(1)));
    });
}

#[test]
fn a_writer_prints_into_a_file() {
    with_files(100, |files, world| {
        let stream = files.open("/a", MAKE).unwrap().stream;
        let mut writer = Writer::to_stream(stream);
        let mut expected = String::new();
        for line in 0..1_000 {
            writeln!(writer, "line {line}").unwrap();
            writeln!(expected, "line {line}").unwrap();
        }
        assert_eq!(writer.finish(), Ok(()));
        assert_eq!(files.read_all("/a"), Ok(expected.into_bytes()));
        assert_eq!(files.look_up("/a").unwrap().time, START);
        world.clock.set(START + 1);
        write!(Writer::to_stream(stream), "end").unwrap();
        assert_eq!(files.look_up("/a").unwrap().time, START + 1);
    });
}
