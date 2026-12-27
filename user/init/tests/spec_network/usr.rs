//! What is in `/bin` and `/usr`. "`/bin` holds every file of the archive whose name starts with
//! `bin/`, and `/usr` every one with `usr/`. If the archive has none of the second kind, `init`
//! makes no `/usr`."

use std::collections::BTreeMap;

use protocol::files::Thing;
use protocol::{Error, Failure};
use runtime::start::PANICKED;

use crate::computer::{Kind, Setup, Started, TOOLS, bytes_of};

/// What is in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Found {
    Folder,
    File(Vec<u8>),
    Link(String),
}

/// What must be in `/bin` or `/usr`, by path. `top` is `bin/` or `usr/`.
fn wanted(setup: &Setup, top: &str) -> BTreeMap<String, Found> {
    let mut all = BTreeMap::new();
    let tools = TOOLS.map(|(name, bytes)| (name.to_owned(), Found::File(bytes.to_vec())));
    let entries = setup.entries.iter().map(|(name, kind)| {
        let found = match kind {
            Kind::File(size) => Found::File(bytes_of(name, *size)),
            Kind::Link(target) => Found::Link(target.clone()),
        };
        (name.clone(), found)
    });
    for (name, found) in tools.into_iter().chain(entries) {
        if !name.starts_with(top) {
            continue;
        }
        // Without the folder at the top itself.
        for (end, _) in name.match_indices('/').skip(1) {
            all.insert(format!("/{}", &name[..end]), Found::Folder);
        }
        all.insert(format!("/{name}"), found);
    }
    all
}

/// How many Pages this needs. "a file counts as 1 Page, and 1 for every 4,096 bytes that it has or a
/// part of them. A folder counts as 1, also `/`, and so does a link."
pub fn need(setup: &Setup, top: &str) -> u64 {
    let wanted = wanted(setup, top);
    let pages = wanted.values().map(|found| match found {
        Found::File(bytes) => 1 + bytes.len().div_ceil(4_096),
        Found::Folder | Found::Link(_) => 1,
    });
    let pages: usize = pages.sum();
    let has_top = top == "bin/" || pages > 0;
    u64::try_from(pages + usize::from(has_top)).unwrap()
}

/// Everything in a folder, and in those in it.
fn found(started: &Started, shell: &str, top: &str) -> BTreeMap<String, Found> {
    let files = started.files(shell);
    let mut all = BTreeMap::new();
    let mut folders = vec![top.to_owned()];
    while let Some(folder) = folders.pop() {
        for member in files.entries(&folder).unwrap() {
            let path = format!("{folder}/{}", member.name);
            let found = match member.thing {
                Thing::Folder => {
                    folders.push(path.clone());
                    Found::Folder
                }
                Thing::File => Found::File(files.read_all(&path).unwrap()),
                Thing::Link => {
                    Found::Link(String::from_utf8(files.read_link(&path).unwrap()).unwrap())
                }
            };
            all.insert(path, found);
        }
    }
    all
}

/// Whether there is a `/usr`.
pub fn has_usr(started: &Started) -> bool {
    match started.files("shell/1").look_up("/usr") {
        Ok(_) => true,
        Err(Failure::Error(Error::NotFound)) => false,
        Err(error) => panic!("{error:?}\n{}", started.report()),
    }
}

