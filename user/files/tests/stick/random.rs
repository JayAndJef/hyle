//! Several programs at once on a stick, compared with a simple model. Their requests wait together,
//! and the model carries them out in the order in which they have come.

use std::collections::{BTreeMap, VecDeque};

use protocol::Error;
use protocol::files::{IS_A_FOLDER, NOT_A_FOLDER, NOT_EMPTY};

use crate::tree::{Tree, key, lies_in};
use crate::world::{
    CLOSE, FOLDER, LIST, LOOK_UP, MAKE_FOLDER, MOVE_TO, OPEN, Program, READ, REMOVE, RENAME,
    SET_FOLDER, WRITE, Waiting, World, wrong,
};

/// Numbers that look random, and are the same in each run.
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        // The generator "SplitMix64".
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ mixed >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        (mixed ^ mixed >> 31) % end
    }

    fn choose<T: Copy>(&mut self, all: &[T]) -> T {
        let index = self.below(all.len() as u64);
        all[usize::try_from(index).unwrap()]
    }
}

#[derive(Clone, Debug)]
enum Step {
    LookUp(String),
    List(String),
    MakeFolder(String),
    Remove(String, u64),
    Rename(String, String),
    Open(String, u64),
    Read(u64, u64),
    Write(u64, Vec<u8>),
    MoveTo(u64, u64),
    SetFolder(String),
}

#[derive(Clone, Debug)]
struct Stream {
    path: String,
    how: u64,
    position: u64,
}

/// What the model knows about a program.
struct Seen {
    top: String,
    current: String,
    can_write: bool,
    streams: BTreeMap<u64, Stream>,
}

impl Seen {
    /// Returns the path from the top of the stick on, and whether it ends with `/`.
    fn resolve(&self, path: &str) -> (String, bool) {
        let start = if path.starts_with('/') {
            &self.top
        } else {
            &self.current
        };
        let split = |path: &str| -> Vec<String> {
            let names = path.split('/').filter(|name| !name.is_empty());
            names.map(str::to_owned).collect()
        };
        let mut names = split(start);
        let least = split(&self.top).len();
        for name in split(path) {
            match &*name {
                "." => {}
                ".." => names.truncate(names.len().saturating_sub(1).max(least)),
                _ => names.push(name),
            }
        }
        (names.join("/"), path.ends_with('/'))
    }
}

struct Model {
    tree: Tree,
    programs: Vec<Seen>,
}

/// What an answer can be: words, or one of these errors. The page does not say at which place the
/// rule for open files counts, so there can be two.
type Expected = Result<(), Vec<Error>>;

impl Model {
    fn is_open(&self, path: &str) -> bool {
        let mut streams = self
            .programs
            .iter()
            .flat_map(|program| program.streams.values());
        streams.any(|stream| key(&stream.path) == key(path))
    }

    fn holds_open(&self, folder: &str) -> bool {
        let mut streams = self
            .programs
            .iter()
            .flat_map(|program| program.streams.values());
        streams.any(|stream| lies_in(&stream.path, folder))
    }

