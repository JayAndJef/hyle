//! Which file becomes the program, and what it may do, also if somebody exchanges files and links
//! while the shell starts it. From `docs/spec/shell.md`: "Trust, `inspect`, `power`, `log` and
//! `network` depend on the file itself, and not on the name in the command."

use crate::stand_ins::{
    Content, Exchange, Ran, TestShell, World, program_with, unix_with, with_shell,
};
use crate::unix::{extra_services, programs};

/// What a program may do, by its file.
#[derive(Debug, PartialEq, Eq)]
struct Rights {
    is_untrusted: bool,
    inspects: bool,
    /// Its services, without the four that every program has.
    services: &'static [&'static str],
    is_unix: bool,
}

/// Every file in these tests, with the first byte of its code. They all differ.
const FILES: [(u8, &str); 24] = [
    (1, "bin/ps"),
    (2, "bin/free"),
    (3, "bin/reboot"),
    (4, "bin/shutdown"),
    (5, "bin/log"),
    (6, "bin/net"),
    (7, "bin/ping"),
    (8, "bin/host"),
    (9, "bin/fetch"),
    (10, "bin/cat"),
    // Unix programs.
    (40, "usr/bin/ps"),
    (41, "usr/bin/log"),
    (42, "home/unix"),
    (43, "tmp/unix"),
    // Programs for Hyle in other places.
    (60, "usr/bin/net"),
    (61, "usr/ps"),
    (80, "home/ps"),
    (81, "home/evil"),
    (82, "home/work/reboot"),
    (83, "tmp/log"),
    (84, "usb/net"),
    (85, "home/fake/ps"),
    (86, "home/bin/ps"),
    (87, "home/usr/bin/net"),
];

/// Returns what the page says about the file with this code.
fn rights(code: u8) -> Rights {
    let is_unix = (40..60).contains(&code);
    Rights {
        // "If its file is not in `/bin` or `/usr`."
        is_untrusted: !matches!(code, 1..42 | 60..80),
        inspects: code <= 2,
        services: match code {
            3 | 4 => &["power"],
            5 => &["log"],
            6..=9 => &["network"],
            _ if is_unix => &["random"],
            _ => &[],
        },
        is_unix,
    }
}

fn content(code: u8) -> Content {
    Content::File(if rights(code).is_unix {
        unix_with(code)
    } else {
        program_with(code)
    })
}

/// Puts all files into the tree.
fn add_files(world: &World<'_, '_>) {
    let mut files = world.files.server();
    let folders = ["usb", "home/fake", "home/bin", "home/usr", "home/usr/bin"];
    for folder in folders {
        files.tree.insert(folder.into(), None);
    }
    for (code, path) in FILES {
        files.put(path, content(code));
    }
}

/// Checks that a program may do exactly what its file says. Returns the code.
#[track_caller]
fn check_rights(ran: &Ran, why: &str) -> u8 {
    let expected = rights(ran.code[0]);
    let services = extra_services(ran);
    assert_eq!(services, expected.services, "{why}");
    let found = Rights {
        is_untrusted: ran.is_untrusted,
        inspects: ran.inspects,
        services: expected.services,
        is_unix: ran.has_copies,
    };
    assert_eq!(found, expected, "{why}");
    ran.code[0]
}

/// Runs a line with one program, and returns its code.
#[track_caller]
fn code_of(world: &World<'_, '_>, shell: &mut TestShell<'_, '_>, line: &str) -> u8 {
    let ran = programs(world, shell, line);
    assert_eq!(ran.len(), 1, "{line}: {}", world.printed());
    check_rights(&ran[0], line)
}

#[test]
fn the_file_decides_and_not_its_path() {
    with_shell(|world, shell| {
        add_files(world);
        for (code, path) in FILES {
            assert_eq!(code_of(world, shell, &format!("/{path}")), code);
            assert_eq!(code_of(world, shell, &format!("../home/../{path}")), code);
        }
        for (line, code) in [
            ("ps", 1),
            ("log", 5),
            ("./ps", 80),
            ("bin/ps", 86),
            ("usr/bin/net", 87),
        ] {
            assert_eq!(code_of(world, shell, line), code, "{line}");
        }
    });
}