/// Checks that a shell sees all that the archive has, and nothing else. If `has_usr` is not so, there
/// was not enough RAM for `/usr`, so nothing of it is there. Returns how many Pages both have.
#[track_caller]
pub fn check(started: &Started, shell: &str, has_usr: bool) -> u64 {
    let setup = started.computer.notes.borrow().setup.clone();
    let files = started.files(shell);
    let mut sum = 0;
    for (top, folder) in [("bin/", "/bin"), ("usr/", "/usr")] {
        if top == "usr/" && !has_usr {
            continue;
        }
        let (wanted, found) = (wanted(&setup, top), found(started, shell, folder));
        let names = (wanted.keys(), found.keys());
        assert!(
            wanted.keys().eq(found.keys()),
            "{names:?}\n{}",
            started.report()
        );
        for (name, one) in &wanted {
            assert!(found[name] == *one, "{name}\n{}", started.report());
        }
        // The file server counts as `need` does.
        let (pages, free, _) = files.space_at(folder).unwrap();
        assert_eq!((pages, free), (need(&setup, top), 0), "{folder}");
        sum += pages;
    }
    // "At the start, it has all of these folders but `/usb`", and `/usr` only "if the image has any".
    let names = files.list("/").unwrap().into_iter().map(|entry| entry.name);
    let expected = ["bin", "home", "tmp", "usr"]
        .into_iter()
        .take(3 + usize::from(has_usr));
    assert!(names.eq(expected), "{}", started.report());
    sum
}

/// An archive with everything that its page permits below `usr/`.
fn rich() -> Setup {
    let long = format!("usr/{}", "n".repeat(251));
    Setup::without_card()
        // Files of any size.
        .file("usr/empty", 0)
        .file("usr/one", 1)
        .file("usr/page", 4_096)
        .file("usr/more", 4_097)
        .file("usr/lib/large", 1_300_001)
        .file(&long, 7)
        // Between a folder and what is in it, others lie in the order of the bytes.
        .file("usr/a/b", 10)
        .file("usr/a-b", 11)
        .file("usr/a.d/b", 12)
        .file("usr/a/b.c/d", 13)
        .file("usr/a/b-c/d", 14)
        .file("usr/a/c", 15)
        .file("usr/aa/b", 16)
        .file("usr/share/x/y/z/a", 17)
        .file("usr/share/x/y/a", 18)
        .file("usr/share/x/z", 19)
        .file("usr/bin/gawk", 9_000)
        .file("usr/usr/usr", 20)
        .file("usr/bin/bin/ls", 21)
        // To a later entry, an earlier one, and with a whole path.
        .link("usr/bin/awk", "gawk")
        .link("usr/bin/zawk", "gawk")
        .link("usr/bin/sh", "/bin/ls")
        // To folders: a later one, and the one above.
        .link("usr/include", "share/x")
        .link("usr/share/x/up", "../..")
        // To nothing, to itself, and out of the tree.
        .link("usr/nothing", "/usr/none/such")
        .link("usr/late", "../home/later")
        .link("usr/self", "self")
        .link("usr/out", "../../../..")
        .link("usr/text", "grüße, 世界 \n x")
        .link("usr/long", &"t/".repeat(512))
        // A file, but no program.
        .file("bin/more/tool", 5_000)
        .link("bin/dir", "ls")
}

/// "files, folders in folders, links": each shell sees every byte.
#[test]
fn everything_is_there() {
    for has_disk in [false, true] {
        let mut setup = rich();
        setup.disk = setup.disk.filter(|_| has_disk);
        let started = setup.start();
        for number in 1..=4 {
            check(&started, &format!("shell/{number}"), true);
        }
    }
}

/// "The target need not exist", and if it comes later, the link leads there.
#[test]
fn links_lead_where_they_should() {
    let started = rich().start();
    let files = started.files("shell/1");
    let gawk = bytes_of("usr/bin/gawk", 9_000);
    for path in ["/usr/bin/awk", "/usr/bin/zawk", "/usr/include/up/bin/awk"] {
        assert!(files.read_all(path).unwrap() == gawk, "{path}");
    }
    assert_eq!(files.read_all("/usr/bin/sh").unwrap(), TOOLS[0].1);
    assert_eq!(files.read_all("/bin/dir").unwrap(), TOOLS[0].1);
    let deep = bytes_of("usr/share/x/y/z/a", 17);
    assert_eq!(files.read_all("/usr/include/y/z/a").unwrap(), deep);
    for path in ["/usr/nothing", "/usr/late", "/usr/long"] {
        let refused = files.read_all(path).unwrap_err();
        assert_eq!(refused, Failure::Error(Error::NotFound), "{path}");
    }
    files.make_folder("/home/later").unwrap();
    assert_eq!(files.entries("/usr/late").unwrap(), []);
}

