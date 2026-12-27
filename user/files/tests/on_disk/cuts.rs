//! Power cuts at any moment.
//!
//! **How it works:** `init` sends random requests to the server. The disk on paper remembers how
//! it was at each moment: between two blocks that are written, and before and after each flush.
//! Then the test takes some of these moments, and decides at random what becomes of the writes
//! since the last flush: lost, stored, or stored in some sectors only. With this disk it starts
//! a new server, reads the whole tree with requests, and compares.
//!
//! **What must be there** follows from the page:
//!
//! | The power fails | Then there is |
//! |---|---|
//! | After an answer | Exactly what the answers before say |
//! | In a request | The state before it, or that after it |
//! | After `DiskFailed` | The state before or after that request, until the next one that works |
//!
//! Times count too, to the billionth of a second, and so do links with their targets. Each disk is also [checked](crate::check) without the server, before it has
//! started and after. Then the sequence goes on with one of these disks, so a mistake in the
//! repair shows as well.
//!
//! `HYLE_CUTS=100 cargo test -p files --release --test on_disk cuts` runs so many sequences of
//! each kind. 100 of them take half a minute and 0.5 GB of RAM.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::collections::BTreeMap;
use std::rc::Rc;

use files::DiskFiles;
use protocol::Error;
use protocol::files::{DISK_FAILED, FULL};
use runtime::stand_in::StandIn;

use crate::check::check;
use crate::common::*;
use crate::paper::{Dice, Faults, Paper};

/// What is at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// With its bytes.
    File(Rc<Vec<u8>>),
    Folder,
    /// With its target.
    Link(Vec<u8>),
}

/// Seconds and billionths of a second.
type Time = (u64, u32);

/// What is at a path, and the time of its last change.
type Entry = (What, Time);

/// Everything on the disk, so nothing of `/bin`, `/usr` and `/tmp`.
type Tree = BTreeMap<String, Entry>;

/// Reads the whole tree with requests.
pub fn read_tree(init: &Program<'_, '_>) -> Tree {
    let top = init.look_at("/", false).unwrap();
    let mut tree = Tree::from([(String::new(), (What::Folder, top.time))]);
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        for member in init.entries(&format!("{folder}/")).unwrap() {
            let name = String::from_utf8(member.name).unwrap();
            let path = format!("{folder}/{name}");
            if ["/bin", "/usr", "/tmp"].contains(&path.as_str()) {
                continue;
            }
            let what = match member.kind {
                FILE => {
                    let contents = init.contents(&path);
                    assert_eq!(contents.len() as u64, member.size);
                    What::File(Rc::new(contents))
                }
                LINK => {
                    let target = init.read_link(&path).unwrap();
                    assert_eq!(target.len() as u64, member.size);
                    What::Link(target)
                }
                _ => {
                    folders.push(path.clone());
                    What::Folder
                }
            };
            tree.insert(path, (what, member.time));
        }
    }
    tree
}

/// Compares two trees. Returns where they differ first.
fn difference(left: &Tree, right: &Tree) -> Option<String> {
    let paths = left.keys().chain(right.keys());
    let show = |tree: &Tree, path| {
        let entry = tree.get(path);
        entry.map(|(what, time)| match what {
            What::File(bytes) => format!("{} bytes, {time:?}", bytes.len()),
            What::Folder => format!("a folder, {time:?}"),
            What::Link(target) => format!("a link to {}, {time:?}", target.escape_ascii()),
        })
    };
    paths.into_iter().find_map(|path| {
        (left.get(path) != right.get(path))
            .then(|| format!("{path}: {:?} or {:?}", show(left, path), show(right, path)))
    })
}

/// Which disks a run uses, and what goes wrong there.
#[derive(Clone, Copy, Debug)]
struct Plan {
    blocks: u64,
    faults: Faults,
    /// The longest write.
    most: u64,
    steps: u64,
    /// How often the power fails before the run ends.
    starts: u64,
}