    /// Carries out one step, and checks the answer of the file server.
    fn check(&mut self, index: usize, step: &Step, answer: Result<[u64; 4], Error>, buffer: &[u8]) {
        let program = &self.programs[index];
        let (top, can_write) = (program.top.clone(), program.can_write);
        let text = format!("program {index} at {:?}: {step:?}", program.current);
        // "If somebody renames such a folder, the program gets `NotFound` from then on": it cannot
        // make its own top folder again.
        let lost = self.tree.find(&top).err();
        let makes = match step {
            Step::MakeFolder(path) | Step::Open(path, _) => vec![path],
            Step::Rename(old, new) => vec![old, new],
            _ => Vec::new(),
        };
        let mut paths = makes.iter().map(|path| program.resolve(path).0);
        if let Some(error) = lost
            && paths.any(|path| key(&path) == key(&top))
        {
            assert_eq!(answer, Err(error), "{text}");
            return;
        }
        let expected: Expected = match step {
            Step::LookUp(path) => {
                let (path, has_slash) = program.resolve(path);
                match self.tree.find(&path) {
                    Ok(node) if has_slash && node.bytes.is_some() => Err(vec![NOT_A_FOLDER]),
                    Ok(node) => {
                        let size = node.bytes.as_ref().map_or(0, |bytes| bytes.len() as u64);
                        let kind = if node.bytes.is_some() { 1 } else { 2 };
                        let [found, length, _, number] =
                            answer.unwrap_or_else(|error| panic!("{text}: {error:?}"));
                        assert_eq!((found, length), (kind, size), "{text}");
                        assert_eq!(number >> 62, 1);
                        Ok(())
                    }
                    Err(error) => Err(vec![error]),
                }
            }
            Step::List(path) => match self.tree.find(&program.resolve(path).0) {
                Ok(node) if node.bytes.is_some() => Err(vec![NOT_A_FOLDER]),
                Ok(node) => {
                    let mut place = 0;
                    for (name, child) in self.tree.children(&node.path) {
                        let size = child.bytes.as_ref().map_or(0, |bytes| bytes.len() as u64);
                        assert_eq!(
                            buffer[place..place + 8],
                            size.to_le_bytes(),
                            "{text}: {name}"
                        );
                        let end = place + 18 + name.len();
                        assert_eq!(&buffer[place + 18..end], name.as_bytes(), "{text}");
                        place = end;
                    }
                    assert_eq!(answer, Ok([place as u64, 0, 0, 0]), "{text}");
                    Ok(())
                }
                Err(error) => Err(vec![error]),
            },
            Step::MakeFolder(path) => {
                let path = program.resolve(path).0;
                match self.tree.find(&path) {
                    Ok(_) => Err(vec![Error::AlreadyExists]),
                    Err(Error::NotFound) if self.tree.way(&path).is_ok() && !can_write => {
                        Err(vec![Error::NotAllowed])
                    }
                    Err(Error::NotFound) => self.tree.make_folder(&path).map_err(|e| vec![e]),
                    Err(error) => Err(vec![error]),
                }
            }
            Step::Remove(path, kind) => {
                let (path, has_slash) = program.resolve(path);
                match self.tree.find(&path) {
                    Err(error) => Err(vec![error]),
                    Ok(node) => match (node.bytes.is_some(), kind) {
                        (true, 2) => Err(vec![NOT_A_FOLDER]),
                        (true, _) if has_slash => Err(vec![NOT_A_FOLDER]),
                        (false, 1) => Err(vec![IS_A_FOLDER]),
                        _ if key(&path) == key(&top) || !can_write || self.is_open(&path) => {
                            Err(vec![Error::NotAllowed])
                        }
                        // See the test `removing_a_folder_with_an_open_file`.
                        _ if self.holds_open(&path) => Err(vec![NOT_EMPTY, Error::NotAllowed]),
                        _ => self
                            .tree
                            .remove(&path, *kind == 2)
                            .map_err(|error| vec![error]),
                    },
                }
            }
            Step::Rename(old, new) => {
                let (old, has_slash) = program.resolve(old);
                let (new, new_has_slash) = program.resolve(new);
                self.rename((&old, has_slash), (&new, new_has_slash), &top, can_write)
            }
            Step::Open(path, how) => {
                let (path, has_slash) = program.resolve(path);
                let expected = self.open((&path, has_slash), *how, can_write);
                if let (Ok((path, size)), Ok([stream, found, 0, 0])) = (&expected, answer) {
                    assert_eq!(found, *size, "{text}");
                    let stream_of_model = Stream {
                        path: path.clone(),
                        how: *how,
                        position: 0,
                    };
                    let streams = &mut self.programs[index].streams;
                    assert!(streams.insert(stream, stream_of_model).is_none(), "{text}");
                }
                expected.map(drop).map_err(|error| vec![error])
            }
            Step::Read(stream, most) => {
                let stream = self.programs[index].streams.get_mut(stream).unwrap();
                let bytes = self
                    .tree
                    .read(&stream.path, stream.position, *most)
                    .unwrap();
                stream.position += bytes.len() as u64;
                assert_eq!(answer, Ok([bytes.len() as u64, 0, 0, 0]), "{text}");
                assert!(buffer.starts_with(&bytes), "{text}");
                Ok(())
            }
            Step::Write(stream, bytes) => {
                let stream = self.programs[index].streams.get_mut(stream).unwrap();
                let position = (stream.how & 4 == 0).then_some(stream.position);
                let size = self.tree.write(&stream.path, position, bytes).unwrap();
                let start = position.unwrap_or(size - bytes.len() as u64);
                stream.position = start + bytes.len() as u64;
                assert_eq!(answer, Ok([bytes.len() as u64, 0, 0, 0]), "{text}");
                Ok(())
            }
            Step::MoveTo(stream, position) => {
                let stream = self.programs[index].streams.get_mut(stream).unwrap();
                stream.position = *position;
                let size = self.tree.find(&stream.path).unwrap().bytes.unwrap().len();
                assert_eq!(answer, Ok([size as u64, 0, 0, 0]), "{text}");
                Ok(())
            }
            Step::SetFolder(path) => match self.tree.find(&program.resolve(path).0) {
                Ok(node) if node.bytes.is_some() => Err(vec![NOT_A_FOLDER]),
                Ok(node) => {
                    self.programs[index].current = node.path;
                    Ok(())
                }
                Err(error) => Err(vec![error]),
            },
        };
        match (expected, answer) {
            (Ok(()), Ok(_)) => {}
            (Err(errors), Err(error)) if errors.contains(&error) => {}
            (expected, answer) => panic!("{text}: {answer:?} instead of {expected:?}"),
        }
    }