/// "If the archive has none of the second kind, `init` makes no `/usr`."
#[test]
fn no_usr() {
    let started = Setup::without_card().start();
    assert!(!has_usr(&started));
    check(&started, "shell/1", false);
    for name in ["usr", "usr-/x", "usr.d/x", "user/x", "bin/usr/x", "x/usr/y"] {
        let started = Setup::without_card().file(name, 9).start();
        assert!(!has_usr(&started), "{name}");
        check(&started, "shell/2", false);
        // Nobody needs it, so nothing is missing.
        assert!(!started.log().contains("/usr"), "{}", started.report());
    }
    let started = Setup::without_card().link("usr/x", "y").start();
    check(&started, "shell/1", true);
}

/// "`files` | All shells. The files on the disk stay, and those in RAM are gone. `/bin` is filled
/// again", and "`init` fills the first two at each start".
#[test]
fn after_a_crash_of_files() {
    let mut started = rich().start();
    let room = started.computer.room(started.number("files"));
    for _ in 0..3 {
        started.end("files", PANICKED);
        for shell in ["shell/1", "shell/4"] {
            check(&started, shell, true);
        }
        assert_eq!(started.computer.room(started.number("files")), room);
    }
    // The end of others changes nothing.
    for who in ["disk", "pci", "log", "pipes", "screen", "shell/1", "random"] {
        started.end(who, PANICKED);
        check(&started, "shell/1", true);
    }
}

/// `files` or another program ends at any moment of the start, so also in the middle of `/usr`.
#[test]
fn an_end_while_it_is_filled() {
    let setup = || {
        Setup::without_card()
            .file("usr/a/b/c", 70_000)
            .file("usr/a/d", 1)
            .file("usr/e/f", 0)
            .link("usr/e/a", "../a")
            .link("usr/z", "none")
    };
    let last = setup().start().computer.notes.borrow().moments;
    for who in ["files", "disk", "log", "pci"] {
        for moment in 0..=last {
            let started = setup().fault(moment, who, PANICKED).start();
            check(&started, "shell/2", true);
        }
    }
    // Twice in a row, but the second one comes after the first answers.
    for moment in (0..=last).step_by(5) {
        for distance in [1, 9, 23] {
            let setup = setup().fault(moment, "files", PANICKED);
            let started = setup.fault(moment + distance, "files", PANICKED).start();
            check(&started, "shell/2", true);
        }
    }
}

/// "If `disk` is left stopped, `files` goes on with `/bin` alone", and with `/usr`, which is in RAM
/// too. "If `files` crashes too often with a disk, `init` starts it once more without one."
#[test]
fn without_the_disk() {
    let mut started = rich().start();
    for _ in 0..5 {
        started.end_now(&[("disk", PANICKED)]);
    }
    assert!(!started.runs("disk"));
    check(&started, "shell/1", true);
    started.end("files", PANICKED);
    check(&started, "shell/1", true);

    let mut started = rich().start();
    for _ in 0..5 {
        started.end_now(&[("files", PANICKED)]);
    }
    check(&started, "shell/1", true);
}

/// An archive can have 4,096 files.
#[test]
fn as_many_files_as_an_archive_can_have() {
    let mut setup = Setup::without_card();
    // 17 programs and 2 tools.
    for number in 0..4_096 - 19 {
        let name = format!("usr/share/{}/{}/{number}", number % 7, number / 100);
        setup = if number % 5 == 0 {
            setup.link(&name, "../x")
        } else {
            setup.file(&name, number % 3)
        };
    }
    check(&setup.start(), "shell/1", true);
}
