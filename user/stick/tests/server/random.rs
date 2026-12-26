//! Many jobs in a row against a simple model, and images with random damage.

use std::cell::Cell;
use std::rc::Rc;

use proptest::prelude::*;
use proptest::sample::select;
use protocol::files::{
    Create, DISK_FAILED, EntryKind, How, IS_A_FOLDER, MAX_GAP, NOT_A_FOLDER, NOT_EMPTY, TOO_FAR,
};
use protocol::{Argument, Error};
use stick::Job;

use super::image::{self, FAT12, FAT16, FAT32, KINDS, Kind};
use super::paper::{Misstep, Stick};
use super::table::{Ended, Table, listed, values, writing};

/// A file, or a folder with its entries.
#[derive(Clone, Debug)]
enum Node {
    File(Vec<u8>),
    Folder(Entries),
}

/// How a job must end: its first two values, the path or the names in the list, and the bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Expected {
    values: [u64; 2],
    path: Option<String>,
    names: Option<Vec<String>>,
    bytes: Option<Vec<u8>>,
}

/// Returns whether two names mean the same entry.
fn is_same(one: &str, other: &str) -> bool {
    // No name in these tests has a letter for which this differs from the rule of the server.
    one.to_uppercase() == other.to_uppercase()
}

/// The entries of a folder.
type Entries = Vec<(String, Node)>;

/// A folder, its written path, and the last name of a path that leads into it.
type Parent<'m, 'p> = (&'m mut Entries, String, &'p str);

/// Returns the entry of a folder with this name.
fn entry<'a>(entries: &'a mut [(String, Node)], name: &str) -> Option<&'a mut (String, Node)> {
    entries.iter_mut().find(|(own, _)| is_same(own, name))
}

/// Everything on the stick, from the top on.
struct Model(Entries);

