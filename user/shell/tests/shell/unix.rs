//! What Unix programs get, as `docs/spec/shell.md` and version 2 in `docs/spec/start-page.md` say.

use std::collections::BTreeSet;

use protocol::Error;
use protocol::programs::{self, Permission, SignalSet};
use protocol::start_page::{Nowhere, Object, Stream, Use};
use protocol::terminal::Stop;
use runtime::either::Either;

use crate::running::fail_everywhere;
use crate::stand_ins::{
    Content, Ran, SHELL, TERMINAL_NAME, TestShell, World, name, number, program_with, unix_with,
    with_shell,
};

/// Runs a line. Returns what it prints, and the result.
pub fn run(world: &World<'_, '_>, shell: &mut TestShell<'_, '_>, line: &str) -> (String, u8) {
    assert_eq!(shell.run_line(line), None, "{line}");
    world.check_nothing_is_left();
    (world.printed(), shell.last_result())
}

/// Runs a line, and returns the programs that have run.
pub fn programs(world: &World<'_, '_>, shell: &mut TestShell<'_, '_>, line: &str) -> Vec<Ran> {
    let before = world.ran.borrow().len();
    run(world, shell, line);
    world.ran.borrow()[before..].to_vec()
}

/// Returns the names of the services of a program, without the four that every one has.
pub fn extra_services(ran: &Ran) -> Vec<String> {
    let mut names = BTreeSet::new();
    for (name, permission) in &ran.services {
        assert_eq!(*permission, Permission::Connect, "{:?}", ran.words);
        assert!(names.insert(name.as_str().to_owned()), "{name:?} twice");
    }
    for usual in ["files", "clock", "pipes", TERMINAL_NAME] {
        assert!(names.remove(usual), "{:?} has no {usual}", ran.words);
    }
    names.into_iter().collect()
}

/// Checks that a program has everything that only Unix programs have, or nothing of it.
#[track_caller]
fn check_kind(ran: &Ran, is_unix: bool) {
    let words = &ran.words;
    assert_eq!(ran.has_copies, is_unix, "{words:?}");
    assert_eq!(ran.unix.is_some(), is_unix, "{words:?}");
    let random = extra_services(ran).contains(&"random".to_owned());
    assert_eq!(random, is_unix, "{words:?}");
    if is_unix {
        assert_eq!(ran.at_terminal, [true; 2], "{words:?}");
    }
}

#[test]
fn only_files_with_the_number_get_something_more() {
    with_shell(|world, shell| {
        let mut files = world.files.server();
        files.put("home/hyle", Content::File(program_with(0)));
        files.put("home/unix", Content::File(unix_with(0)));
        files.put("home/u-name", Content::File(program_with(0)));
        files.put("home/ps", Content::File(unix_with(0)));
        files.put("bin/unix", Content::File(unix_with(0)));
        files.put("home/link", Content::Link("/usr/bin/u-code"));
        files.put("home/u-link", Content::Link("/bin/code"));
        drop(files);
        for (line, is_unix, is_untrusted) in [
            ("code 0", false, false),
            ("u-code 0", true, false),
            ("/usr/bin/u-code 0", true, false),
            ("unix", true, false),
            ("./hyle", false, true),
            // "Everybody can write it into a file of their own."
            ("./unix", true, true),
            ("./u-name", false, true),
            ("./ps", true, true),
            ("./link 0", true, false),
            ("./u-link 0", false, false),
        ] {
            let ran = programs(world, shell, line);
            assert_eq!((ran.len(), shell.last_result()), (1, 0), "{line}");
            check_kind(&ran[0], is_unix);
            assert_eq!(ran[0].is_untrusted, is_untrusted, "{line}");
            assert!(!ran[0].inspects, "{line}");
        }
        // Each one for itself.
        let line = "u-code 0 | code 0 | ./unix | ./hyle | u-code 0";
        let ran = programs(world, shell, line);
        let kinds = [true, false, true, false, true];
        assert_eq!(ran.len(), kinds.len());
        for (ran, is_unix) in ran.iter().zip(kinds) {
            check_kind(ran, is_unix);
        }
    });
}

