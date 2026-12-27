//! Running lines, against the stand-ins.

use protocol::files::{self, Create, How};
use protocol::keyboard::{Key, KeyCode, Special};
use protocol::memory::{self, Limit};
use protocol::programs::{self, Crash, Ending, Permission};
use protocol::start_page::Stream;
use protocol::terminal::{Stop, Way};
use protocol::{Error, Name};
use runtime::either::Either;
use shell::{CrashText, meaning};

use crate::editor::{ctrl, special};
use crate::stand_ins::{
    Refusal, SHELL, TERMINAL_NAME, TestShell, World, name, number, program, with_shell,
};

/// Runs a line. Returns what it prints, and the result.
fn run(world: &World<'_, '_>, shell: &mut TestShell<'_, '_>, line: &str) -> (String, u8) {
    assert_eq!(shell.run_line(line), None, "{line}");
    world.check_nothing_is_left();
    (world.printed(), shell.last_result())
}

/// Runs lines, and compares what they print, and their results.
fn check(lines: &[(&str, &str, u8)]) {
    with_shell(|world, shell| {
        for (line, printed, result) in lines {
            let expected = ((*printed).to_owned(), *result);
            assert_eq!(run(world, shell, line), expected, "{line}");
        }
    });
}

#[test]
fn the_example_on_the_page() {
    check(&[
        ("cat *.txt", "one\ntwo\n", 0),
        ("echo \"$?\" '$?'", "0 $?\n", 0),
        ("cat none && echo yes", "cat: none: not found\n", 1),
        ("echo hi > new; cat < new", "hi\n", 0),
        ("echo hi | cat", "hi\n", 0),
        // This `lines` is `wc -l`.
        ("cat none | lines", "cat: none: not found\n0\n", 0),
    ]);
}

#[test]
fn every_result_of_the_page() {
    check(&[
        ("code 7", "", 7),
        ("code 258", "", 2),
        ("code 1; echo $?", "1\n", 0),
        ("none", "none: there is no such command\n", 127),
        ("''", ": there is no such command\n", 127),
        ("..", "..: there is no such command\n", 127),
        // As in bash, a name alone never means a folder.
        ("folder", "folder: there is no such command\n", 127),
        ("./none", "./none: not found\n", 127),
        ("/bin/folder", "/bin/folder: is a folder\n", 126),
        ("./a.txt", "./a.txt: is not a program\n", 126),
        (
            "a.txt/x",
            "a.txt/x: a part of the path is not a folder\n",
            126,
        ),
        ("~", "/home: is a folder\n", 126),
        // It stops itself with Ctrl+C or Ctrl+\.
        ("hang; echo no", "", 130),
        ("echo $?", "130\n", 0),
        ("hang x; echo $?", "131\n", 0),
        ("hang x && echo no", "", 131),
        // The program was faster than Ctrl+C. The rest of the line does not run all the same.
        ("race; echo no", "", 7),
        ("; a", "shell: a command is missing\n", 2),
        ("echo $?", "2\n", 0),
        // Nothing runs, so the result stays.
        ("code 3", "", 3),
        ("", "", 3),
        ("# comment", "", 3),
        ("echo $?", "3\n", 0),
        (
            "code 1 && echo no; code 2 && echo no && echo no; echo $?",
            "2\n",
            0,
        ),
        ("echo a && echo b", "a\nb\n", 0),
        ("cat < none; echo $?", "shell: none: not found\n1\n", 0),
        ("echo a > /bin/x", "shell: /bin/x: not allowed\n", 1),
        ("echo a > work", "shell: work: is a folder\n", 1),
        ("echo a > ''", "shell: : not a valid name\n", 1),
    ]);
}