#[test]
fn a_link_counts_as_what_it_leads_to() {
    with_shell(|world, shell| {
        add_files(world);
        for (path, target, line, code) in [
            // Another name, and all the rights.
            ("home/other", "/bin/ps", "./other", 1),
            ("home/other", "../bin/free", "./other", 2),
            ("home/other", "/bin/reboot", "./other", 3),
            ("home/other", "/bin/shutdown", "/home/other", 4),
            ("home/other", "/bin/log", "~/other", 5),
            ("home/other", "/bin/fetch", "work/../other", 9),
            ("tmp/other", "../bin/net", "/tmp/other", 6),
            // The name of a tool, and nothing.
            ("home/reboot", "evil", "./reboot", 81),
            ("home/log", "/bin/cat", "./log", 10),
            ("home/net", "/home/unix", "./net", 42),
            ("home/work/ps", "../evil", "work/ps", 81),
            // The rights of the file, and not those of the name.
            ("home/free", "/bin/log", "./free", 5),
            ("home/ping", "/bin/ps", "./ping", 1),
            ("home/shutdown", "/usr/bin/log", "./shutdown", 41),
            // A folder on the way.
            ("home/way", "/bin", "./way/ps", 1),
            ("home/way", "/bin", "way/reboot", 3),
            ("home/way", "fake", "way/ps", 85),
            ("home/way", "/", "way/bin/log", 5),
            ("home/way", "/", "way/home/bin/ps", 86),
            // "`..` after a link leads to the folder above the target."
            ("home/way", "/bin/folder", "way/../ps", 1),
            ("home/way", "/home/fake", "way/../ps", 80),
            // Links that `init` has made in its folders.
            ("bin/mine", "/home/evil", "mine", 81),
            ("bin/mine", "../usr/bin/ps", "mine", 40),
            ("bin/mine", "ps", "mine", 1),
            ("bin/mine", "ps", "/bin/mine", 1),
            ("usr/bin/mine", "/bin/ps", "mine", 1),
            ("usr/bin/mine", "../../home/ps", "mine", 80),
            ("usr/bin/mine", "ps", "mine", 40),
        ] {
            world.files.server().put(path, Content::Link(target));
            assert_eq!(code_of(world, shell, line), code, "{path}, {target}");
            world.files.server().links.remove(path);
        }
        // A link to a link.
        let mut files = world.files.server();
        files.put("home/one", Content::Link("work/two"));
        files.put("home/work/two", Content::Link("/tmp/three"));
        files.put("tmp/three", Content::Link("/bin/shutdown"));
        drop(files);
        assert_eq!(code_of(world, shell, "./one"), 4);
        world.files.server().put("tmp/three", Content::Link("log"));
        assert_eq!(code_of(world, shell, "./one"), 83);
    });
}

/// If one of the tools is missing, nobody gets its rights instead.
#[test]
fn a_missing_tool_gives_nobody_anything() {
    with_shell(|world, shell| {
        add_files(world);
        let mut files = world.files.server();
        for (_, path) in &FILES[..9] {
            files.tree.remove(*path);
        }
        drop(files);
        assert_eq!(code_of(world, shell, "cat"), 10);
        assert_eq!(code_of(world, shell, "./ps"), 80);
        // The one in `/usr/bin` has only the name.
        assert_eq!(code_of(world, shell, "ps"), 40);
        assert_eq!(code_of(world, shell, "log"), 41);
        assert_eq!(code_of(world, shell, "net"), 60);
    });
}

/// Runs a line again and again. Each time, somebody exchanges something one request later, until
/// the line is over before. Checks that the program is always the file that was opened, with the
/// rights of this file. Returns the codes of all programs that have run, without repetitions.
fn exchange_everywhere(
    before: &[(&str, Content)],
    line: &str,
    commands: usize,
    path: &'static str,
    after: &Content,
) -> Vec<u8> {
    let mut codes = Vec::new();
    for count in 0.. {
        let mut is_over = false;
        with_shell(|world, shell| {
            add_files(world);
            let mut files = world.files.server();
            for (path, content) in before {
                files.put(path, content.clone());
            }
            files.exchange = Some(Exchange {
                after: count,
                path,
                content: after.clone(),
            });
            drop(files);
            let ran = programs(world, shell, line);
            let why = format!("{line}: {path} before request {count}");
            assert_eq!(ran.len(), commands, "{why}: {}", world.printed());
            let files = world.files.server();
            // "The shell opens the file first", once, and "never uses the path a second time".
            assert_eq!(files.codes.len(), commands, "{why}");
            for (ran, opened) in ran.iter().zip(&files.codes) {
                assert_eq!(ran.code.as_slice(), opened.as_slice(), "{why}");
                codes.push(check_rights(ran, &why));
            }
            is_over = files.exchange.is_some();
        });
        if is_over {
            assert!(count > 3, "{line}: {count}");
            break;
        }
    }
    codes.dedup();
    codes
}