/// "A file with the number 72 in byte 7 of its header is a Unix program." So no other number is
/// enough, such as the 3 of Linux.
#[test]
fn another_number_gives_nothing() {
    for other in [1, 3, 8, 71, 73, 72 | 128, 255] {
        with_shell(|world, shell| {
            let mut file = program_with(0);
            file[7] = other;
            world.files.server().put("home/other", Content::File(file));
            for ran in programs(world, shell, "./other") {
                check_kind(&ran, false);
            }
        });
    }
}

/// The same as for all others: priority, limit, and the name for lists.
#[test]
fn everything_else_is_as_for_all_programs() {
    with_shell(|world, shell| {
        let mut made = Vec::new();
        for line in ["code 0", "u-code 0", "code 0", "u-code 0"] {
            let before = world.root.server().requests().len();
            run(world, shell, line);
            let requests = world.root.server().requests()[before..].to_vec();
            let own = requests
                .iter()
                .filter(|(client, _)| *client == number(SHELL));
            for (_, request) in own {
                match request {
                    Either::Second(programs::Request::Create {
                        limit, priority, ..
                    }) => {
                        assert_eq!(priority.get(), 20);
                        made.push((limit.get(), None));
                    }
                    Either::Second(programs::Request::SetName { name, .. }) => {
                        made.last_mut().unwrap().1 = Some(*name);
                    }
                    _ => {}
                }
            }
        }
        // The first two make the buffers of the shell.
        assert_eq!(made[2], (made[3].0, Some(name("code"))));
        assert_eq!(made[3].1, Some(name("u-code")));
    });
}

/// "It is admitted to both streams of the terminal, also if `stdin` or `stdout` lead elsewhere."
#[test]
fn a_unix_program_always_has_the_terminal() {
    with_shell(|world, shell| {
        for line in [
            "u-code 0",
            "u-code 0 < a.txt",
            "u-code 0 > out",
            "u-code 0 2> out",
            "u-code 0 < a.txt > out 2> e",
            "u-code 0 | u-code 0 | u-code 0",
            "u-code 0 < a.txt 2> e | u-code 0 > out 2> f",
        ] {
            for ran in programs(world, shell, line) {
                check_kind(&ran, true);
            }
        }
        // A program for Hyle gets only the streams that it uses.
        for (line, expected) in [
            ("code 0", [true, true]),
            ("code 0 < a.txt", [false, true]),
            ("code 0 > out", [true, true]),
            ("code 0 > out 2> e", [true, false]),
            ("code 0 < a.txt > out 2> e", [false, false]),
        ] {
            let ran = programs(world, shell, line);
            assert_eq!(ran[0].at_terminal, expected, "{line}");
        }
    });
}

/// The entries that every Unix program finds, besides `PWD`.
const ENVIRONMENT: [&str; 7] = [
    "HOME=/home",
    "PATH=/usr/bin:/bin",
    "TERM=hyle",
    "LANG=C.UTF-8",
    "USER=user",
    "LOGNAME=user",
    "SHELL=/bin/bash",
];

#[test]
fn the_environment() {
    with_shell(|world, shell| {
        let mut files = world.files.server();
        files.tree.insert("home/é $x=1".into(), None);
        files.put("home/way", Content::Link("/usr/bin"));
        drop(files);
        for (folder, current) in [
            ("~", "/home"),
            ("work", "/home/work"),
            ("..", "/home"),
            ("/", "/"),
            ("/usr/bin", "/usr/bin"),
            // "`pwd` prints the path of the real folder."
            ("~/way", "/usr/bin"),
            ("'/home/é $x=1'", "/home/é $x=1"),
        ] {
            run(world, shell, &format!("cd {folder}"));
            let ran = programs(world, shell, "u-code 0 | /usr/bin/u-code 0");
            assert_eq!(ran.len(), 2);
            for ran in ran {
                assert_eq!(ran.folder, current);
                let entries = ran.unix.unwrap().environment();
                let mut found: Vec<_> = entries
                    .map(|entry| str::from_utf8(entry).unwrap().to_owned())
                    .collect();
                let mut expected: Vec<_> = ENVIRONMENT.map(String::from).into();
                expected.push(format!("PWD={current}"));
                found.sort_unstable();
                expected.sort_unstable();
                assert_eq!(found, expected);
            }
        }
    });
}