#[test]
fn what_a_crash_means() {
    let crash = |fault, address| Crash::new(fault, address, 0x40_1234).unwrap();
    let result = |fault| meaning(Ending::Crashed(crash(fault, 0)), None);
    assert_eq!(
        [0, 6, 13, 14, 16, 17, 19].map(result),
        [136, 132, 139, 139, 136, 139, 136]
    );
    let text = CrashText(crash(Crash::FORBIDDEN_ACCESS, 8)).to_string();
    let expected = "crashed: a forbidden access to memory (number 14), at the address 0x8, \
                    by the instruction at 0x401234";
    assert_eq!(text, expected);
    let text = CrashText(crash(6, 0)).to_string();
    assert!(!text.contains("address 0x"), "{text}");
    assert!(text.ends_with("0x401234"));
}

#[test]
fn redirections() {
    with_shell(|world, shell| {
        let mut check = |line, printed: &str, result| {
            let expected = (printed.to_owned(), result);
            assert_eq!(run(world, shell, line), expected, "{line}");
        };
        // From left to right, and only the last one gets the text.
        check("echo a > one > two", "", 0);
        assert_eq!(world.file("home/one").unwrap(), "");
        assert_eq!(world.file("home/two").unwrap(), "a\n");
        check(">> two echo b", "", 0);
        assert_eq!(world.file("home/two").unwrap(), "a\nb\n");
        check("cat < one < two", "a\nb\n", 0);
        check("cat < two > three; cat three", "a\nb\n", 0);
        check("echo x > two", "", 0);
        assert_eq!(world.file("home/two").unwrap(), "x\n");
        // `stderr` stays at the terminal.
        check("print a b > two", "to stderr\n", 0);
        assert_eq!(world.file("home/two").unwrap(), "a|b\n");
        // The `*` is replaced before the file is there.
        check("echo t* > tnew", "", 0);
        assert_eq!(world.file("home/tnew").unwrap(), "three two\n");
        // One that fails: those before it have happened, those after it not.
        check(
            "echo a > first > none/x > second",
            "shell: none/x: not found\n",
            1,
        );
        assert_eq!(world.file("home/first").unwrap(), "");
        assert_eq!(world.file("home/second"), None);
        // The file is made also if there is no such command.
        check("none > made", "none: there is no such command\n", 127);
        assert_eq!(world.file("home/made").unwrap(), "");
        check("echo $? > $?", "", 0);
        assert_eq!(world.file("home/127").unwrap(), "127\n");

        let write = |append| How::Write {
            also_read: false,
            append,
            create: Create::IfMissing,
            empty: !append,
        };
        let opened = world.files.server().opened[..3].to_vec();
        let expected = [("one", false), ("two", false), ("two", true)];
        let expected = expected.map(|(file, append)| (format!("home/{file}"), write(append)));
        assert_eq!(opened, expected);
    });
}

/// Returns the answers of the root program that matter for one program: its limit and priority,
/// its name, and whether it may look at others.
fn made(world: &World<'_, '_>) -> (u64, u64, Option<Name>, bool) {
    let server = world.root.server();
    let mut made = (0, 0, None, false);
    for (client, request) in server.requests() {
        let Either::Second(request) = request else {
            continue;
        };
        match *request {
            programs::Request::Create {
                limit,
                priority,
                avx512,
            } => {
                assert_eq!((client.get(), avx512), (SHELL, false));
                made = (limit.get(), priority.get(), None, false);
            }
            programs::Request::SetName { name, .. } => made.2 = Some(name),
            programs::Request::AllowInspect { .. } => made.3 = true,
            _ => {}
        }
    }
    made
}