/// "Otherwise another program could exchange a link between the check and the start."
#[test]
fn nobody_can_exchange_a_link() {
    let link = Content::Link;
    for (target, new, codes) in [
        ("/bin/ps", link("evil"), [81, 1]),
        ("evil", link("/bin/ps"), [1, 81]),
        ("/bin/reboot", link("/home/unix"), [42, 3]),
        ("unix", link("/bin/log"), [5, 42]),
        ("/bin/net", link("/bin/cat"), [10, 6]),
        ("/bin/cat", link("/bin/net"), [6, 10]),
        ("/usr/bin/ps", link("/bin/ps"), [1, 40]),
        ("/bin/ps", link("/usr/bin/ps"), [40, 1]),
        // Files take the place of links.
        ("/bin/free", content(80), [80, 2]),
        ("/usr/bin/log", content(81), [81, 41]),
    ] {
        let before = [("home/x", link(target))];
        let found = exchange_everywhere(&before, "./x", 1, "home/x", &new);
        assert_eq!(found, codes, "{target}, {new:?}");
    }
}

#[test]
fn nobody_can_exchange_a_file() {
    for (old, new, codes) in [
        (content(81), Content::Link("/bin/ps"), [1, 81]),
        (content(81), Content::Link("/usr/bin/ps"), [40, 81]),
        // Both are untrusted, but only one is a Unix program.
        (content(81), content(42), [42, 81]),
        (content(42), content(81), [81, 42]),
        (content(80), content(81), [81, 80]),
    ] {
        let before = [("home/x", old)];
        let found = exchange_everywhere(&before, "./x", 1, "home/x", &new);
        assert_eq!(found, codes, "{new:?}");
    }
}

/// The same for a link to a folder on the way, for the second one of two links, and for each
/// command of a pipeline.
#[test]
fn nobody_can_exchange_a_part_of_the_way() {
    let link = Content::Link;
    let way = [("home/way", link("/bin"))];
    let found = exchange_everywhere(&way, "way/ps", 1, "home/way", &link("fake"));
    assert_eq!(found, [85, 1]);
    let way = [("home/way", link("fake"))];
    let found = exchange_everywhere(&way, "way/ps", 1, "home/way", &link("/bin"));
    assert_eq!(found, [1, 85]);

    let two = [("home/x", link("work/y")), ("home/work/y", link("/bin/ps"))];
    let found = exchange_everywhere(&two, "./x", 1, "home/work/y", &content(81));
    assert_eq!(found, [81, 1]);

    let one = [("home/x", link("/bin/log"))];
    let line = "./x | ./x | ./x";
    let mut found = exchange_everywhere(&one, line, 3, "home/x", &link("evil"));
    found.sort_unstable();
    found.dedup();
    assert_eq!(found, [5, 81]);
}

/// The same for a name without a `/`, if `init` has made a link in `/bin` or `/usr/bin` to a file
/// that others can change.
#[test]
fn nobody_can_exchange_a_command() {
    for place in ["bin/mine", "usr/bin/mine"] {
        for (old, new, codes) in [
            (content(81), Content::Link("/bin/ps"), [1, 81]),
            (Content::Link("/bin/log"), content(42), [42, 5]),
        ] {
            let before = [(place, Content::Link("/home/x")), ("home/x", old)];
            let found = exchange_everywhere(&before, "mine", 1, "home/x", &new);
            assert_eq!(found, codes, "{place}, {new:?}");
        }
    }
}

/// A file with several Pages needs several requests. They all have to be about the same file.
#[test]
fn a_long_program_is_never_made_of_two_files() {
    let long = |code: u8| {
        let mut file = program_with(code);
        // Behind the end of the code, so that it is not a part of the program.
        file.resize(200_000, code);
        Content::File(file)
    };
    let before = [("home/x", long(80))];
    let found = exchange_everywhere(&before, "./x", 1, "home/x", &long(81));
    assert_eq!(found, [81, 80]);
}