impl Model {
    /// Returns the entries of the folder in which a path ends, its written path, and the last
    /// name.
    fn parent<'p>(&mut self, path: &'p str) -> Result<Parent<'_, 'p>, Error> {
        let mut names: Vec<_> = path.split('/').collect();
        let last = names.pop().unwrap();
        let mut entries = &mut self.0;
        let mut written = String::new();
        for name in names {
            let (own, node) = entry(entries, name).ok_or(Error::NotFound)?;
            let Node::Folder(inside) = node else {
                return Err(NOT_A_FOLDER);
            };
            written += own;
            written.push('/');
            entries = inside;
        }
        Ok((entries, written, last))
    }

    fn file(&mut self, path: &str) -> Result<&mut Vec<u8>, Error> {
        if path.is_empty() {
            return Err(IS_A_FOLDER);
        }
        let (entries, _, name) = self.parent(path)?;
        match entry(entries, name) {
            Some((_, Node::File(bytes))) => Ok(bytes),
            Some(_) => Err(IS_A_FOLDER),
            None => Err(Error::NotFound),
        }
    }

    fn describe(written: &str, name: &str, node: &Node) -> Expected {
        let values = match node {
            Node::File(bytes) => [1, bytes.len() as u64],
            Node::Folder(_) => [2, 0],
        };
        Expected {
            values,
            path: Some(format!("{written}{name}")),
            ..Expected::default()
        }
    }

    /// Does what a job should do.
    fn carry_out(&mut self, job: &Job, data: &[u8]) -> Result<Expected, Error> {
        let nothing = Expected::default();
        match job {
            Job::LookUp { path } if path.is_empty() => Ok(Expected {
                values: [2, 0],
                path: Some(String::new()),
                ..nothing
            }),
            Job::LookUp { path } => {
                let (entries, written, name) = self.parent(path)?;
                let (own, node) = entry(entries, name).ok_or(Error::NotFound)?;
                Ok(Self::describe(&written, own, node))
            }
            Job::List { path, after } => {
                let entries = if path.is_empty() {
                    &self.0
                } else {
                    let (entries, _, name) = self.parent(path)?;
                    match entry(entries, name).ok_or(Error::NotFound)? {
                        (_, Node::Folder(inside)) => inside,
                        _ => return Err(NOT_A_FOLDER),
                    }
                };
                let names = entries.iter().map(|(name, node)| match node {
                    Node::File(_) => (name, name.clone()),
                    Node::Folder(_) => (name, format!("{name}/")),
                });
                let mut names: Vec<_> = names
                    .filter(|(name, _)| after.as_ref().is_none_or(|after| *name > after))
                    .collect();
                names.sort();
                let size: usize = names.iter().map(|(name, _)| name.len() + 18).sum();
                Ok(Expected {
                    values: [size as u64, 0],
                    names: Some(names.into_iter().map(|(_, name)| name).collect()),
                    ..nothing
                })
            }
            Job::MakeFolder { path } => {
                if path.is_empty() {
                    return Err(Error::AlreadyExists);
                }
                let (entries, _, name) = self.parent(path)?;
                if entry(entries, name).is_some() {
                    return Err(Error::AlreadyExists);
                }
                entries.push((name.into(), Node::Folder(Vec::new())));
                Ok(nothing)
            }
            Job::Remove { path, kind } => {
                if path.is_empty() {
                    return Err(match kind {
                        EntryKind::File => IS_A_FOLDER,
                        EntryKind::Folder => Error::NotAllowed,
                    });
                }
                let (entries, _, name) = self.parent(path)?;
                let (_, node) = entry(entries, name).ok_or(Error::NotFound)?;
                match (node, kind) {
                    (Node::Folder(_), EntryKind::File) => return Err(IS_A_FOLDER),
                    (Node::File(_), EntryKind::Folder) => return Err(NOT_A_FOLDER),
                    (Node::Folder(inside), _) if !inside.is_empty() => return Err(NOT_EMPTY),
                    _ => {}
                }
                entries.retain(|(own, _)| !is_same(own, name));
                Ok(nothing)
            }
            Job::Rename { path, new } => self.rename(path, new).map(|()| nothing),
            Job::Read {
                path,
                position,
                bytes,
            } => {
                let file = self.file(path)?;
                let start = file.len().min(*position as usize);
                let end = file.len().min(start + bytes);
                Ok(Expected {
                    values: [(end - start) as u64, 0],
                    bytes: Some(file[start..end].to_vec()),
                    ..nothing
                })
            }
            Job::Write { path, position } => {
                let file = self.file(path)?;
                let position = position.map_or(file.len(), |position| position as usize);
                if position > file.len() + MAX_GAP as usize {
                    return Err(TOO_FAR);
                }
                file.resize(file.len().max(position + data.len()), 0);
                file[position..position + data.len()].copy_from_slice(data);
                Ok(Expected {
                    values: [data.len() as u64, file.len() as u64],
                    ..nothing
                })
            }
            Job::Open { path, how } => {
                if path.is_empty() {
                    return Err(IS_A_FOLDER);
                }
                let (create, empty) = match how {
                    How::Read => (Create::Never, false),
                    How::Write { create, empty, .. } => (*create, *empty),
                };
                let (entries, written, name) = self.parent(path)?;
                if entry(entries, name).is_none() {
                    if create == Create::Never {
                        return Err(Error::NotFound);
                    }
                    entries.push((name.into(), Node::File(Vec::new())));
                } else if let Some((_, Node::Folder(_))) = entry(entries, name) {
                    return Err(IS_A_FOLDER);
                } else if create == Create::MustBeNew {
                    return Err(Error::AlreadyExists);
                }
                let (own, node) = entry(entries, name).unwrap();
                if empty {
                    *node = Node::File(Vec::new());
                }
                Ok(Self::describe(&written, own, node))
            }
        }
    }

    fn rename(&mut self, path: &str, new: &str) -> Result<(), Error> {
        // Errors on the way to both come first.
        let from = if path.is_empty() {
            None
        } else {
            let (_, written, name) = self.parent(path)?;
            Some((written, name))
        };
        let to = if new.is_empty() {
            None
        } else {
            let (_, written, name) = self.parent(new)?;
            Some((written, name))
        };
        let (from, name) = from.ok_or(Error::NotAllowed)?;
        let (entries, _, _) = self.parent(path)?;
        let (own, node) = entry(entries, name).ok_or(Error::NotFound)?.clone();
        let is_folder = matches!(node, Node::Folder(_));
        let Some((to, new_name)) = to else {
            return Err(if is_folder { NOT_EMPTY } else { IS_A_FOLDER });
        };
        if is_folder && to.starts_with(&format!("{from}{own}/")) {
            return Err(Error::InvalidArgument(Argument::Word2));
        }
        let is_itself = from == to && is_same(name, new_name);
        let (entries, _, _) = self.parent(new)?;
        if let Some((_, there)) = entry(entries, new_name).filter(|_| !is_itself) {
            match (there, is_folder) {
                (Node::Folder(_), false) => return Err(IS_A_FOLDER),
                (Node::File(_), true) => return Err(NOT_A_FOLDER),
                (Node::Folder(inside), true) if !inside.is_empty() => return Err(NOT_EMPTY),
                _ => {}
            }
            entries.retain(|(own, _)| !is_same(own, new_name));
        }
        let (entries, _, _) = self.parent(path)?;
        entries.retain(|(own, _)| !is_same(own, name));
        let (entries, _, _) = self.parent(new)?;
        entries.push((new_name.into(), node));
        Ok(())
    }
}

