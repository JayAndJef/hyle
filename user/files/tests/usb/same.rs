//! The same requests in `/home` and in `/usb`. Everything on the page holds in both places, so the
//! answers must be the same as long as nobody uses what is different there: names that differ
//! only in case, `..`, and files that are open while they go.

use proptest::prelude::*;
use protocol::Error;
use protocol::files::{EntryKind, Rights};

use crate::paper_stick::Paper;
use crate::world::{Program, World};

/// What one of three programs does.
#[derive(Clone, Debug)]
enum Step {
    LookUp(String),
    List(String, String),
    MakeFolder(String),
    Remove(String, EntryKind),
    Rename(String, String),
    SetFolder(String),
    Folder,
    Open(String, u64),
    /// Uses the stream that the program has opened as the last one.
    Read(u64),
    Write(Vec<u8>),
    MoveTo(u64),
    Close,
}

fn name() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["a", "b", "c"])
}

fn path() -> impl Strategy<Value = String> {
    let names = prop::collection::vec(name(), 1..4);
    (any::<bool>(), names, 0..5).prop_map(|(from_top, names, end)| {
        let start = if from_top { "/" } else { "" };
        let end = if end == 0 { "/" } else { "" };
        format!("{start}{}{end}", names.join("/"))
    })
}

fn kind() -> impl Strategy<Value = EntryKind> {
    prop::sample::select(vec![EntryKind::File, EntryKind::Folder])
}

fn step() -> impl Strategy<Value = Step> {
    let hows = vec![1, 2, 3, 6, 10, 11, 14, 19, 26, 42, 43, 58];
    prop_oneof![
        2 => path().prop_map(Step::LookUp),
        2 => (path(), prop_oneof![Just(""), name()])
            .prop_map(|(path, after)| Step::List(path, after.into())),
        5 => path().prop_map(Step::MakeFolder),
        3 => (path(), kind()).prop_map(|(path, kind)| Step::Remove(path, kind)),
        4 => (path(), path()).prop_map(|(old, new)| Step::Rename(old, new)),
        1 => path().prop_map(Step::SetFolder),
        1 => Just(Step::SetFolder("/".into())),
        1 => Just(Step::Folder),
        5 => (path(), prop::sample::select(hows)).prop_map(|(path, how)| Step::Open(path, how)),
        2 => (1..20_u64).prop_map(Step::Read),
        3 => prop::collection::vec(any::<u8>(), 1..20).prop_map(Step::Write),
        1 => (0..40_u64).prop_map(Step::MoveTo),
        1 => Just(Step::Close),
    ]
}

/// A program, and the stream that it has opened as the last one.
struct Side {
    program: Program,
    stream: Option<u64>,
}

impl Side {
    /// Closes the stream.
    fn close(&mut self) {
        if let Some(stream) = self.stream.take() {
            self.program.close(stream).unwrap();
        }
    }

    /// Does this, and returns what the page promises about the answer, in words.
    fn act(&mut self, step: &Step) -> Result<String, Error> {
        let program = &self.program;
        let stream = self.stream.unwrap_or(1_000_000);
        Ok(match step {
            Step::LookUp(path) => {
                let (kind, size, ..) = program.look_up(path)?;
                format!("{kind:?} {size}")
            }
            Step::List(path, after) => format!("{:?}", program.list_once(path, after)?),
            Step::MakeFolder(path) => format!("{:?}", program.make_folder(path)?),
            Step::Remove(path, kind) => format!("{:?}", program.remove(path, *kind)?),
            Step::Rename(old, new) => format!("{:?}", program.rename(old, new)?),
            Step::SetFolder(path) => format!("{:?}", program.set_folder(path)?),
            Step::Folder => program.folder()?,
            Step::Open(path, how) => {
                let (stream, size) = program.open(path, *how)?;
                self.close();
                self.stream = Some(stream);
                format!("{size}")
            }
            Step::Read(most) => format!("{:?}", program.read(stream, *most)?),
            Step::Write(bytes) => format!("{:?}", program.write(stream, bytes)?),
            Step::MoveTo(position) => format!("{:?}", program.move_to(stream, *position)?),
            Step::Close => {
                self.close();
                String::new()
            }
        })
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, ..ProptestConfig::default() })]
    #[test]
    fn both_places_give_the_same_answers(
        steps in prop::collection::vec((0..3_usize, step()), 1..60),
    ) {
        let world = World::empty().stay();
        world.plug_in(Paper::with(&["t/"]));
        world.init().make_folder("/home/t").unwrap();
        // The last one may only read.
        let rights = [Rights::ReadWrite, Rights::ReadWrite, Rights::Read];
        let mut sides = ["/home/t", "/usb/t"].map(|top| {
            let first = if top == "/usb/t" { 20 } else { 30 };
            let mut number = first;
            rights.map(|rights| {
                number += 1;
                let program = world.child(number, (top, top), rights);
                Side { program, stream: None }
            })
        });
        for (index, step) in steps {
            if matches!(step, Step::Remove(..) | Step::Rename(..)) {
                sides.iter_mut().flatten().for_each(Side::close);
            }
            let [home, usb] = sides.each_mut().map(|side| side[index].act(&step));
            prop_assert_eq!(home, usb, "{:?}", step);
        }
        // Whatever is there now is the same too.
        let [home, usb] = ["/home/t", "/usb/t"].map(|top| tree(world.init(), top));
        prop_assert_eq!(home, usb);
    }
}

/// Returns everything in a folder, with the contents of the files.
fn tree(program: &Program, top: &str) -> Vec<(String, Vec<u8>)> {
    let mut tree = Vec::new();
    let mut rest = vec![String::new()];
    while let Some(folder) = rest.pop() {
        let (entries, _) = program.list_once(&format!("{top}{folder}"), "").unwrap();
        for (name, kind, _) in entries {
            let path = format!("{folder}/{name}");
            match kind {
                EntryKind::File => {
                    tree.push((path.clone(), program.contents(&format!("{top}{path}"))));
                }
                EntryKind::Folder => {
                    rest.push(path.clone());
                    tree.push((path, Vec::new()));
                }
            }
        }
    }
    tree
}