/// A stream, and the file to which it leads.
struct Open {
    stream: u64,
    /// The number of the file.
    file: u64,
    /// `None` if the file was removed.
    path: Option<String>,
    contents: Rc<Vec<u8>>,
}

/// What has happened in all runs, to see that the interesting cases come.
#[derive(Debug, Default)]
struct Counts {
    requests: u64,
    cuts: u64,
    /// Cuts after which there was not the state of the last answer.
    others: u64,
    failed: u64,
    full: u64,
    partial: u64,
    /// How often the server has crashed after a failure.
    crashes: u64,
    /// How often these have worked.
    links: u64,
    sizes: u64,
    times: u64,
}

struct Run<'w, 'a> {
    init: Program<'w, 'a>,
    disk: &'w Paper,
    dice: &'w mut Dice,
    counts: &'w mut Counts,
    now: Time,
    plan: Plan,
    /// What the answers say.
    tree: Tree,
    /// What else can be there after a cut, because of requests with `DiskFailed`.
    others: Vec<Tree>,
    open: Vec<Open>,
    /// A disk with which the next run could begin.
    next: Option<(Paper, Tree)>,
}

fn parent(path: &str) -> String {
    path.rsplit_once('/').unwrap().0.into()
}

impl Run<'_, '_> {
    /// Returns the path of a folder, or of anything else.
    fn choose(&mut self, is_folder: bool) -> Option<String> {
        let paths = self.tree.iter().filter(|(path, (what, _))| {
            (*what == What::Folder) == is_folder && !["", "/home"].contains(&path.as_str())
        });
        let paths: Vec<_> = paths.map(|(path, _)| path.clone()).collect();
        let index = self.dice.below(paths.len().max(1) as u64);
        paths.into_iter().nth(index as usize)
    }

    /// Returns a path in a folder that exists. Something can be there.
    fn place(&mut self) -> String {
        let folder = if self.dice.one_in(3) {
            String::new()
        } else {
            self.choose(true).unwrap_or_else(|| "/home".into())
        };
        let name = ["a", "b", "c", "a longer name"][self.dice.below(4) as usize];
        format!("{folder}/{name}")
    }

    /// Returns so many bytes, which can be packed well or not at all.
    fn bytes(&mut self, count: u64) -> Vec<u8> {
        let byte = self.dice.below(256) as u8;
        if self.dice.one_in(3) {
            return vec![byte; count as usize];
        }
        (0..count).map(|_| self.dice.below(256) as u8).collect()
    }

    /// Notes the answer to a request that should lead to this tree, and lets the power fail at
    /// some moments before and after that. Returns whether it has worked.
    fn settle(&mut self, answer: Result<(), Error>, after: Vec<Tree>) -> bool {
        self.counts.requests += 1;
        let before = self.tree.clone();
        let mut possible = vec![before];
        possible.append(&mut self.others);
        let moments = self.disk.take_moments();
        match answer {
            Ok(()) => {
                let after = after.into_iter().next().unwrap();
                possible.push(after.clone());
                self.cut(moments, &possible);
                // From now on, nothing else is possible.
                let now = self.disk.take_moments();
                self.cut(now, std::slice::from_ref(&after));
                self.tree = after;
                return true;
            }
            Err(DISK_FAILED) => {
                assert_ne!(self.plan.faults.writes + self.plan.faults.flushes, 0);
                self.counts.failed += 1;
                possible.extend(after);
                self.cut(moments, &possible);
            }
            Err(FULL) => {
                self.counts.full += 1;
                self.cut(moments, &possible);
            }
            Err(error) => assert_eq!(error, FULL),
        }
        possible.remove(0);
        possible.dedup();
        self.others = possible;
        false
    }