/// Returns what a job has found, in the form of the model.
fn found(job: &Job, ended: &Ended) -> Result<Expected, Error> {
    let ([first, second, _], path) = values(ended)?;
    let mut found = Expected {
        values: [first, second],
        path: path.map(String::from),
        ..Expected::default()
    };
    match job {
        Job::List { .. } => found.names = Some(listed(ended)),
        Job::Read { .. } => found.bytes = Some(ended.as_ref().unwrap().1.clone()),
        _ => {}
    }
    Ok(found)
}

/// Names that often mean the same entry, short ones and long ones.
fn name() -> impl Strategy<Value = &'static str> {
    select(vec![
        "a",
        "A",
        "b.txt",
        "B.TXT",
        "Ä long näme with 26 letters",
        "ä LONG NÄME with 26 letters",
        "folder",
        "FOLDER",
        "a longer name.text",
    ])
}

/// Paths with up to three names, and now and then the top.
fn path() -> impl Strategy<Value = String> {
    prop_oneof![
        1 => Just(String::new()),
        20 => prop::collection::vec(name(), 1..4).prop_map(|names| names.join("/")),
    ]
}

fn how() -> impl Strategy<Value = How> {
    let create = select(vec![Create::Never, Create::IfMissing, Create::MustBeNew]);
    prop_oneof![
        1 => Just(How::Read),
        4 => (create, any::<bool>()).prop_map(|(create, empty)| writing(create, empty)),
    ]
}

fn position() -> impl Strategy<Value = u64> {
    prop_oneof![0..200_u64, 0..20_000_u64, Just(3_000_000)]
}

/// A job, with the bytes to write.
fn job() -> impl Strategy<Value = (Job, Vec<u8>)> {
    let kind = select(vec![EntryKind::File, EntryKind::Folder]);
    let bytes = || prop_oneof![1..100_usize, 1..20_000_usize];
    let without = |job: Job| (job, Vec::new());
    prop_oneof![
        1 => path().prop_map(move |path| without(Job::LookUp { path })),
        1 => (path(), prop::option::of(name())).prop_map(move |(path, after)| {
            without(Job::List { path, after: after.map(String::from) })
        }),
        3 => path().prop_map(move |path| without(Job::MakeFolder { path })),
        2 => (path(), kind).prop_map(move |(path, kind)| without(Job::Remove { path, kind })),
        3 => (path(), path()).prop_map(move |(path, new)| without(Job::Rename { path, new })),
        2 => (path(), position(), bytes()).prop_map(move |(path, position, bytes)| {
            without(Job::Read { path, position, bytes })
        }),
        4 => (path(), prop::option::of(position()), bytes(), any::<u8>()).prop_map(
            |(path, position, bytes, byte)| (Job::Write { path, position }, vec![byte; bytes])
        ),
        5 => (path(), how()).prop_map(move |(path, how)| without(Job::Open { path, how })),
    ]
}

/// Something between two jobs.
#[derive(Clone, Copy, Debug)]
enum Between {
    Nothing,
    Quiet,
    /// The next command is answered with "I was reset".
    Reset,
    /// A misstep that a second attempt repairs, so many orders later.
    Misstep(usize),
}

