//! Where the shell looks for a command, and names with links in `*` and Tab. From
//! `docs/spec/shell.md`: "Without one, the shell looks in `/bin`, and then in `/usr/bin`. A link
//! counts as what it leads to."

use protocol::Error;

use crate::running::fail_everywhere;
use crate::stand_ins::{Content, Refusal, TestShell, World, program_with, unix_with, with_shell};
use crate::unix::run;

/// What the shell says if there is no such command.
const NOTHING: &str = "x: there is no such command\n";

fn put(world: &World<'_, '_>, path: &str, content: Content) {
    world.files.server().put(path, content);
}

/// Runs the command `x`. Returns the code of the program that has run, or the result. Nothing may
/// be left in both cases, also no open stream.
fn try_x(world: &World<'_, '_>, shell: &mut TestShell<'_, '_>) -> Result<u8, (String, u8)> {
    let before = world.ran.borrow().len();
    let result = run(world, shell, "x");
    match &world.ran.borrow()[before..] {
        [] => Err(result),
        [ran] => {
            assert_eq!((ran.words[0].as_str(), result), ("x", (String::new(), 0)));
            Ok(ran.code[0])
        }
        _ => panic!("two programs have run"),
    }
}

/// What can be at one of the two places. `None` is nothing, `folder` a folder, and `text` a file
/// that is no program.
fn put_kind(world: &World<'_, '_>, path: &str, kind: &str, code: u8) {
    let content = match kind {
        "nothing" => return,
        "folder" => {
            world.files.server().tree.insert(path.into(), None);
            return;
        }
        "program" => Content::File(program_with(code)),
        "unix" => Content::File(unix_with(code)),
        "text" => Content::File(b"text".to_vec()),
        "link to a program" => {
            put(world, "tmp/a", Content::File(program_with(code)));
            Content::Link("/tmp/a")
        }
        "link to a folder" => Content::Link("/home/work"),
        "link to nothing" => Content::Link("/home/nothing"),
        "link through a file" => Content::Link("/home/a.txt/x"),
        "link that is no path" => Content::Link("a\0b"),
        "circle" => Content::Link("x"),
        kind => panic!("{kind}"),
    };
    put(world, path, content);
}

/// Those kinds behind which the shell goes on looking.
const NO_FILES: [&str; 6] = [
    "nothing",
    "folder",
    "link to a folder",
    "link to nothing",
    "link through a file",
    "link that is no path",
];

#[test]
fn bin_comes_first() {
    for first in ["program", "unix", "link to a program"] {
        for second in ["nothing", "program", "unix", "text", "folder", "circle"] {
            with_shell(|world, shell| {
                put_kind(world, "bin/x", first, 1);
                put_kind(world, "usr/bin/x", second, 2);
                assert_eq!(try_x(world, shell), Ok(1), "{first}, {second}");
            });
        }
    }
}

/// "The path leads to a file that is no program": the first file counts, as in bash.
#[test]
fn a_file_that_is_no_program_is_found_too() {
    for (first, second) in [
        ("text", "program"),
        ("text", "nothing"),
        ("nothing", "text"),
    ] {
        with_shell(|world, shell| {
            put_kind(world, "bin/x", first, 1);
            put_kind(world, "usr/bin/x", second, 2);
            let expected = Err(("x: is not a program\n".to_owned(), 126));
            assert_eq!(try_x(world, shell), expected, "{first}, {second}");
        });
    }
}

/// What is no file in `/bin` hides nothing in `/usr/bin`.
#[test]
fn the_search_goes_on_behind_what_is_no_file() {
    for first in NO_FILES {
        for second in ["program", "unix", "link to a program"] {
            with_shell(|world, shell| {
                put_kind(world, "bin/x", first, 1);
                put_kind(world, "usr/bin/x", second, 2);
                assert_eq!(try_x(world, shell), Ok(2), "{first}, {second}");
            });
        }
        for second in NO_FILES {
            with_shell(|world, shell| {
                put_kind(world, "bin/x", first, 1);
                put_kind(world, "usr/bin/x", second, 2);
                let expected = Err((NOTHING.to_owned(), 127));
                assert_eq!(try_x(world, shell), expected, "{first}, {second}");
            });
        }
    }
}