/// "`PWD` in the environment is the current folder", also if its path is too long for one request.
#[test]
fn a_long_path_is_in_the_environment_too() {
    with_shell(|world, shell| {
        let mut path = String::from("home");
        for _ in 0..8 {
            path = format!("{path}/{}", "d".repeat(250));
            world.files.server().tree.insert(path.clone(), None);
            assert_eq!(run(world, shell, "cd d*").1, 0);
        }
        let ran = programs(world, shell, "u-code 0");
        let expected = format!("PWD=/{path}");
        let mut entries = ran[0].unix.unwrap().environment();
        assert!(entries.any(|entry| entry == expected.as_bytes()));
    });
}

#[test]
fn the_fixed_parts_of_the_start_page() {
    with_shell(|world, shell| {
        let line = "u-code 0 'a b' '' é < a.txt 2> e | ./link 0 *.txt";
        let link = Content::Link("/usr/bin/u-code");
        world.files.server().put("home/link", link);
        let ran = programs(world, shell, line);
        let words = [
            &["u-code", "0", "a b", "", "é"][..],
            &["./link", "0", "a.txt", "b c.txt"],
        ];
        assert_eq!(ran.len(), 2);
        for (ran, words) in ran.iter().zip(words) {
            assert_eq!(ran.words, words);
            let page = ran.unix.unwrap();
            assert!(page.words().eq(words.iter().map(|word| word.as_bytes())));
            let start = page.start();
            assert_eq!(start.streams, ran.streams);
            assert_eq!(start.nowhere, Nowhere::default());
            assert_eq!(start.terminal, Some(name(TERMINAL_NAME)));
            assert_eq!(start.program.get(), ran.number);
            assert_eq!(start.creator.get(), SHELL);
            assert_eq!(start.ignored, SignalSet::EMPTY);
            assert_eq!(start.blocked, SignalSet::EMPTY);
            assert_eq!((start.alarm, start.interval), (None, 0));
            // The page names no number. These are the only bits that `umask` can have.
            assert_eq!(start.umask & !0o777, 0);
        }
    });
}

/// Returns what descriptors 0 to 2 lead to, and what the program may do with them. There are no
/// others.
fn descriptors(ran: &Ran) -> [(Stream, Use); 3] {
    let all: Vec<_> = ran.unix.unwrap().descriptors().collect();
    let numbers: Vec<_> = all.iter().map(|one| one.number).collect();
    assert_eq!(numbers, [0, 1, 2], "{:?}", ran.words);
    let streams = [ran.streams.stdin, ran.streams.stdout, ran.streams.stderr];
    let found = all.iter().zip(streams).map(|(one, stream)| {
        // "Whoever starts a program fills in both."
        assert_eq!(one.object, Object::Stream(stream.unwrap()));
        (stream.unwrap(), one.usage)
    });
    found.collect::<Vec<_>>().try_into().unwrap()
}

/// Every redirection, and what it is for a descriptor: 1 for reading, 2 for writing, and 4 more if
/// every write goes to the end.
#[test]
fn the_descriptors() {
    let (read, write) = (Use::READ, Use::WRITE);
    let append = write.with(Use::APPEND);
    with_shell(|world, shell| {
        for (line, expected) in [
            ("u-code 0", [None, None, None]),
            ("u-code 0 < a.txt", [Some(read), None, None]),
            ("u-code 0 > out", [None, Some(write), None]),
            ("u-code 0 >> out", [None, Some(append), None]),
            ("u-code 0 2> out", [None, None, Some(write)]),
            ("u-code 0 2>> out", [None, None, Some(append)]),
            (
                "u-code 0 < a.txt >> out 2> e",
                [Some(read), Some(append), Some(write)],
            ),
            (
                "u-code 0 < a.txt > out 2>> e",
                [Some(read), Some(write), Some(append)],
            ),
            // Only the last one counts.
            ("u-code 0 >> out > e", [None, Some(write), None]),
            ("u-code 0 > out >> e", [None, Some(append), None]),
            ("u-code 0 2>> out 2> e", [None, None, Some(write)]),
            ("u-code 0 2> out 2>> e", [None, None, Some(append)]),
        ] {
            let ran = programs(world, shell, line);
            let found = descriptors(&ran[0]);
            for (index, (stream, usage)) in found.into_iter().enumerate() {
                if let Some(expected) = expected[index] {
                    let file = (name("files"), expected);
                    assert_eq!((stream.service, usage), file, "{line}: {index}");
                    continue;
                }
                let at = (stream.service, stream.number.get());
                let own = if index == 0 { 1 } else { 2 };
                assert_eq!(at, (name(TERMINAL_NAME), own), "{line}: {index}");
                assert!(!usage.has(Use::APPEND), "{line}: {index}");
                assert!(!usage.has(Use::NEVER_WAIT), "{line}: {index}");
                assert!(usage.has(if index == 0 { read } else { write }), "{line}");
            }
        }
        // Pipes, also next to programs for Hyle, and a redirection that counts more.
        let line = "u-code 0 | code 0 | u-code 0 | u-code 0 >> out | u-code 0";
        let ran = programs(world, shell, line);
        let pipes = name("pipes");
        let at = |index: usize| descriptors(&ran[index]).map(|(one, usage)| (one.service, usage));
        assert_eq!(at(0)[1], (pipes, write));
        assert_eq!((at(2)[0], at(2)[1]), ((pipes, read), (pipes, write)));
        assert_eq!(at(3)[..2], [(pipes, read), (name("files"), append)]);
        assert_eq!(at(4)[0], (pipes, read));
        assert_eq!(ran[2].streams.stdout.unwrap().service, pipes);
    });
}