    /// Lets the power fail at some of these moments. One of the trees must be there then.
    fn cut(&mut self, moments: Vec<crate::paper::Image>, possible: &[Tree]) {
        let count = moments.len() as u64;
        for moment in moments {
            // About one per request, and more if there are few.
            if !self.dice.one_in(count.max(3)) {
                continue;
            }
            self.counts.cuts += 1;
            let disk = moment.after_a_cut(self.dice);
            let nameless = check(&disk);
            assert!(nameless <= 40);
            let files = DiskFiles::open(disk.clone(), 16).unwrap();
            let root = StandIn::root();
            let world = World::with(&root, 50, Some(files));
            world.clock.set_exactly(self.now.0, self.now.1);
            let tree = read_tree(&world.init());
            assert_eq!(check(&disk), 0, "files without a name are left");
            drop(world);
            // There are hundreds of these computers.
            root.server().give_memory_back();
            let found = possible.iter().position(|other| *other == tree);
            let differences: Vec<_> = possible.iter().map(|it| difference(it, &tree)).collect();
            assert!(found.is_some(), "expected or found: {differences:#?}");
            if found != Some(0) {
                self.counts.others += 1;
            }
            self.next = Some((disk, tree));
        }
    }

    /// Returns the tree with another file or folder at a path.
    fn with(&self, path: &str, entry: Entry, is_new: bool) -> Tree {
        let mut tree = self.tree.clone();
        tree.insert(path.into(), entry);
        if is_new {
            tree.get_mut(&parent(path)).unwrap().1 = self.now;
        }
        tree
    }

    /// Opens a file, makes it if it is missing, and empties it sometimes.
    fn open(&mut self) {
        let path = if self.dice.one_in(3) {
            self.place()
        } else {
            self.choose(false).unwrap_or_else(|| "/home/a".into())
        };
        let old = match self.tree.get(&path) {
            // Random links lead anywhere.
            Some((What::Folder | What::Link(_), _)) => return,
            Some((What::File(contents), _)) => Some(Rc::clone(contents)),
            None => None,
        };
        let empties = self.dice.one_in(3);
        let how = FOR_READING | FOR_WRITING | MAKE | if empties { EMPTY } else { 0 };
        let answer = self.init.open(&path, how);
        let is_new = old.is_none();
        if let Some(contents) = old.filter(|_| !empties) {
            // Nothing changes.
            if let Ok((stream, size)) = answer {
                assert_eq!(size, contents.len() as u64);
                let path = Some(path);
                self.open.push(Open {
                    stream,
                    file: self.init.kind(stream).unwrap().1,
                    path,
                    contents,
                });
            }
            return;
        }
        let contents = Rc::new(Vec::new());
        let entry = (What::File(Rc::clone(&contents)), self.now);
        let after = self.with(&path, entry, is_new);
        if self.settle(answer.map(|_| ()), vec![after]) {
            let stream = answer.unwrap().0;
            let file = self.init.kind(stream).unwrap().1;
            for open in self.open.iter_mut().filter(|open| open.file == file) {
                open.contents = Rc::clone(&contents);
            }
            self.open.push(Open {
                stream,
                file,
                path: Some(path),
                contents,
            });
        }
    }