/// "A link counts as what it leads to", and a circle leads to nothing. Bash does the same: it goes on
/// looking, and the result is 127 if there is nothing else.
#[test]
fn the_search_goes_on_behind_a_circle_of_links() {
    let nothing = || Err((NOTHING.to_owned(), 127));
    for (first, second, expected) in [
        ("circle", "program", Ok(2)),
        ("circle", "unix", Ok(2)),
        ("circle", "nothing", nothing()),
        ("nothing", "circle", nothing()),
        ("circle", "circle", nothing()),
    ] {
        with_shell(|world, shell| {
            put_kind(world, "bin/x", first, 1);
            put_kind(world, "usr/bin/x", second, 2);
            assert_eq!(try_x(world, shell), expected, "{first}, {second}");
        });
    }
}

/// "`/usr`: the files of Unix programs, if the image has any."
#[test]
fn an_image_without_usr() {
    for missing in ["usr", "usr/bin", "usr is a file", "usr/bin is a file"] {
        with_shell(|world, shell| {
            let mut files = world.files.server();
            files.tree.retain(|path, _| !path.starts_with("usr/"));
            if missing == "usr" {
                files.tree.remove("usr");
            }
            if let Some(path) = missing.strip_suffix(" is a file") {
                files.tree.insert(path.into(), Some(Vec::new()));
            }
            drop(files);
            let nothing = Err((NOTHING.to_owned(), 127));
            assert_eq!(try_x(world, shell), nothing, "{missing}");
            put_kind(world, "bin/x", "program", 1);
            assert_eq!(try_x(world, shell), Ok(1), "{missing}");
            // Tab and the rest go on too.
            world.types_text("cod\t 7\n");
            world.types([crate::editor::ctrl('d')]);
            assert_eq!(shell.run(), Ok(7), "{missing}");
        });
    }
}

/// A name without a `/` never means something in the current folder, and one with it never
/// something in `/bin`.
#[test]
fn the_current_folder_does_not_count() {
    with_shell(|world, shell| {
        put_kind(world, "home/x", "program", 3);
        assert_eq!(try_x(world, shell), Err((NOTHING.to_owned(), 127)));
        put_kind(world, "usr/bin/x", "program", 2);
        run(world, shell, "cd /tmp");
        assert_eq!(try_x(world, shell), Ok(2));
        assert_eq!(
            run(world, shell, "./x"),
            ("./x: not found\n".to_owned(), 127)
        );
    });
}

/// Paths to links that lead to no program.
#[test]
fn a_path_with_a_wrong_link() {
    with_shell(|world, shell| {
        put(world, "home/none", Content::Link("/home/nothing"));
        put(world, "home/folder", Content::Link("/bin"));
        put(world, "home/text", Content::Link("a.txt"));
        put(world, "home/self", Content::Link("self"));
        put(world, "home/one", Content::Link("work/two"));
        put(world, "home/work/two", Content::Link("/home/one"));
        for (line, results) in [
            // "There is no such command."
            ("./none", &[127][..]),
            // "The path leads to a folder or to a file that is no program."
            ("./folder", &[126]),
            ("./text", &[126]),
            // The page does not say which of the two this is.
            ("./self", &[126, 127]),
            ("./one", &[126, 127]),
            ("work/two", &[126, 127]),
            ("./self/x", &[126, 127]),
        ] {
            let (printed, result) = run(world, shell, line);
            assert!(results.contains(&result), "{line}: {result}");
            assert!(printed.starts_with(line), "{line}: {printed}");
            assert_eq!(printed.lines().count(), 1, "{line}: {printed}");
        }
        assert_eq!(world.ran.borrow().len(), 0);
        // "If the file is no program, that counts first."
        world.root.server().lack_protection();
        let expected = ("./text: is not a program\n".to_owned(), 126);
        assert_eq!(run(world, shell, "./text"), expected);
    });
}