/// "Each descriptor that leads to the terminal can be read and written, as on Linux."
#[test]
fn a_descriptor_for_the_terminal_can_do_both() {
    with_shell(|world, shell| {
        let ran = programs(world, shell, "u-code 0");
        for (_, usage) in descriptors(&ran[0]) {
            assert_eq!(usage, Use::READ.with(Use::WRITE));
        }
    });
}

/// Returns the group that was in front when each of the programs began, and the numbers of these
/// programs.
fn fronts(world: &World<'_, '_>, shell: &mut TestShell<'_, '_>, line: &str) -> Vec<Option<u64>> {
    let (before, first) = (
        world.root.server().requests().len(),
        world.ran.borrow().len(),
    );
    assert_eq!(shell.run_line(line), None, "{line}");
    world.check_nothing_is_left();
    let ran = world.ran.borrow()[first..].to_vec();
    let requests = world.root.server().requests().to_vec();
    let begins = requests.iter().enumerate().skip(before);
    let begins = begins.filter_map(|(index, (client, request))| match request {
        Either::Second(programs::Request::Begin { program, .. }) if client.get() == SHELL => {
            Some((index, *program))
        }
        _ => None,
    });
    let fronts = world.fronts.borrow();
    begins
        .filter(|(_, program)| ran.iter().any(|ran| ran.number == *program))
        .map(|(index, _)| {
            let last = fronts.iter().rfind(|(count, _)| *count <= index);
            // As the place in the pipeline.
            let (_, group) = last?;
            let place = ran
                .iter()
                .position(|ran| Some(ran.number) == group.map(|one| one.get()));
            place.map(|place| place as u64)
        })
        .collect()
}

/// "In a pipeline, the first Unix program that has been started." And in `docs/spec/unix.md`:
/// "When a session begins, that is the group of its first program." The library looks at it before
/// it reads.
#[test]
fn the_first_unix_program_is_in_front_when_it_begins() {
    with_shell(|world, shell| {
        let text = Content::File(b"text".to_vec());
        world.files.server().put("usr/bin/text", text);
        for (line, first) in [
            ("u-code 0", 0),
            ("u-code 0 | code 0", 0),
            ("code 0 | u-code 0", 1),
            ("code 0 | code 0 | u-code 0 | u-code 0", 2),
            // Others before it could not be started.
            ("none | u-code 0", 0),
            ("text | u-code 0 | u-code 0", 0),
            ("u-code 0 < none | u-code 0", 0),
            ("u-code 0 > none/x | code 0 | u-code 0", 1),
        ] {
            let found = fronts(world, shell, line);
            assert_eq!(
                found.get(first),
                Some(&Some(first as u64)),
                "{line}: {found:?}"
            );
            // It stays there while the others start.
            assert!(
                found[first..].iter().all(|one| *one == Some(first as u64)),
                "{line}: {found:?}"
            );
        }
        // Programs for Hyle never are.
        world.fronts.borrow_mut().clear();
        assert_eq!(fronts(world, shell, "code 0 | code 0"), [None, None]);
    });
}