    /// Writes to an open file, sometimes far behind its end.
    fn write(&mut self) {
        let Some(index) = (!self.open.is_empty()).then(|| self.dice.below(self.open.len() as u64))
        else {
            return self.open();
        };
        let index = index as usize;
        let size = self.open[index].contents.len() as u64;
        let position = match self.dice.below(6) {
            0..3 => size,
            3 => self.dice.below(size + 1),
            4 => size + self.dice.below(5_000),
            _ => size + self.dice.below(200_000),
        };
        let count = 1 + if self.dice.one_in(2) {
            self.dice.below(self.plan.most)
        } else {
            self.dice.below(300)
        };
        let bytes = self.bytes(count);
        let stream = self.open[index].stream;
        let answer = if self.dice.one_in(3) {
            self.init.write_at(stream, &bytes, position)
        } else {
            if self.init.move_to(stream, position).is_err() {
                return;
            }
            self.init.write(stream, &bytes)
        };
        // It tries smaller parts if there is too little room, and says so only if it works.
        let counts = match answer {
            Ok(taken) => {
                self.counts.partial += u64::from(taken < count);
                vec![taken]
            }
            Err(_) => std::iter::successors(Some(count), |count| Some(count / 2))
                .take_while(|count| *count > 0)
                .collect(),
        };
        let result = |count: &u64| {
            let mut contents = Vec::clone(&self.open[index].contents);
            let end = (position + count) as usize;
            contents.resize(contents.len().max(end), 0);
            contents[position as usize..end].copy_from_slice(&bytes[..*count as usize]);
            Rc::new(contents)
        };
        let results: Vec<_> = counts.iter().map(result).collect();
        let path = self.open[index].path.clone();
        let trees = results.iter().map(|contents| match &path {
            Some(path) => self.with(path, (What::File(Rc::clone(contents)), self.now), false),
            None => self.tree.clone(),
        });
        let trees = trees.collect();
        if self.settle(answer.map(|_| ()), trees) {
            let file = self.open[index].file;
            for open in self.open.iter_mut().filter(|open| open.file == file) {
                open.contents = Rc::clone(&results[0]);
            }
        }
    }

    /// Makes an open file shorter or longer.
    fn set_size(&mut self) {
        if self.open.is_empty() {
            return self.open();
        }
        let index = self.dice.below(self.open.len() as u64) as usize;
        let old = Rc::clone(&self.open[index].contents);
        let size = match self.dice.below(4) {
            0 => self.dice.below(old.len() as u64 + 1),
            1 => 4_096 * self.dice.below(old.len() as u64 / 4_096 + 1),
            2 => old.len() as u64 + self.dice.below(5_000),
            _ => old.len() as u64 + self.dice.below(300_000),
        };
        if size == old.len() as u64 {
            // The page leaves open whether that is a change.
            return;
        }
        let answer = self.init.set_size(self.open[index].stream, size);
        let mut contents = Vec::clone(&old);
        contents.resize(size as usize, 0);
        let contents = Rc::new(contents);
        let after = match &self.open[index].path {
            Some(path) => self.with(path, (What::File(Rc::clone(&contents)), self.now), false),
            None => self.tree.clone(),
        };
        if self.settle(answer, vec![after]) {
            self.counts.sizes += 1;
            let file = self.open[index].file;
            for open in self.open.iter_mut().filter(|open| open.file == file) {
                open.contents = Rc::clone(&contents);
            }
        }
    }

    /// Changes the time of anything.
    fn set_time(&mut self) {
        let is_folder = self.dice.one_in(3);
        let path = self.choose(is_folder);
        let path = path.unwrap_or_else(|| "/home".into());
        let Some(entry) = self.tree.get(&path) else {
            return;
        };
        let time = (
            self.dice.below(1 << 48),
            self.dice.below(1_000_000_000) as u32,
        );
        let entry = (entry.0.clone(), time);
        let answer = self.init.set_time_itself(&path, time.0, time.1);
        // This is no error of `set_time`.
        assert_ne!(answer, Err(FULL));
        let after = self.with(&path, entry, false);
        if self.settle(answer, vec![after]) {
            self.counts.times += 1;
        }
    }

    /// Makes a link, sometimes with a target that needs a block of its own or that is no path.
    fn make_link(&mut self) {
        let path = self.place();
        if self.tree.contains_key(&path) {
            return;
        }
        let target = match self.dice.below(4) {
            0 => "x".repeat(1 + self.dice.below(1_024) as usize),
            1 => self.place(),
            2 => "../a".into(),
            _ => "/".repeat(1_023) + "a",
        };
        let answer = self.init.make_link(&target, &path);
        let entry = (What::Link(target.into_bytes()), self.now);
        let after = self.with(&path, entry, true);
        if self.settle(answer, vec![after]) {
            self.counts.links += 1;
        }
    }

    /// Notes that files have another path, or none any more.
    fn move_open(&mut self, change: impl Fn(&str) -> Option<String>) {
        for open in &mut self.open {
            open.path = open.path.as_deref().and_then(&change);
        }
    }