#[test]
fn what_a_program_gets() {
    with_shell(|world, shell| {
        run(world, shell, "cd work; print 'a b' '' > out");
        let ran = world.ran.borrow()[0].clone();
        assert_eq!(ran.words, ["print", "a b", ""]);
        assert_eq!(ran.folder, "/home/work");
        let terminal = |number: u64| Stream {
            service: name(TERMINAL_NAME),
            number: number.try_into().unwrap(),
        };
        assert_eq!(ran.streams.stdin, Some(terminal(1)));
        assert_eq!(ran.streams.stdout.unwrap().service, name("files"));
        assert_eq!(ran.streams.stderr, Some(terminal(2)));
        let services = |extra: &[&str]| -> Vec<_> {
            let usual = ["files", "clock", "pipes", TERMINAL_NAME];
            let all = usual.iter().chain(extra);
            all.map(|one| (name(one), Permission::Connect)).collect()
        };
        assert_eq!(ran.services, services(&[]));
        // The shell has 3,000 Pages here, and uses 80 and those of its buffers.
        let (limit, priority, _, _) = made(world);
        assert!((1_300..=1_460).contains(&limit), "{limit}");
        assert_eq!(priority, 20);

        // Which file it is counts, and not how its path is written.
        let own = Some(program());
        world
            .files
            .server()
            .tree
            .insert("home/work/ps".into(), own.clone());
        world
            .files
            .server()
            .tree
            .insert("home/work/reboot".into(), own.clone());
        for path in ["home/work/shutdown", "home/work/log"] {
            world.files.server().tree.insert(path.into(), own.clone());
        }
        let cases = [
            ("ps", true, None),
            ("/bin/ps", true, None),
            ("../../bin/./ps", true, None),
            ("free", true, None),
            ("./ps", false, None),
            ("reboot", false, Some("power")),
            ("../../bin/reboot", false, Some("power")),
            ("./reboot", false, None),
            ("shutdown", false, Some("power")),
            ("../../bin/shutdown", false, Some("power")),
            ("./shutdown", false, None),
            ("log", false, Some("log")),
            ("../../bin/log", false, Some("log")),
            ("./log", false, None),
            ("cat < x", false, None),
        ];
        for (line, inspects, extra) in cases {
            assert_eq!(run(world, shell, line), (String::new(), 0), "{line}");
            assert_eq!(made(world).3, inspects, "{line}");
            let expected = services(extra.as_slice());
            assert_eq!(world.ran.borrow().last().unwrap().services, expected);
        }

        // The name for lists.
        let long = "é long name with more than 24 characters";
        world
            .files
            .server()
            .tree
            .insert(format!("home/work/{long}"), own);
        run(world, shell, "./é*");
        assert_eq!(made(world).2, Some(name("__long_name_with_more_th")));
        assert_eq!(
            world.ran.borrow().last().unwrap().words,
            [format!("./{long}")]
        );
    });
}

/// Puts copies of some programs from `/bin` into `/home`, and one that `/bin` does not have.
fn add_copies(world: &World<'_, '_>) {
    let mut files = world.files.server();
    files.tree.insert("home/bin".into(), None);
    for path in ["cat", "code", "own", "work/cat", "bin/cat"] {
        files.tree.insert(format!("home/{path}"), Some(program()));
    }
}

#[test]
fn a_program_is_untrusted_if_its_file_is_not_in_bin() {
    with_shell(|world, shell| {
        add_copies(world);
        for (folder, name, is_untrusted) in [
            ("~", "cat", false),
            ("~", "/bin/cat", false),
            ("~", "/bin/../bin/cat", false),
            ("~", "../bin/./cat", false),
            ("~", "/home/work/../../bin//cat", false),
            ("/", "bin/cat", false),
            ("/bin", "./cat", false),
            ("/bin/folder", "../cat", false),
            // Copies, which have the same name and the same content.
            ("~", "./cat", true),
            ("~", "~/cat", true),
            ("~", "/bin/../home/cat", true),
            ("~", "/bin/folder/../../home/work/cat", true),
            ("/bin", "../home/cat", true),
            // This path only looks like one in `/bin`.
            ("~", "bin/cat", true),
            ("~", "./own", true),
            // The name alone always means the file in `/bin`.
            ("~/work", "cat", false),
            ("~/work", "./cat", true),
        ] {
            let line = format!("cd {folder}; {name} < ~/a.txt");
            let printed = if name == "./own" { "" } else { "one\n" };
            assert_eq!(run(world, shell, &line), (printed.into(), 0), "{line}");
            let ran = world.ran.borrow().last().unwrap().clone();
            assert_eq!(ran.words, [name.replace('~', "/home")]);
            assert_eq!(ran.is_untrusted, is_untrusted, "{line}");
        }
    });
}