fn between() -> impl Strategy<Value = Between> {
    prop_oneof![
        10 => Just(Between::Nothing),
        1 => Just(Between::Quiet),
        1 => Just(Between::Reset),
        1 => (0..30_usize).prop_map(Between::Misstep),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 120, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn many_jobs_do_the_same_as_the_model(
        kind in select(KINDS.to_vec()),
        jobs in prop::collection::vec((job(), between()), 1..60),
    ) {
        let stick = image::in_mbr(kind);
        let writable = stick.writable.clone();
        let before = stick.bytes.clone();
        let mut table = Table::new(stick);
        let mut model = Model(Vec::new());
        let mut expected = Vec::new();
        let last = Rc::new(Cell::new(0));
        for ((job, data), between) in &jobs {
            expected.push(model.carry_out(job, data));
            table.steps.push_back(super::table::Step::Job(job.clone(), data.clone()));
            match *between {
                Between::Nothing => {}
                Between::Quiet => {
                    table.quiet();
                }
                Between::Reset => {
                    table.change(|stick| stick.reasons = [(None, 6, 0x29)].into());
                }
                Between::Misstep(distance) => {
                    // Two that are close together would end everything.
                    let last = Rc::clone(&last);
                    table.change(move |stick| {
                        let order = stick.orders.max(last.get() + 12) + distance;
                        last.set(order);
                        stick.missteps.insert(order, Misstep::Line);
                    });
                }
            }
        }
        let results = table.run();
        prop_assert_eq!(results.len(), jobs.len());
        for (((job, _), _), (result, expected)) in
            jobs.iter().zip(results.iter().zip(expected))
        {
            prop_assert_eq!(found(job, result), expected, "{:?}", job);
        }
        let stick = &table.used[0];
        let start = writable.start as usize * kind.sector;
        let end = writable.end as usize * kind.sector;
        prop_assert!(stick.bytes[..start] == before[..start]);
        prop_assert!(stick.bytes[end..] == before[end..]);
        image::assert_clean(&stick.bytes[start..end]);
    }
}

/// A stick with a few files and folders.
fn furnished(kind: Kind) -> Stick {
    let mut table = Table::new(image::plain(kind));
    for path in ["folder", "folder/a", "folder/a/folder"] {
        table.job(super::table::make_folder(path));
    }
    for path in ["a", "b.txt", "folder/a longer name.text", "folder/a/b.txt"] {
        table.job(super::table::make(path));
        table.write(path, None, &[1; 20_000]);
    }
    table.quiet();
    assert!(table.run().iter().all(Result::is_ok));
    table.used.pop().unwrap().plugged_in_again()
}

/// Bytes at random places, most of them in the parts that say where everything is.
fn damage() -> impl Strategy<Value = Vec<(usize, u8)>> {
    let place = prop_oneof![
        1 => 0..90_usize,
        6 => 512..20_000_usize,
        3 => 0..200_000_usize,
    ];
    let byte = prop_oneof![any::<u8>(), Just(0), Just(0xff), Just(2), Just(0x0f)];
    prop::collection::vec((place, byte), 1..200)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn damaged_images_never_stop_the_server(
        kind in select(vec![FAT12, FAT16, FAT32]),
        damage in damage(),
        jobs in prop::collection::vec(job(), 1..30),
    ) {
        thread_local! {
            static STICKS: Vec<(&'static str, Vec<u8>)> = [FAT12, FAT16, FAT32]
                .map(|kind| (kind.name, furnished(kind).bytes))
                .to_vec();
        }
        let bytes = STICKS.with(|sticks| {
            sticks.iter().find(|(name, _)| *name == kind.name).unwrap().1.clone()
        });
        let sectors = bytes.len() as u64 / 512;
        // The top folder of FAT32 lies behind two tables, which nobody hits by chance.
        let folders = if kind.name == "FAT32" { 1_078 * 512 } else { 0 };
        let mut stick = Stick::new(bytes, 512, 0..sectors);
        for (index, (place, byte)) in damage.iter().enumerate() {
            let place = if index % 2 == 0 { *place } else { place + folders };
            stick.bytes[place] = *byte;
        }
        let mut table = Table::new(stick);
        for (job, data) in &jobs {
            table.steps.push_back(super::table::Step::Job(job.clone(), data.clone()));
        }
        // It does not panic, and it ends. The stick on paper checks where it writes.
        for result in table.run() {
            if let Err(error) = result {
                let is_known = matches!(
                    error,
                    Error::NotFound | Error::AlreadyExists | Error::NotAllowed
                        | Error::InvalidArgument(Argument::Word2)
                        | DISK_FAILED | IS_A_FOLDER | NOT_A_FOLDER | NOT_EMPTY | TOO_FAR
                        | protocol::files::FULL
                );
                prop_assert!(is_known, "{error:?}");
            }
        }
        prop_assert!(table.used[0].orders < 200_000);
    }
}