    fn remove(&mut self) {
        let is_file = !self.dice.one_in(4);
        let Some(path) = self.choose(!is_file) else {
            return;
        };
        if self.has_contents(&path) {
            return;
        }
        let answer = self
            .init
            .remove(&path, if is_file { FILE } else { FOLDER_KIND });
        // "`remove`, `rename` and emptying a file still work."
        assert_ne!(answer, Err(FULL));
        let mut after = self.tree.clone();
        after.remove(&path);
        after.get_mut(&parent(&path)).unwrap().1 = self.now;
        if self.settle(answer, vec![after]) {
            self.move_open(|open| (open != path).then(|| open.into()));
        }
    }

    fn has_contents(&self, path: &str) -> bool {
        let start = format!("{path}/");
        self.tree.keys().any(|other| other.starts_with(&start))
    }

    fn rename(&mut self) {
        let is_file = !self.dice.one_in(3);
        let Some(old) = self.choose(!is_file) else {
            return;
        };
        let new = self.place();
        let inside = format!("{old}/");
        if new == old || new.starts_with(&inside) || self.has_contents(&new) {
            return;
        }
        if let Some((what, _)) = self.tree.get(&new)
            && (*what == What::Folder) == is_file
        {
            return;
        }
        let answer = self.init.rename(&old, &new);
        assert_ne!(answer, Err(FULL));
        let move_path = |path: &str| {
            if path == old || path.starts_with(&inside) {
                Some(path.replacen(&old, &new, 1))
            } else {
                (path != new).then(|| path.into())
            }
        };
        let entries = self.tree.iter();
        let mut after: Tree = entries
            .filter_map(|(path, entry)| Some((move_path(path)?, entry.clone())))
            .collect();
        for path in [&old, &new] {
            after.get_mut(&parent(path)).unwrap().1 = self.now;
        }
        if self.settle(answer, vec![after]) {
            self.move_open(move_path);
        }
    }

    fn make_folder(&mut self) {
        let path = self.place();
        if self.tree.contains_key(&path) {
            return;
        }
        let answer = self.init.make_folder(&path);
        let after = self.with(&path, (What::Folder, self.now), true);
        self.settle(answer, vec![after]);
    }

    /// Closes a stream. With it, a file without a name can go.
    fn close(&mut self) {
        if self.open.is_empty() {
            return;
        }
        let index = self.dice.below(self.open.len() as u64) as usize;
        let open = self.open.swap_remove(index);
        self.init.close(open.stream).unwrap();
        let mut possible = vec![self.tree.clone()];
        possible.extend(self.others.iter().cloned());
        let moments = self.disk.take_moments();
        self.cut(moments, &possible);
    }

    fn step(&mut self) {
        match self.dice.below(27) {
            0..4 => self.open(),
            4..11 => self.write(),
            11..13 => self.remove(),
            13..16 => self.rename(),
            16..18 => self.make_folder(),
            18..20 => self.make_link(),
            20..23 => self.set_size(),
            23..25 => self.set_time(),
            _ => self.close(),
        }
        while self.open.len() > 5 {
            self.close();
        }
    }

    /// Reads everything through the server that has run all the time.
    fn check_answers(&self) {
        let tree = read_tree(&self.init);
        assert_eq!(difference(&self.tree, &tree), None);
        for open in &self.open {
            self.init.move_to(open.stream, 0).unwrap();
            assert!(self.init.read_all(open.stream) == **open.contents);
        }
    }
}

