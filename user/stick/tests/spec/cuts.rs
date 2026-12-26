//! Somebody pulls the stick out, at every single order of a job.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;

use protocol::Error;
use protocol::files::{DISK_FAILED, EntryKind};

use crate::client::Files;
use crate::device::MS;
use crate::fat::{Builder, Kind, Shape, Tree, read};
use crate::images::{pattern, plain, small, volume};
use crate::random::Random;
use crate::start::with_stick;

/// What a test does with the stick. Every step says what must be there after its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Copy(&'static str, usize),
    Append(&'static str, usize),
    MakeFolder(&'static str),
    Remove(&'static str),
    Rename(&'static str, &'static str),
}

type Contents = BTreeMap<String, Option<Vec<u8>>>;

impl Step {
    async fn carry_out(self, files: &Files) -> Result<(), Error> {
        match self {
            Self::Copy(path, size) => files.copy(path, &pattern(size, size)).await,
            Self::Append(path, size) => files.append(path, &pattern(size, size)).await.map(drop),
            Self::MakeFolder(path) => files.make_folder(path).await,
            Self::Remove(path) => files.remove(path, EntryKind::File).await,
            Self::Rename(path, new) => files.rename(path, new).await,
        }
    }

    /// Changes the model in the same way.
    fn change(self, model: &mut Contents) {
        match self {
            Self::Copy(path, size) => {
                model.insert(path.into(), Some(pattern(size, size)));
            }
            Self::Append(path, size) => {
                let file = model.get_mut(path).unwrap().as_mut().unwrap();
                file.extend(pattern(size, size));
            }
            Self::MakeFolder(path) => {
                model.insert(path.into(), None);
            }
            Self::Remove(path) => {
                model.remove(path);
            }
            Self::Rename(path, new) => {
                let file = model.remove(path).unwrap();
                model.insert(new.into(), file);
            }
        }
    }

    /// Returns whether a step can change this path.
    fn touches(self, path: &str) -> bool {
        match self {
            Self::Copy(own, _)
            | Self::Append(own, _)
            | Self::MakeFolder(own)
            | Self::Remove(own) => own == path,
            Self::Rename(own, new) => own == path || new == path,
        }
    }
}

const STEPS: [Step; 7] = [
    Step::Copy("folder/new file", 3_000),
    Step::MakeFolder("another folder"),
    Step::Append("old", 1_500),
    Step::Rename("folder/new file", "another folder/moved"),
    Step::Rename("folder/x", "folder/y"),
    Step::Copy("replaced", 700),
    Step::Remove("removed"),
];

fn image(kind: Kind) -> Vec<u8> {
    let mut builder = Builder::new(small(kind));
    builder
        .file("old", &pattern(1_000, 1))
        .file("replaced", &pattern(2_100, 2))
        .file("removed", &pattern(1_700, 3))
        .file("untouched", &pattern(4_000, 4))
        .make_folder("folder")
        .file("folder/x", &pattern(900, 5))
        .file("folder/y", &pattern(901, 6))
        .file("folder/untouched too", &pattern(2_048, 7));
    builder.finish()
}

/// Checks a stick that was pulled out in the middle of `step`, after others that were answered.
fn check(tree: &Tree, model: &Contents, step: Option<Step>, text: &str) {
    for (path, contents) in model {
        if step.is_none_or(|step| !step.touches(path)) {
            let found = tree.nodes.get(path).map(|node| &node.data);
            let is_same = found == Some(contents);
            assert!(
                is_same,
                "{text}: {path} is not as before: {:?}",
                tree.problems
            );
        }
    }
    for path in tree.nodes.keys() {
        let is_expected = model.contains_key(path) || step.is_some_and(|step| step.touches(path));
        assert!(is_expected, "{text}: {path} has come from nowhere");
    }
    // "some room can be lost", and the two tables or the parts of a name can differ. But no
    // cluster belongs to two files, and no chain leads to nowhere.
    for problem in &tree.problems {
        let is_bad = ["share the cluster", "is a loop", "leads to", "exists twice"];
        let is_bad = is_bad.iter().any(|bad| problem.contains(bad));
        let is_touched = step.is_some_and(|step| {
            let paths = tree.nodes.keys().filter(|path| step.touches(path));
            paths.into_iter().any(|path| problem.contains(&**path))
        });
        assert!(!is_bad || is_touched, "{text}: {problem}");
    }
}

/// Runs all steps, and pulls the stick out at one order. `part` says how much of that order still
/// arrives. Returns whether there were so many orders.
fn cut(kind: Kind, order: usize, part: usize, ends_order_first: bool, seed: Option<u64>) -> bool {
    let was_pulled = Rc::new(Cell::new(false));
    let pulled = was_pulled.clone();
    with_stick(plain(image(kind)), move |files, driver, stick| async move {
        if ends_order_first {
            driver.end_orders_first();
        }
        let start = stick.borrow().orders;
        stick.borrow_mut().pull_at = Some((start + order, part));
        let mut model = read(&volume(&stick.borrow())).contents();
        let mut cut = None;
        for step in STEPS {
            match step.carry_out(&files).await {
                Ok(()) => step.change(&mut model),
                Err(error) => {
                    // "the request fails with `DiskFailed`"
                    let is_gone = error == DISK_FAILED || error == Error::NotFound;
                    assert!(is_gone, "{order}: {step:?}: {error:?}");
                    cut = Some(step);
                    break;
                }
            }
        }
        // The mark for a clean end comes later.
        files.world().sleep(2_500 * MS).await;
        if !stick.borrow().is_gone {
            assert_eq!(cut, None);
            return;
        }
        pulled.set(true);
        assert_eq!(files.state().await, (0, false));
        if let Some(seed) = seed {
            // Without power, a part of what was only in the cache is lost.
            let mut random = Random::new(seed ^ order as u64);
            let mut stick = stick.borrow_mut();
            for (number, old) in std::mem::take(&mut stick.unstored) {
                if random.below(2) == 0 {
                    stick.disk.write(number, &old);
                }
            }
        }
        let text = format!("{kind:?}, order {order}, {part} bytes, {cut:?}");
        let tree = read(&volume(&stick.borrow()));
        check(&tree, &model, cut, &text);
        if let (Some(Step::Rename(old, new)), None) = (cut, seed) {
            // "that one can be gone, and the other one still has its old name"
            let contents = &model[old];
            let is_there = [old, new].iter().any(|path| {
                tree.nodes
                    .get(*path)
                    .is_some_and(|node| node.data == *contents)
            });
            assert!(is_there, "{text}: the file that was renamed is lost");
        }

        // The same stick can be used again. Now everything else can be read there.
        stick.borrow_mut().pull_at = None;
        stick.borrow_mut().unstored.clear();
        assert!(driver.offer(&stick).await);
        files.find(&stick).await;
        for (path, contents) in &model {
            if let Some(contents) = contents
                && cut.is_none_or(|step| !step.touches(path))
            {
                assert!(
                    files.read_all(path).await.unwrap() == *contents,
                    "{text}: {path}"
                );
            }
        }
    });
    was_pulled.get()
}

/// "The other files usually stay as they are", and everything that was answered is there: "When the
/// answer to a request comes, everything that it has changed is on the stick."
#[test]
fn a_cut_at_every_order() {
    let mut orders = 0;
    while cut(Kind::Fat16, orders, 0, false, None) {
        orders += 1;
    }
    assert!(orders > 100, "only {orders} orders");
}

/// The same, if a part of the data still arrives, and if the driver first says that the order has
/// failed.
#[test]
fn a_cut_in_the_middle_of_an_order() {
    let mut orders = 0;
    while cut(
        Kind::Fat16,
        orders,
        [512, 700, 65_536][orders % 3],
        orders % 2 == 0,
        None,
    ) {
        orders += 1;
    }
}

/// The same, if the stick loses a part of its cache.
#[test]
fn a_cut_that_loses_the_cache() {
    let mut orders = 0;
    while cut(Kind::Fat16, orders, 0, false, Some(9)) {
        orders += 1;
    }
}

/// The same with the smallest tables, where an entry can lie in two sectors.
#[test]
fn a_cut_with_fat12() {
    let mut orders = 0;
    while cut(Kind::Fat12, orders, 0, false, None) {
        orders += 1;
    }
}

/// "If the stick is pulled out before that, […] another computer may offer to check it. Nothing is
/// lost then."
#[test]
fn a_cut_right_after_the_answer() {
    with_stick(
        plain(image(Kind::Fat32)),
        |files, driver, stick| async move {
            let mut model = read(&volume(&stick.borrow())).contents();
            for step in STEPS {
                step.carry_out(&files).await.unwrap();
                step.change(&mut model);
                driver.pull(&stick);
                files.wait_until_gone().await;
                stick.borrow_mut().lose_cache();
                let tree = read(&volume(&stick.borrow()));
                assert_eq!(tree.contents(), model);
                assert_eq!(tree.problems, Vec::<String>::new());
                assert!(driver.offer(&stick).await);
                files.find(&stick).await;
            }
        },
    );
}

/// Makes one change on a file system that is marked as clean, and pulls the stick out at one order.
/// Returns whether the file system is still marked as clean then. After that, nothing changes until
/// the end of the job.
fn cut_first_change(kind: Kind, step: Step, order: usize, is_later: bool) -> bool {
    let is_clean = Rc::new(Cell::new(false));
    let result = is_clean.clone();
    with_stick(plain(image(kind)), move |files, _, stick| async move {
        if is_later {
            files.append("untouched", b"more").await.unwrap();
            files.world().sleep(2_500 * MS).await;
        }
        let without_marks = |bytes: &[u8]| {
            let mut bytes = bytes.to_vec();
            Shape::new(&bytes).make_dirty(&mut bytes);
            bytes
        };
        let before = volume(&stick.borrow());
        assert!(Shape::new(&before).is_clean(&before));
        assert_eq!(stick.borrow().unstored.len(), 0);
        let start = stick.borrow().orders;
        stick.borrow_mut().pull_at = Some((start + order, 65_536));
        let answer = step.carry_out(&files).await;
        assert!(
            stick.borrow().is_gone,
            "{kind:?}, {step:?}: {answer:?}, but nobody has stored the mark"
        );
        // Perhaps the stick has stored everything but the mark, and perhaps only what it must.
        let most = volume(&stick.borrow());
        stick.borrow_mut().lose_cache();
        let least = volume(&stick.borrow());
        result.set(Shape::new(&least).is_clean(&least));
        assert!(
            !result.get() || without_marks(&most) == without_marks(&before),
            "{kind:?}, {step:?}, order {order}: a change can be stored before the mark is"
        );
    });
    is_clean.get()
}

/// "**Before the first change, `stick` marks the file system as not clean,** and waits until the
/// stick has stored that. So a stick that was pulled out too early always says so."
#[test]
fn the_mark_is_stored_before_the_first_change() {
    for kind in [Kind::Fat12, Kind::Fat16, Kind::Fat32] {
        for step in [
            Step::Copy("folder/new file", 1_500),
            Step::Copy("empty", 0),
            Step::Copy("replaced", 700),
            Step::Append("old", 1_500),
            Step::MakeFolder("another folder"),
            Step::Rename("folder/x", "folder/y"),
            Step::Remove("removed"),
        ] {
            for is_later in [false, true] {
                let mut orders = 0;
                while cut_first_change(kind, step, orders, is_later) {
                    orders += 1;
                }
                assert!(orders > 0, "marked before there was a change");
            }
        }
    }
}