/// "A path can lead through 40 links."
#[test]
fn a_long_row_of_links() {
    with_shell(|world, shell| {
        let mut files = world.files.server();
        files.put("home/l1", Content::Link("/bin/cat"));
        for number in 2..=41 {
            let target = format!("l{}", number - 1);
            files.links.insert(format!("home/l{number}"), target);
        }
        drop(files);
        assert_eq!(run(world, shell, "./l40"), (String::new(), 0));
        assert_eq!(world.ran.borrow().len(), 1);
        assert_ne!(run(world, shell, "./l41").1, 0);
        assert_eq!(world.ran.borrow().len(), 1);
    });
}

/// Whichever request to the file server fails while the shell looks, no stream stays open.
#[test]
fn no_stream_stays_open_after_an_error() {
    for (first, second) in [
        ("circle", "program"),
        ("text", "nothing"),
        ("folder", "unix"),
        ("nothing", "text"),
        ("link to a program", "nothing"),
    ] {
        for error in [Error::NotFound, Error::LimitReached, Error::NotAllowed] {
            for count in 0..15 {
                with_shell(|world, shell| {
                    put_kind(world, "bin/x", first, 1);
                    put_kind(world, "usr/bin/x", second, 2);
                    world.files.server().refusal = Refusal::after(count, error);
                    // It looks for things that are left.
                    run(world, shell, "x");
                    world.files.server().refusal = Refusal::default();
                    run(world, shell, "x | x");
                });
            }
        }
    }
}

/// The same for all servers, with commands in `/usr/bin`.
#[test]
fn nothing_is_left_after_every_error_in_the_search() {
    fail_everywhere("u-code 1; none; folder; u-code 2 | u-cat; code 5", 4);
}

/// A link to a folder, one to a file, one to nothing, and a circle.
fn add_links(world: &World<'_, '_>) {
    put(world, "home/l-folder", Content::Link("work"));
    put(world, "home/l-file", Content::Link("/home/a.txt"));
    put(world, "home/l-nothing", Content::Link("nothing"));
    put(world, "home/l-circle", Content::Link("l-circle"));
    put(world, "home/.l-hidden", Content::Link("work"));
}

/// "Links are found like files, also if they lead to nothing, and those to a folder count as
/// folders too."
#[test]
fn a_star_finds_links() {
    with_shell(|world, shell| {
        add_links(world);
        for (line, printed) in [
            ("echo l*", "l-circle l-file l-folder l-nothing\n"),
            ("echo *n*g", "l-nothing\n"),
            ("echo .l*", ".l-hidden\n"),
            // "A pattern with a `/` at its end finds only folders, and they keep the `/`."
            ("echo l*/", "l-folder/\n"),
            ("echo */", "l-folder/ work/\n"),
            ("echo l-n*/ l-c*/ l-fi*/", "l-n*/ l-c*/ l-fi*/\n"),
            // Through a link.
            ("echo */x", "l-folder/x work/x\n"),
            ("echo l*/*", "l-folder/x\n"),
            ("echo l-folder/*", "l-folder/x\n"),
            ("echo l-fo*/../l-fi*", "l-folder/../l-file\n"),
            ("echo l-circle/* l-nothing/*", "l-circle/* l-nothing/*\n"),
            // A name behind the `*` can be a link too.
            ("cd /; echo h*/l-file", "home/l-file\n"),
            ("echo h*/l-folder/", "home/l-folder/\n"),
            ("echo h*/l-nothing/", "h*/l-nothing/\n"),
        ] {
            assert_eq!(run(world, shell, line), (printed.into(), 0), "{line}");
        }
    });
}

/// "Also if they lead to nothing", and also if the `*` is only in the name of a folder. In bash,
/// that is so.
#[test]
fn a_star_finds_links_to_nothing_behind_it() {
    with_shell(|world, shell| {
        add_links(world);
        for (line, printed) in [
            ("cd /; echo h*/l-nothing", "home/l-nothing\n"),
            ("echo h*/l-circle", "home/l-circle\n"),
        ] {
            assert_eq!(run(world, shell, line), (printed.into(), 0), "{line}");
        }
    });
}