/// Lets one sequence run.
fn run(seed: u64, plan: Plan, counts: &mut Counts) {
    let mut dice = Dice::new(seed);
    let mut disk = Paper::new(plan.blocks);
    let mut expected: Option<Vec<Tree>> = None;
    let mut now = (START, 0);
    for _ in 0..plan.starts {
        let root = StandIn::root();
        disk.take_moments();
        let files = DiskFiles::open(disk.clone(), [0, 3, 40, 300][seed as usize % 4]).unwrap();
        let world = World::with(&root, 50, Some(files));
        let init = world.init();
        let tree = read_tree(&init);
        // The power can also fail while the server opens the disk.
        let moments = disk.take_moments();
        let possible = expected.take();
        let mut run = Run {
            init,
            disk: &disk,
            dice: &mut dice,
            counts,
            now,
            plan,
            tree,
            others: Vec::new(),
            open: Vec::new(),
            next: None,
        };
        if let Some(possible) = possible {
            assert!(possible.contains(&run.tree));
            run.cut(moments, &possible);
        }
        let mut crashes = false;
        for step in 0..plan.steps {
            run.now = (run.now.0 + 1, run.dice.below(1_000_000_000) as u32);
            world.clock.set_exactly(run.now.0, run.now.1);
            // Everything works for a while, then something fails for a while.
            if step % 8 == 0 {
                let faults = if step % 16 == 8 {
                    plan.faults
                } else {
                    Faults::default()
                };
                let dice = Dice::new(run.dice.below(1 << 40));
                disk.set_faults(faults, dice);
            }
            run.step();
            // Only the server crashes. What it has written can still be on its way then.
            crashes = !run.others.is_empty() && run.dice.one_in(6);
            if crashes {
                break;
            }
        }
        disk.set_faults(Faults::default(), Dice::new(1));
        run.check_answers();
        now = run.now;
        if crashes {
            run.counts.crashes += 1;
            let mut possible = std::mem::take(&mut run.others);
            possible.push(run.tree);
            expected = Some(possible);
            continue;
        }
        let Some((next, tree)) = run.next.take() else {
            return;
        };
        disk = next;
        expected = Some(vec![tree]);
    }
}

/// Lets many sequences run. `usual` is how many, unless `HYLE_CUTS` says it.
fn run_many(usual: u64, plan: impl Fn(u64) -> Plan) -> Counts {
    let count = std::env::var("HYLE_CUTS").map_or(usual, |count| count.parse().unwrap());
    let mut counts = Counts::default();
    for seed in 0..count {
        let plan = plan(seed);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(seed, plan, &mut counts);
        }));
        if let Err(panic) = result {
            println!("sequence {seed} with {plan:?}");
            std::panic::resume_unwind(panic);
        }
    }
    println!("{counts:?}");
    assert!(counts.links > 15 && counts.sizes > 30 && counts.times > 20);
    counts
}

#[test]
fn a_power_cut_never_leaves_half_of_a_request() {
    let counts = run_many(12, |_| Plan {
        blocks: 6_000,
        faults: Faults::default(),
        most: 262_144,
        steps: 55,
        starts: 3,
    });
    assert!(counts.others > 40 && counts.failed == 0 && counts.full == 0);
}

#[test]
fn a_power_cut_after_failures_never_leaves_half_of_a_request() {
    let counts = run_many(16, |seed| Plan {
        blocks: 6_000,
        faults: Faults {
            reads: [0, 40, 0][seed as usize % 3],
            writes: [6, 10, 2][seed as usize % 3],
            flushes: [4, 0, 3][seed as usize % 3],
            ends: [0, 0, 0, 60][seed as usize % 4],
        },
        most: 262_144,
        steps: 55,
        starts: 3,
    });
    assert!(counts.others > 40 && counts.failed > 50 && counts.crashes > 5);
}

#[test]
fn a_power_cut_on_a_full_disk_never_leaves_half_of_a_request() {
    let counts = run_many(12, |seed| Plan {
        blocks: 540 + seed % 7 * 10,
        faults: Faults {
            reads: 0,
            writes: [0, 8][seed as usize % 2],
            flushes: [0, 8][seed as usize % 2],
            ends: 0,
        },
        most: 262_144,
        steps: 80,
        starts: 3,
    });
    assert!(counts.others > 40 && counts.full > 50 && counts.partial > 10);
}