#[test]
fn without_protection_an_untrusted_program_does_not_start() {
    with_shell(|world, shell| {
        add_copies(world);
        world.root.server().lack_protection();
        let why = "untrusted, and this processor offers no protection";
        for (line, printed, result) in [
            ("./code 7", format!("./code: {why}\n"), 126),
            ("~/code 7; echo $?", format!("/home/code: {why}\n126\n"), 0),
            ("./code 0 && echo no", format!("./code: {why}\n"), 126),
            ("./code 0 || echo yes", format!("./code: {why}\nyes\n"), 0),
            // The redirections have happened before.
            ("./cat < a.txt > new", format!("./cat: {why}\n"), 126),
            ("cat < new", String::new(), 0),
            // Other reasons count first.
            ("./a.txt", "./a.txt: is not a program\n".into(), 126),
            ("./none", "./none: not found\n".into(), 127),
            ("./work", "./work: is a folder\n".into(), 126),
        ] {
            assert_eq!(run(world, shell, line), (printed, result), "{line}");
        }
        // Only the programs of `/bin` have run. `echo` is built in.
        let ran = world.ran.borrow().clone();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].words, ["cat"]);
        // All others run as always, however their path is written.
        for line in ["code 7", "/bin/../bin/code 7", "cd /bin; ./code 7"] {
            assert_eq!(run(world, shell, line), (String::new(), 7), "{line}");
        }
    });
}

/// "It reads the program from the same stream, and never uses the path a second time."
#[test]
fn a_path_is_used_only_once() {
    with_shell(|world, shell| {
        add_copies(world);
        let mut files = world.files.server();
        files.links.insert("home/link".into(), "/bin/code".into());
        files.links.insert("home/folder".into(), "/bin".into());
        drop(files);
        for (command, path) in [
            ("../bin/code", "../bin/code"),
            ("/home/work/../../bin/ps", "/home/work/../../bin/ps"),
            ("/bin/code", "/bin/code"),
            ("code", "/bin/code"),
            ("./code", "./code"),
            ("./link", "./link"),
            ("folder/code", "folder/code"),
            ("u-code", "/usr/bin/u-code"),
        ] {
            let mut files = world.files.server();
            files.written.clear();
            files.asked.clear();
            drop(files);
            assert_eq!(run(world, shell, &format!("{command} 0")).1, 0, "{command}");
            let files = world.files.server();
            let count = |paths: &[String]| paths.iter().filter(|one| *one == path).count();
            assert_eq!(count(&files.written), 1, "{command}: {:?}", files.written);
            assert_eq!(count(&files.asked), 0, "{command}: {:?}", files.asked);
        }
    });
}

/// "The place in the answer decides about trust." Without an answer, nobody knows what to do with
/// the program, so it does not run. A mark is never missing, and never there without a reason.
#[test]
fn a_program_runs_only_if_the_shell_knows_its_place() {
    for (command, is_untrusted) in [("../bin/code", false), ("./code", true)] {
        let (mut ran, mut unknown) = (0, 0);
        for count in 0..20 {
            with_shell(|world, shell| {
                add_copies(world);
                run(world, shell, "code 0");
                world.files.server().refusal = Refusal::after(count, Error::LimitReached);
                assert_eq!(shell.run_line(&format!("{command} 0")), None);
                world.files.server().refusal = Refusal::default();
                world.check_nothing_is_left();
                let all = world.ran.borrow();
                if let Some(program) = all.get(1) {
                    assert_eq!(program.is_untrusted, is_untrusted, "{command}: {count}");
                    ran += 1;
                }
                let refused = world.files.server().refused;
                if let Some(Either::First(files::Request::LookAt { .. })) = refused {
                    assert_eq!((all.len(), shell.last_result()), (1, 126), "{command}");
                    unknown += 1;
                }
            });
        }
        assert!(ran > 0, "{command}");
        assert_eq!(unknown, 1, "{command}");
    }
}