/// Types something, and returns the last row with text.
fn typed(world: &World<'_, '_>, shell: &mut TestShell<'_, '_>, keys: &str) -> Vec<String> {
    world.types_text(keys);
    // Nobody types any more.
    assert_eq!(shell.run(), Err(Error::Gone.into()));
    let mut rows = world.terminal.server().screen.text();
    rows.retain(|row| !row.is_empty());
    rows
}

/// "The same goes for Tab."
#[test]
fn tab_finds_links() {
    for (keys, row) in [
        ("cat l-fo\tx", "/home$ cat l-folder/x"),
        ("cat l-fi\tx", "/home$ cat l-file x"),
        ("cat l-n\tx", "/home$ cat l-nothing x"),
        ("cat l-c\tx", "/home$ cat l-circle x"),
        ("cat l-folder/\ty", "/home$ cat l-folder/x y"),
        // Commands. Folders are none, also through a link.
        ("nam\ty", "/home$ name-p y"),
    ] {
        with_shell(|world, shell| {
            add_links(world);
            put(world, "bin/name-p", Content::Link("code"));
            put(world, "bin/name-f", Content::Link("folder"));
            assert_eq!(typed(world, shell, keys), [row], "{keys:?}");
        });
    }
}

/// Tab offers the commands of both folders, each name once.
#[test]
fn tab_finds_commands_in_both_folders() {
    with_shell(|world, shell| {
        for path in ["bin/zz-a", "usr/bin/zz-a", "usr/bin/zz-b"] {
            put(world, path, Content::File(program_with(0)));
        }
        put(world, "usr/bin/zz-c", Content::Link("zz-b"));
        put(world, "usr/bin/zz-d", Content::Link("/home/work"));
        world
            .files
            .server()
            .tree
            .insert("usr/bin/zz-e".into(), None);
        let rows = typed(world, shell, "z\t\t");
        assert_eq!(rows, ["/home$ zz-", "zz-a  zz-b  zz-c", "/home$ zz-"]);
    });
}

/// "`cd link`: `pwd` prints the path of the real folder, and `cd ..` leads to the folder above that
/// one."
#[test]
fn cd_through_a_link() {
    with_shell(|world, shell| {
        put(world, "home/way", Content::Link("/usr/bin"));
        put(world, "home/text", Content::Link("a.txt"));
        put(world, "home/none", Content::Link("nothing"));
        put(world, "home/self", Content::Link("self"));
        for (line, printed) in [
            ("cd way; pwd; cd ..; pwd", "/usr/bin\n/usr\n"),
            ("cd ~; cd way/..; pwd; cd -", "/usr\n/home\n"),
            ("cd way; cd -; cd -", "/home\n/usr/bin\n"),
        ] {
            run(world, shell, "cd");
            assert_eq!(run(world, shell, line), (printed.into(), 0), "{line}");
        }
        run(world, shell, "cd");
        for name in ["text", "none", "self"] {
            assert_eq!(run(world, shell, &format!("cd {name}")).1, 1, "{name}");
            assert_eq!(run(world, shell, "pwd"), ("/home\n".into(), 0), "{name}");
        }
    });
}

/// Redirections go through links, and to where they lead.
#[test]
fn redirections_follow_links() {
    with_shell(|world, shell| {
        add_links(world);
        let run = |shell: &mut _, line| run(world, shell, line);
        assert_eq!(run(shell, "cat < l-file"), ("one\n".into(), 0));
        assert_eq!(run(shell, "echo a >> l-file"), (String::new(), 0));
        assert_eq!(world.file("home/a.txt").as_deref(), Some("one\na\n"));
        // "If the path ends with a link that leads to nothing, the file is made at its target."
        assert_eq!(run(shell, "echo b > l-nothing"), (String::new(), 0));
        assert_eq!(world.file("home/nothing").as_deref(), Some("b\n"));
        assert_eq!(run(shell, "echo c > l-folder").1, 1);
        assert_eq!(run(shell, "echo c > l-circle").1, 1);
        assert_eq!(run(shell, "cat < l-circle; u-code 0").1, 0);
    });
}