/// Runs a line with two Unix programs, of which only the second one stays, and lets the root
/// program refuse this request of the shell. Returns which request that was, and which program ran
/// alone, with the group that was in front last. `None` if both have run.
fn refuse_for_the_first(count: usize) -> (Option<programs::Request>, Option<(u64, Option<u64>)>) {
    let mut result = (None, None);
    with_shell(|world, shell| {
        run(world, shell, "u-code 0 | u-code 0");
        let first = world.ran.borrow().len();
        world.fronts.borrow_mut().clear();
        let before = world.root.server().requests().len();
        let mut root = world.root.server();
        root.refuse_program_after(number(SHELL), count, Error::LimitReached);
        drop(root);
        world.press(&[Stop::CtrlC]);
        assert_eq!(shell.run_line("u-code 3 | u-catch 1 4 2> f"), None);
        let requests = world.root.server().requests()[before..].to_vec();
        let mut own = requests
            .iter()
            .filter(|(client, _)| *client == number(SHELL));
        if let Some((_, Either::Second(request))) = own.nth(count) {
            result.0 = Some(*request);
        }
        if let [ran] = &world.ran.borrow()[first..]
            && ran.words[0] == "u-catch"
        {
            let fronts = world.fronts.borrow();
            let last = fronts.iter().rev().find_map(|(_, group)| *group);
            result.1 = Some((ran.number, last.map(|one| one.get())));
        }
    });
    result
}

/// The same if the root program refuses anything while the first one starts, also its `begin`.
#[test]
fn the_next_one_is_in_front_if_the_first_cannot_begin() {
    let mut last = None;
    for count in 0..100 {
        let (request, alone) = refuse_for_the_first(count);
        // The next test is about this one.
        if matches!(request, Some(programs::Request::Watch { .. })) {
            assert!(matches!(last, Some(programs::Request::Begin { .. })));
            return;
        }
        let (program, front) = alone.unwrap();
        assert_eq!(front, Some(program), "{request:?}");
        last = request;
    }
    panic!("the shell has never watched the first program");
}

/// If the shell cannot watch the first one, it ends it before its first step, and the result is
/// "the program could not be started". So the second one is the first that has been started.
/// Otherwise "a program of another group reads from the terminal", and "that fails with `EIO`".
#[test]
fn the_next_one_is_in_front_if_the_first_cannot_be_watched() {
    let mut found = (0..100).map(refuse_for_the_first);
    let found = found.find(|(request, _)| matches!(request, Some(programs::Request::Watch { .. })));
    let (program, front) = found.unwrap().1.unwrap();
    assert_eq!(front, Some(program));
}

/// Whichever request fails, nothing is left, and the terminal is as usual.
#[test]
fn after_every_error_nothing_is_left_of_unix_programs() {
    fail_everywhere("u-cat < a.txt > out > out2; u-cat a.txt >> out; code 5", 3);
    let line = "u-print a 2> e | cat | none 2>> e | u-lines > out; u-raw 0 3; code 5";
    fail_everywhere(line, 5);
    // "It is admitted to both streams of the terminal, also if `stdin` or `stdout` lead elsewhere."
    fail_everywhere("u-code 0 < a.txt > out 2> e; code 5", 2);
}

#[test]
fn an_untrusted_unix_program_needs_protection_too() {
    with_shell(|world, shell| {
        let own = Content::File(unix_with(0));
        world.files.server().put("home/unix", own);
        world.root.server().lack_protection();
        let why = "./unix: untrusted, and this processor offers no protection\n";
        assert_eq!(run(world, shell, "./unix"), (why.into(), 126));
        assert_eq!(run(world, shell, "u-code 7"), (String::new(), 7));
        assert_eq!(world.ran.borrow().len(), 1);
    });
}

/// "`allow` counts for one command", also for a Unix program.
#[test]
fn allow_works_for_unix_programs() {
    with_shell(|world, shell| {
        let line = "allow network u-code 0 | u-code 0 | allow listen u-code 0";
        let ran = programs(world, shell, line);
        let services: Vec<_> = ran.iter().map(extra_services).collect();
        let expected = [
            &["network", "random"][..],
            &["random"],
            &["network-listen", "random"],
        ];
        assert_eq!(services, expected);
    });
}