#[test]
fn the_terminal_reads_by_lines_while_a_program_runs() {
    with_shell(|world, shell| {
        world.terminal.server().lines.extend(["typed\n".into()]);
        world.terminal.server().way = Way::Keys;
        // An old Ctrl+C reaches no new command.
        world.terminal.server().stop = Some(Stop::CtrlC);
        assert_eq!(run(world, shell, "cat"), ("typed\n".into(), 0));
        assert_eq!(world.terminal.server().way, Way::Lines);
    });
}

#[test]
fn a_command_that_is_too_long_fails_alone() {
    with_shell(|world, shell| {
        for number in 0..700 {
            let path = format!("home/work/{number:0200}");
            world.files.server().tree.insert(path, Some(Vec::new()));
        }
        let (printed, result) = run(
            world,
            shell,
            "cd work; echo * > /home/once; echo * *; echo $?",
        );
        assert_eq!(
            printed,
            "shell: the names for * are too long together\n126\n"
        );
        assert_eq!(result, 0);
        assert_eq!(world.file("home/once").unwrap().len(), 700 * 201 + 2);
    });
}

#[test]
fn the_shell_says_that_the_disk_does_not_work() {
    with_shell(|world, shell| {
        // So the shell has its buffer already.
        run(world, shell, "echo a > first");
        world.files.server().refusal = Refusal::after(0, protocol::files::DISK_FAILED);
        let expected = "shell: a.txt: the disk does not work\n";
        assert_eq!(run(world, shell, "cat < a.txt"), (expected.into(), 1));
    });
}

#[test]
fn a_large_file_that_is_no_program_does_no_harm() {
    with_shell(|world, shell| {
        let large = Some(vec![b'a'; 4 << 20]);
        world.files.server().tree.insert("home/large".into(), large);
        let expected = "./large: the file is too large: there is not enough memory\n";
        assert_eq!(run(world, shell, "./large"), (expected.into(), 126));
        // It was not even read.
        assert_eq!(world.files.server().bytes_read, 0);
        assert_eq!(world.files.server().opened.len(), 1);
    });
}

/// A `*` can become a name for which bash would run something of its own. Nobody can see that
/// before the line runs.
#[test]
fn a_name_from_a_star_can_belong_to_bash() {
    with_shell(|world, shell| {
        for file in ["work/true", "work/x%"] {
            world
                .files
                .server()
                .tree
                .insert(format!("home/{file}"), Some(Vec::new()));
        }
        let (printed, result) = run(world, shell, "cd work; tr* > a; echo no");
        let expected = "shell: true is a command of bash that this shell does not have\n";
        assert_eq!((printed.as_str(), result), (expected, 2));
        assert_eq!(world.file("home/work/a"), None);
    });
}

#[test]
fn built_in_commands() {
    check(&[
        ("pwd", "/home\n", 0),
        ("cd work", "", 0),
        ("pwd and more", "/home/work\n", 0),
        ("cd -", "/home\n", 0),
        ("cd -; cd; pwd", "/home/work\n/home\n", 0),
        ("cd none", "cd: none: not found\n", 1),
        ("cd a.txt", "cd: a.txt: not a folder\n", 1),
        // The folder before is still the same.
        ("cd - > to; cat ~/to", "/home/work\n", 0),
        ("cd a b", "cd: too many arguments\n", 2),
        ("cd -P", "shell: cd has no options here\n", 2),
        ("pwd -P", "shell: pwd has no options here\n", 2),
        ("exit -x", "shell: exit has no options here\n", 2),
        (
            "echo -n a -n; echo -nn; echo -; echo -nx",
            "a -n-\n-nx\n",
            0,
        ),
        (
            "echo -ne a",
            "shell: of the options of echo, only -n is supported\n",
            2,
        ),
        ("echo", "\n", 0),
        ("exit a; echo $?", "exit: needs a number\n2\n", 0),
        ("exit 1 2; echo no", "exit: too many arguments\n", 2),
        ("exit > none/x; echo $?", "shell: none/x: not found\n1\n", 0),
    ]);
    with_shell(|world, shell| {
        assert_eq!(run(world, shell, "cd -").1, 1);
        world.printed();
        assert!(run(world, shell, "help").0.contains("exit"));
        // The text goes nowhere.
        world.terminal.server().refusal = Refusal::after(1, Error::LimitReached);
        assert_eq!(run(world, shell, "echo a").1, 1);
        shell.run_line("code 3");
        assert_eq!(shell.run_line("exit; echo no"), Some(3));
        for (line, code) in [
            ("exit 258", 2),
            ("exit -1", 255),
            ("exit +7 > new", 7),
            ("exit ' \t5 '", 5),
        ] {
            assert_eq!(shell.run_line(line), Some(code), "{line}");
            world.check_nothing_is_left();
        }
    });
}