    fn open(
        &mut self,
        (path, has_slash): (&str, bool),
        how: u64,
        can_write: bool,
    ) -> Result<(String, u64), Error> {
        let found = self.tree.find(path);
        let changes = how & 2 != 0;
        match &found {
            Ok(node) if node.bytes.is_none() => return Err(IS_A_FOLDER),
            Ok(_) | Err(Error::NotFound) if self.tree.way(path).is_ok() => {
                if has_slash {
                    return Err(NOT_A_FOLDER);
                }
                if found.is_err() && how & 8 == 0 {
                    return Err(Error::NotFound);
                }
                if found.is_ok() && how & 32 != 0 {
                    return Err(Error::AlreadyExists);
                }
                if changes && !can_write {
                    return Err(Error::NotAllowed);
                }
            }
            Ok(_) => {}
            Err(error) => return Err(*error),
        }
        let node = self.tree.open(path, how)?;
        Ok((node.path, node.bytes.unwrap().len() as u64))
    }

    fn rename(
        &mut self,
        (old, has_slash): (&str, bool),
        (new, new_has_slash): (&str, bool),
        top: &str,
        can_write: bool,
    ) -> Expected {
        self.tree.way(old).map_err(|error| vec![error])?;
        self.tree.way(new).map_err(|error| vec![error])?;
        let node = self.tree.find(old).map_err(|error| vec![error])?;
        let is_file = node.bytes.is_some();
        if is_file && has_slash {
            return Err(vec![NOT_A_FOLDER]);
        }
        if key(old) == key(top) || !can_write {
            return Err(vec![Error::NotAllowed]);
        }
        let result = self.try_rename((old, is_file), (new, new_has_slash));
        // "`/usb` itself can be neither removed nor renamed", and not be replaced either.
        let is_fixed = new.is_empty() && result.is_err();
        if is_fixed
            || self.holds_open(old)
            || (self.holds_open(new) && result.is_err())
            || self.is_open(new)
        {
            let mut errors = vec![Error::NotAllowed];
            errors.extend(result.err());
            return Err(errors);
        }
        result.map_err(|error| vec![error])?;
        self.tree.rename(old, new).map_err(|error| vec![error])
    }

    /// Returns with which error it would fail, by the rules from the fourth on.
    fn try_rename(
        &self,
        (old, is_file): (&str, bool),
        (new, has_slash): (&str, bool),
    ) -> Result<(), Error> {
        if key(old) == key(new) {
            return Ok(());
        }
        if !is_file && lies_in(new, old) {
            return Err(wrong(2));
        }
        let other = self.tree.find(new).ok();
        match &other {
            Some(other) if is_file && other.bytes.is_none() => return Err(IS_A_FOLDER),
            Some(other) if !is_file && other.bytes.is_some() => return Err(NOT_A_FOLDER),
            _ if is_file && has_slash => return Err(NOT_A_FOLDER),
            Some(_) if !self.tree.children(new).is_empty() => return Err(NOT_EMPTY),
            _ => {}
        }
        Ok(())
    }
}

/// Returns a path that often leads to something, in letters of any case.
fn path(random: &mut Random) -> String {
    let mut path = String::new();
    if random.below(2) == 0 {
        path.push('/');
    }
    for index in 0..1 + random.below(3) {
        if index > 0 {
            path.push_str(random.choose(&["/", "/", "/", "//"]));
        }
        path.push_str(random.choose(&[
            "a", "A", "a", "b", "B", "Top", "top", "tOp", "straße", "STRASSE", "é", "É", "..", ".",
        ]));
    }
    if random.below(8) == 0 {
        path.push('/');
    }
    path
}

fn step(random: &mut Random, seen: &Seen) -> Step {
    let streams: Vec<_> = seen
        .streams
        .iter()
        .map(|(number, stream)| (*number, stream.how))
        .collect();
    if !streams.is_empty() && random.below(2) == 0 {
        let (stream, how) = random.choose(&streams);
        match random.below(3) {
            0 => return Step::MoveTo(stream, random.below(400)),
            1 if how & 2 != 0 => {
                let byte = u8::try_from(random.below(256)).unwrap();
                return Step::Write(
                    stream,
                    vec![byte; usize::try_from(1 + random.below(200)).unwrap()],
                );
            }
            _ if how & 1 != 0 => return Step::Read(stream, 1 + random.below(300)),
            _ => {}
        }
    }
    match random.below(9) {
        0 => Step::LookUp(path(random)),
        1 => Step::List(path(random)),
        2 | 3 => Step::MakeFolder(path(random)),
        4 => Step::Remove(path(random), 1 + random.below(2)),
        5 => Step::Rename(path(random), path(random)),
        6 | 7 => {
            let how = random.choose(&[
                1,
                1,
                3,
                2 | 4,
                3 | 8,
                3 | 8,
                2 | 4 | 8,
                3 | 8 | 16,
                2 | 8 | 32,
            ]);
            Step::Open(path(random), how)
        }
        _ => Step::SetFolder(path(random)),
    }
}