/// Whichever request to a server fails, nothing is left of the command, and the next one works.
#[test]
fn after_every_error_nothing_is_left() {
    // One `wait` for each of the three programs.
    fail_everywhere("cat < a.txt > out > out2; ps >> out; code 5", 3);
}

/// The same for a pipeline, in which the others may go on, and for `2>`.
#[test]
fn after_every_error_nothing_is_left_of_a_pipeline() {
    fail_everywhere("print a 2> e | cat | none 2>> e | lines > out; code 5", 4);
}

/// The same for untrusted programs. None of them may ever run without its mark.
#[test]
fn after_every_error_no_untrusted_program_runs_without_its_mark() {
    let line =
        "work/cat < a.txt > out; print a 2> e | work/cat | none 2>> e | lines > out; ./code 5";
    fail_everywhere(line, 5);
}

/// Runs a line, which ends with `code 5`, again and again, and lets another request fail each
/// time. `programs` is how many the line starts.
pub fn fail_everywhere(line: &str, programs: usize) {
    let mut stopped = 0;
    // For each of the three servers, one request later in each round, until the line is over.
    for server in 0..3 {
        for count in 0.. {
            let mut is_over = false;
            with_shell(|world, shell| {
                add_copies(world);
                // The shell has its buffers already.
                run(world, shell, "cat < a.txt > first");
                world.printed();
                let before = world.root.server().requests().len();
                let error = Error::LimitReached;
                match server {
                    0 => world.root.server().refuse_after(count, error),
                    1 => world.files.server().refusal = Refusal::after(count, error),
                    _ => world.terminal.server().refusal = Refusal::after(count, error),
                }
                assert_eq!(shell.run_line(line), None);
                for ran in &*world.ran.borrow() {
                    assert_eq!(ran.is_untrusted, ran.words[0].contains('/'), "{ran:?}");
                }
                // Ending a program also sends an `Exit` that comes too late, and that the
                // stand-in does not count.
                let mut ended = Vec::new();
                // The root program does not count what a program asks that was stopped.
                let mut is_late = |(client, request): &(_, _)| {
                    if let Either::Second(programs::Request::Stop { program }) = request {
                        ended.push(number(*program));
                    }
                    let exits = matches!(request, Either::Second(programs::Request::Exit { .. }));
                    let is_late = ended.contains(client);
                    ended.extend(exits.then_some(*client));
                    is_late
                };
                let mut requests = world.root.server().requests()[before..].to_vec();
                requests
                    .extract_if(.., |request| is_late(request))
                    .for_each(drop);
                let refused = requests.get(count).copied();
                is_over = match server {
                    0 => refused.is_none(),
                    1 => !world.files.server().refusal.is_over(),
                    _ => !world.terminal.server().refusal.is_over(),
                };
                // Otherwise it would refuse one of the requests below.
                match server {
                    0 => world.root.server().refuse_after(usize::MAX, error),
                    1 => world.files.server().refusal = Refusal::default(),
                    _ => world.terminal.server().refusal = Refusal::default(),
                }
                if is_over {
                    assert_eq!(shell.last_result(), 5);
                    return;
                }
                // The root program refuses these only if there is no such program. So what
                // happens after that need not be tested.
                let cleans = matches!(
                    refused,
                    Some((client, Either::Second(
                        programs::Request::Wait { .. } | programs::Request::Stop { .. }
                    ))) if server == 0 && client.get() == SHELL
                );
                if cleans {
                    stopped += 1;
                    return;
                }
                // It never refuses this for memory that is there. A server that hears so has more
                // memory left than it should.
                let unmaps = matches!(
                    refused,
                    Some((_, Either::First(memory::Request::Unmap { .. }))) if server == 0
                );
                if unmaps {
                    return;
                }
                world.check_nothing_is_left();
                world.printed();
                assert_eq!(
                    run(world, shell, "echo a; cat < a.txt; echo b | cat"),
                    ("a\none\nb\n".into(), 0)
                );
            });
            if is_over {
                // That many requests are certainly necessary.
                assert!(count > 5, "{server}: {count}");
                break;
            }
        }
    }
    assert_eq!(stopped, programs);
}

/// If the shell cannot hear when a program ends, the program must not go on.
#[test]
fn a_program_that_cannot_be_watched_is_stopped() {
    with_shell(|world, shell| {
        // The first time, there are more requests, for the connections.
        run(world, shell, "code 0");
        let before = world.root.server().requests().len();
        run(world, shell, "code 0");
        let requests = world.root.server().requests()[before..].to_vec();
        let is_watch = |request: &(protocol::ProgramNumber, _)| {
            let watches = matches!(request.1, Either::Second(programs::Request::Watch { .. }));
            request.0 == number(SHELL) && watches
        };
        let watch = requests.iter().position(is_watch).unwrap();
        world.root.server().refuse_after(watch, Error::LimitReached);
        assert_eq!(shell.run_line("code 0"), None);
        world.check_nothing_is_left();
        assert_eq!(shell.last_result(), 126);
        // It has never run.
        assert_eq!(world.ran.borrow().len(), 2);
    });
}

#[test]
fn a_shell_with_little_memory_starts_nothing() {
    with_shell(|world, shell| {
        let root = runtime::root::Root::with_calls(world.root.client(SHELL));
        let left = |root: &runtime::root::Root<_>| {
            let usage = root.usage().unwrap();
            usage.limit.get() - usage.used
        };
        let mapped = left(&root) - 100;
        let _memory = root.map(mapped, memory::Access::ReadWrite).unwrap();
        // Half of 100 is not enough for any program.
        assert!(Limit::new(50).is_none());
        let expected = "code: cannot be started: there is not enough memory\n";
        assert_eq!(run(world, shell, "code 0"), (expected.into(), 126));
    });
}

#[test]
fn somebody_types() {
    with_shell(|world, shell| {
        world.types_text("ca");
        // Tab completes, and Enter runs.
        world.types_text("\ta\t\n");
        // The program has ended without a new line. The last one comes back with Up.
        world.types_text("echo -n x\n");
        world.types([special(Special::Up), special(Special::Up)]);
        world.types_text("\n");
        world.types_text("echo \"no");
        world.types([ctrl('c')]);
        world.types_text("echo $?");
        world.types([Key::new(KeyCode::Character('\n')), ctrl('d')]);
        assert_eq!(shell.run(), Ok(0));
        world.check_nothing_is_left();
        let server = world.terminal.server();
        let rows = [server.screen.gone.clone(), server.screen.text()].concat();
        assert_eq!(
            rows,
            [
                "/home$ cat a.txt",
                "one",
                "/home$ echo -n x",
                "x",
                "/home$ cat a.txt",
                "one",
                "/home$ echo \"no^C",
                "/home$ echo $?",
                "130",
                "/home$",
                "",
            ]
        );
    });
}

#[test]
fn tab_lists_and_ctrl_l_clears() {
    with_shell(|world, shell| {
        world.types_text("cat c\t\t");
        world.types([ctrl('u')]);
        world.types_text("c\t\t");
        assert_eq!(shell.run(), Err(Error::Gone.into()));
        let rows = world.terminal.server().screen.text();
        assert_eq!(rows[..3], ["/home$ c", "cat   cd    code", "/home$ c"]);
        assert_eq!(world.terminal.server().screen.cursor(), (2, 8));
    });
    with_shell(|world, shell| {
        world.types_text("echo a\n");
        world.types_text("ab");
        world.types([ctrl('l')]);
        assert_eq!(shell.run(), Err(Error::Gone.into()));
        let rows = world.terminal.server().screen.text();
        assert_eq!(rows[..2], ["/home$ ab", ""]);
    });
}