fn begin(program: &Program<'_>, step: &Step) -> Waiting {
    let put = |path: &str| program.put(path.as_bytes());
    match step {
        Step::LookUp(path) => program.begin(LOOK_UP, &[put(path)]),
        Step::List(path) => program.begin(LIST, &[put(path), 0]),
        Step::MakeFolder(path) => program.begin(MAKE_FOLDER, &[put(path)]),
        Step::Remove(path, kind) => program.begin(REMOVE, &[put(path), *kind]),
        Step::Rename(old, new) => program.begin(RENAME, &program.put_both(old, new)),
        Step::Open(path, how) => program.begin(OPEN, &[put(path), *how]),
        Step::Read(stream, most) => program.begin(READ, &[*stream, *most]),
        Step::Write(stream, bytes) => program.begin(WRITE, &[*stream, program.put(bytes)]),
        Step::MoveTo(stream, position) => program.begin(MOVE_TO, &[*stream, *position]),
        Step::SetFolder(path) => program.begin(SET_FOLDER, &[put(path)]),
    }
}

#[test]
fn many_programs_at_once() {
    let mut worked = 0;
    for seed in 0..400 {
        let mut random = Random(seed);
        let tree = Tree::default()
            .file("a", b"first")
            .folder("Top")
            .file("Top/B", b"second")
            .folder("Top/a");
        let world = World::with(tree.clone());
        let init = world.init();
        let views = [
            ("", "", 3),
            ("Top", "Top", 3),
            ("Top", "Top/a", 3),
            ("", "Top", 1),
            ("Top/a", "Top/a", 3),
        ];
        let mut programs = Vec::new();
        let mut model = Model {
            tree,
            programs: Vec::new(),
        };
        for (number, (top, current, rights)) in (2..).zip(views) {
            let [a, b] = [top, current].map(|path| format!("/usb/{path}"));
            let child = world.child(number, &init, &a, &b, rights);
            // The first request uses the admission.
            child.look_up(".").unwrap();
            programs.push(child);
            model.programs.push(Seen {
                top: top.to_owned(),
                current: current.to_owned(),
                can_write: rights == 3,
                streams: BTreeMap::new(),
            });
        }
        let mut queue: VecDeque<(usize, Step, Waiting)> = VecDeque::new();
        for _ in 0..300 {
            let index = usize::try_from(random.below(5)).unwrap();
            if random.below(2) == 0 && !queue.iter().any(|(other, ..)| *other == index) {
                // This needs no stick, and would change the answers of those that wait.
                if queue.is_empty()
                    && random.below(3) == 0
                    && let Some((stream, _)) = model.programs[index].streams.pop_first()
                {
                    assert_eq!(programs[index].ask_now(CLOSE, &[stream]), Ok([0; 4]));
                    continue;
                }
                let step = step(&mut random, &model.programs[index]);
                let waiting = begin(&programs[index], &step);
                queue.push_back((index, step, waiting));
            } else {
                world.step();
            }
            while let Some((index, step, waiting)) = queue.front()
                && let Some(answer) = waiting.result()
            {
                let buffer = programs[*index].get(65_536);
                model.check(*index, step, answer, &buffer);
                worked += u32::from(answer.is_ok());
                queue.pop_front();
            }
            assert!(
                queue.iter().all(|(_, _, waiting)| waiting.is_waiting()),
                "out of turn"
            );
            if queue.is_empty() {
                compare(&world, &model, &programs);
            }
        }
    }
    assert!(worked > 8_000, "{worked}");
}

fn compare(world: &World, model: &Model, programs: &[Program<'_>]) {
    let list = |tree: &Tree| -> Vec<_> {
        let nodes = tree.nodes.values();
        nodes
            .map(|node| (node.path.clone(), node.bytes.clone()))
            .collect()
    };
    assert_eq!(list(&world.stick.get().tree()), list(&model.tree));
    for (program, seen) in programs.iter().zip(&model.programs) {
        let [length, ..] = program.ask_now(FOLDER, &[]).unwrap();
        let folder = String::from_utf8(program.get(length)).unwrap();
        let expected = &seen.current[seen.top.len()..];
        let expected = if expected.starts_with('/') {
            expected.to_owned()
        } else {
            format!("/{expected}")
        };
        assert_eq!(key(&folder), key(&expected), "the current folder");
    }
}