#[test]
fn the_shell_ends() {
    with_shell(|world, shell| {
        world.types_text("code 9\n");
        world.types([ctrl('d')]);
        assert_eq!(shell.run(), Ok(9));
    });
    with_shell(|world, shell| {
        world.types_text("exit 3\nnever");
        assert_eq!(shell.run(), Ok(3));
        assert!(!world.printed().contains("never"));
    });
}

/// Nothing of a line runs if an option in it is one that only bash has.
#[test]
fn a_wrong_option_leaves_all_files_alone() {
    with_shell(|world, shell| {
        run(world, shell, "echo old > new");
        for command in [
            "echo -e a",
            "echo -n -nE a",
            "cd -P work",
            "pwd a -L",
            "exit -x",
        ] {
            let (printed, result) = run(world, shell, &format!("echo b; {command} > new"));
            assert!(printed.starts_with("shell: "), "{command}: {printed}");
            assert_eq!(result, 2, "{command}");
            assert_eq!(
                world.file("home/new").as_deref(),
                Some("old\n"),
                "{command}"
            );
        }
        // These are no options.
        let (printed, _) = run(
            world,
            shell,
            "echo a -e; echo -x -e; echo $? -e; cd -; exit -a5",
        );
        assert_eq!(printed, "shell: exit has no options here\n");
        let (printed, _) = run(world, shell, "echo a -e; echo -x -e; echo $? -e");
        assert_eq!(printed, "a -e\n-x -e\n0 -e\n");
    });
}

/// Runs the same lines in the shell and in bash, for the commands that both have.
#[test]
fn built_in_commands_do_the_same_in_bash() {
    let lines = [
        "echo; echo a  b; echo -n a; echo -nnn a; echo -n -n a; echo - -n; echo -- a; echo -nx a",
        "echo a -n; echo '' ''; echo \"a  b\" c; echo -n; echo '-n' a; echo \\\\n '\\t'",
        "pwd; cd work; pwd; cd ..; pwd; cd -; pwd; cd; pwd",
        "cd -; echo $?",
        "cd none; echo $?; cd a.txt; echo $?; pwd",
        "cd work; cd none; cd -; cd ''; echo $?; pwd",
        "cd work a; echo $?; pwd",
        "pwd a b",
        "cd work/../work; pwd; cd ./; cd -; cd none/..; echo $?",
        "cd work; cd ../../home//work/; pwd; cd -",
        "exit; echo no",
        "exit 7; echo no",
        "exit -1",
        "exit ' 5 '",
        "exit '\t5'",
        "exit ' '; echo no",
        "exit 256",
        "exit +3",
        "exit a; echo $?",
        "exit ''; echo $?",
        "exit 99999999999999999999; echo $?",
        "exit a b; echo $?",
        "exit 1 2; echo no",
        "exit > none/x; echo $?",
        "cd work > out; cd - > out; cat_is_missing; echo $?; echo *",
        "echo a > new; echo b >> new; echo *; echo c > new > other; echo n* o*",
    ];
    let mut own = Vec::new();
    for line in lines {
        with_shell(|world, shell| {
            // Without the programs, the messages and the files that only bash or we have.
            let end = shell.run_line(line);
            world.check_nothing_is_left();
            let printed = world.printed();
            let is_message = |line: &&str| {
                let starts = ["cd: ", "pwd: ", "exit: ", "shell: ", "cat_is_missing: "];
                !starts.iter().any(|start| line.starts_with(start))
            };
            let lines = printed.split_inclusive('\n').filter(is_message);
            own.push((
                lines.collect::<String>(),
                end.unwrap_or(shell.last_result()),
            ));
        });
    }
    if let Some(from_bash) = crate::bash::run_lines(&lines) {
        for ((line, own), from_bash) in lines.iter().zip(own).zip(from_bash) {
            assert_eq!(own, (from_bash.printed, from_bash.result), "{line}");
        }
    }
}
