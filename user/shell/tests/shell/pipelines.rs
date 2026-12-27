//! Running pipelines, with the real server for pipes.

use proptest::prelude::*;
use protocol::Error;
use protocol::programs;
use protocol::terminal::Stop;
use runtime::either::Either;
use shell::language::{Pipeline, parse};
use shell::replace::replace_name;

use crate::bash::{Outcome, run_lines, with_marks};
use crate::stand_ins::{Refusal, SHELL, Schedule, TestShell, World, number, program, with_shell};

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
fn bytes_go_from_one_to_the_next() {
    check(&[
        ("cat *.txt | cat | lines", "2\n", 0),
        ("echo a | cat | cat | cat | cat | cat | lines", "1\n", 0),
        // More than fits into a pipe.
        ("many 30000 | cat | lines", "30000\n", 0),
        ("many 30000 | cat > all; lines < all", "30000\n", 0),
        ("echo -n a | cat; echo b | cat", "ab\n", 0),
        // Only the first one reads from the terminal.
        ("lines | cat", "0\n", 0),
        // The result is that of the last one.
        ("code 3 | code 4", "", 4),
        ("code 3 | code 0", "", 0),
        ("code 5 | code 0 || echo no", "", 0),
        ("code 0 | code 5 || echo $?", "5\n", 0),
        ("code 5; echo $? | cat", "5\n", 0),
        ("code 4 | code 5; echo $? $? | cat", "5 5\n", 0),
        (
            "cat none | cat && echo yes",
            "cat: none: not found\nyes\n",
            0,
        ),
    ]);
}

#[test]
fn a_pipe_without_a_reader_ends_the_writer() {
    check(&[
        ("many 60000 | take 2", "1\n2\n", 0),
        ("flood | take 1", "y\n", 0),
        ("flood | cat | cat | take 1", "y\n", 0),
        ("flood | code 3", "", 3),
        ("flood | quiet", "", 0),
        ("flood | cat > none/x", "shell: none/x: not found\n", 1),
        ("flood | none", "none: there is no such command\n", 127),
        ("flood | cat < a.txt", "one\n", 0),
        (
            "flood | take 1 && flood | code 1 || echo end",
            "y\nend\n",
            0,
        ),
    ]);
}

/// Without `take_back` at the right moment, these would wait for ever.
#[test]
fn a_program_that_never_uses_its_pipe_holds_up_nobody() {
    check(&[
        ("sleep | cat", "", 0),
        ("sleep | lines", "0\n", 0),
        ("sleep | cat | cat | lines", "0\n", 0),
        ("flood | sleep", "", 0),
        ("flood | cat | sleep | lines", "0\n", 0),
        ("quiet | sleep | lines | sleep | cat", "", 0),
        ("sleep | sleep | sleep", "", 0),
    ]);
}

#[test]
fn the_others_run_if_one_cannot() {
    check(&[
        ("none | lines", "none: there is no such command\n0\n", 0),
        ("echo a | none", "none: there is no such command\n", 127),
        (
            "echo a | none | lines",
            "none: there is no such command\n0\n",
            0,
        ),
        (
            "echo a | cat | ./none | cat | lines",
            "./none: not found\n0\n",
            0,
        ),
        (
            "./a.txt | ~ | code 7",
            "./a.txt: is not a program\n/home: is a folder\n",
            7,
        ),
        ("lines < none | lines", "shell: none: not found\n0\n", 0),
        (
            "echo a | cat > none/x | lines",
            "shell: none/x: not found\n0\n",
            0,
        ),
        ("echo a | cat > none/x", "shell: none/x: not found\n", 1),
        (
            "a | b | c",
            "a: there is no such command\nb: there is no such command\nc: there is no such command\n",
            127,
        ),
        (
            "none | none || echo $?",
            "none: there is no such command\nnone: there is no such command\n127\n",
            0,
        ),
    ]);
}

/// Runs lines with a copy of `cat` in `/home`. Returns which programs have run, and which of
/// them were untrusted.
fn check_with_copy(protects: bool, lines: &[(&str, &str, u8)]) -> Vec<(String, bool)> {
    let mut all = Vec::new();
    with_shell(|world, shell| {
        world
            .files
            .server()
            .tree
            .insert("home/cat".into(), Some(program()));
        if !protects {
            world.root.server().lack_protection();
        }
        for (line, printed, result) in lines {
            let expected = ((*printed).to_owned(), *result);
            assert_eq!(run(world, shell, line), expected, "{line}");
        }
        let ran = world.ran.borrow();
        all.extend(
            ran.iter()
                .map(|ran| (ran.words[0].clone(), ran.is_untrusted)),
        );
    });
    all
}

#[test]
fn each_part_of_a_pipeline_is_trusted_or_not_for_itself() {
    let lines = [
        ("echo a | cat | ./cat | /bin/../bin/cat", "a\n", 0),
        ("./cat a.txt | lines", "1\n", 0),
    ];
    let ran = check_with_copy(true, &lines);
    let expected = [
        ("cat", false),
        ("./cat", true),
        ("/bin/../bin/cat", false),
        ("./cat", true),
        ("lines", false),
    ];
    let expected = expected.map(|(name, is_untrusted)| (name.to_owned(), is_untrusted));
    // A built-in command in a pipeline can run as a program of its own.
    let ran: Vec<_> = ran.into_iter().filter(|(name, _)| name != "echo").collect();
    assert_eq!(ran, expected);
}

#[test]
fn the_others_run_if_an_untrusted_one_gets_no_protection() {
    let why = "./cat: untrusted, and this processor offers no protection\n";
    let nothing = format!("{why}0\n");
    let twice = format!("{why}{why}7\n");
    let lines = [
        ("echo a | ./cat | lines", nothing.as_str(), 0),
        ("./cat a.txt | lines", nothing.as_str(), 0),
        ("echo a | ./cat", why, 126),
        ("flood | ./cat", why, 126),
        ("./cat a.txt | ./cat | code 7 || echo $?", twice.as_str(), 0),
    ];
    let ran = check_with_copy(false, &lines);
    assert!(ran.iter().all(|(name, mark)| name != "./cat" && !mark));
}

#[test]
fn a_redirection_counts_more_than_a_pipe() {
    check(&[
        ("echo a > new | lines; cat new", "0\na\n", 0),
        ("echo a | cat < a.txt", "one\n", 0),
        ("print x 2> new | cat; cat new", "x\nto stderr\n", 0),
        (
            "echo a | print b 2> new > other; cat new other",
            "to stderr\nb\n",
            0,
        ),
        ("echo a | cat > new | echo b; cat new", "b\na\n", 0),
    ]);
}

/// What the shell says about a command goes to where its redirections lead, as far as they have
/// been carried out.
#[test]
fn messages_go_into_the_file() {
    check(&[
        (
            "none 2> e; echo $?; cat e",
            "127\nnone: there is no such command\n",
            0,
        ),
        (
            "none 2>> e; echo; cat e",
            "\nnone: there is no such command\nnone: there is no such command\n",
            0,
        ),
        (
            "cd none 2> e; echo $?; cat e",
            "1\ncd: none: not found\n",
            0,
        ),
        (
            "cat 2> e < none; echo $?; cat e",
            "1\nshell: none: not found\n",
            0,
        ),
        (
            "cat < none 2> e; echo $?; cat e",
            "shell: none: not found\n1\nshell: none: not found\n",
            0,
        ),
        (
            "echo a 2> none/x; echo $?",
            "shell: none/x: not found\n1\n",
            0,
        ),
        (
            "cat 2> e 2> f < none; cat e; cat f",
            "shell: none: not found\n",
            0,
        ),
        ("cat 2> e 2> f/x; cat e", "shell: f/x: not a folder\n", 0),
        ("print a 2> e; cat e", "a\nto stderr\n", 0),
        ("echo a 2> e; cat e", "a\n", 0),
        (
            "cd a b 2> e; echo $?; cat e",
            "2\ncd: too many arguments\n",
            0,
        ),
        ("exit a 2> e; cat e", "exit: needs a number\n", 0),
        (
            "none 2> e | none 2> f; cat e f",
            "none: there is no such command\nnone: there is no such command\n",
            0,
        ),
        (
            "cat 2> e < none | lines; cat e",
            "0\nshell: none: not found\n",
            0,
        ),
        (
            "./a.txt 2> e; echo $?; cat e",
            "126\n./a.txt: is not a program\n",
            0,
        ),
    ]);
}

#[test]
fn echo_in_a_pipeline_is_a_program() {
    with_shell(|world, shell| {
        assert_eq!(run(world, shell, "echo a | cat"), ("a\n".into(), 0));
        assert_eq!(world.ran.borrow()[0].words, ["echo", "a"]);
        assert_eq!(run(world, shell, "echo a"), ("a\n".into(), 0));
        assert_eq!(world.ran.borrow().len(), 2);
    });
}

/// A `*` can become the name of a command that is refused. Then nothing of the pipeline runs, and
/// no file is touched.
#[test]
fn nothing_runs_if_a_star_becomes_a_refused_name() {
    with_shell(|world, shell| {
        for file in ["true", "cd", "echo", "%1"] {
            let path = format!("home/work/{file}");
            world.files.server().tree.insert(path, Some(Vec::new()));
        }
        run(world, shell, "cd work");
        let begun = world.root.server().requests().len();
        let bash = "is a command of bash that this shell does not have";
        for (line, name, why) in [
            ("echo a > new | tr*; echo no", "true", bash),
            ("t* | cat > new; echo no", "true", bash),
            ("cat | cat > new | *1 || echo no", "%1", bash),
            (
                "echo a > new | cat | c*; echo no",
                "cd",
                "is built into the shell, and cannot be in a pipeline",
            ),
        ] {
            let expected = format!("shell: {name} {why}\n");
            assert_eq!(run(world, shell, line), (expected, 2), "{line}");
            assert_eq!(world.file("home/work/new"), None, "{line}");
        }
        let server = world.root.server();
        let is_create = |request: &(_, _)| {
            matches!(request.1, Either::Second(programs::Request::Create { .. }))
        };
        assert!(!server.requests()[begun..].iter().any(is_create));
        drop(server);
        assert_eq!(run(world, shell, "ec* | cat"), ("\n".into(), 0));
    });
}

#[test]
fn one_command_that_is_too_long_fails_alone_in_a_pipeline() {
    with_shell(|world, shell| {
        for number in 0..700 {
            let path = format!("home/work/{number:0200}");
            world.files.server().tree.insert(path, Some(Vec::new()));
        }
        let (printed, result) = run(
            world,
            shell,
            "cd work; echo * * 2> /home/e | lines; cat ~/e",
        );
        // The redirections come after the words.
        let expected = "shell: the names for * are too long together\n0\ncat: /home/e: not found\n";
        assert_eq!((printed.as_str(), result), (expected, 1));
    });
}

/// Returns the limits of all programs that were created since a request.
fn limits(world: &World<'_, '_>, since: usize) -> Vec<u64> {
    let server = world.root.server();
    let requests = server.requests()[since..].iter();
    requests
        .filter_map(|(_, request)| match request {
            Either::Second(programs::Request::Create { limit, .. }) => Some(limit.get()),
            _ => None,
        })
        .collect()
}

#[test]
fn all_get_equal_parts_of_the_memory() {
    with_shell(|world, shell| {
        run(world, shell, "code 0");
        let mut before = world.root.server().requests().len();
        let mut next = |world: &World<'_, '_>, shell: &mut TestShell<'_, '_>, line: &str| {
            run(world, shell, line);
            let limits = limits(world, before);
            before = world.root.server().requests().len();
            limits
        };
        let whole = next(world, shell, "code 0")[0];
        // Half of what is left of 3,000 Pages.
        assert!((1_300..=1_460).contains(&whole), "{whole}");
        for count in 2..=7 {
            let line = vec!["quiet"; count].join(" | ");
            let parts = next(world, shell, &line);
            assert_eq!(parts, vec![whole / count as u64; count], "{count}");
        }
        // One that cannot be started takes nothing from the others, and they get no more.
        let parts = next(world, shell, "quiet | none | quiet");
        assert_eq!(parts, [whole / 3; 2]);
    });
}

/// All orders in which `count` programs can come.
fn orders(count: usize) -> Vec<Vec<usize>> {
    let mut orders = vec![Vec::new()];
    for next in 0..count {
        let longer = orders.iter().flat_map(|order: &Vec<usize>| {
            (0..=order.len()).map(move |place| {
                let mut order = order.clone();
                order.insert(place, next);
                order
            })
        });
        orders = longer.collect();
    }
    orders
}

/// Lines with what they print and their result, whatever runs first.
const LINES: &[(&str, &str, u8)] = &[
    ("quiet | quiet | quiet | code 3", "", 3),
    ("cat a.txt | cat | cat | lines", "1\n", 0),
    ("many 20000 | cat | take 3 | lines", "3\n", 0),
    ("flood | cat | take 1 | quiet", "", 0),
    ("sleep | lines | quiet | lines", "0\n", 0),
    ("flood | quiet | flood | take 1", "y\n", 0),
    ("quiet | cat | sleep | lines", "0\n", 0),
    ("echo a | sleep | cat | code 9", "", 9),
    ("flood | none 2> e | lines | cat", "0\n", 0),
    ("none 2> e | flood | none 2> f | lines", "0\n", 0),
    ("many 9 | lines > new | cat | lines; cat new", "0\n9\n", 0),
    (
        "many 9 | cat 2> e < none | cat | lines; cat e",
        "0\nshell: none: not found\n",
        0,
    ),
];

#[test]
fn programs_can_end_in_every_order() {
    assert_eq!(orders(4).len(), 24);
    for (line, printed, result) in LINES {
        for order in orders(4) {
            with_shell(|world, shell| {
                *world.schedule.borrow_mut() = Schedule::Order(order.clone());
                let expected = ((*printed).to_owned(), *result);
                assert_eq!(run(world, shell, line), expected, "{line} {order:?}");
            });
        }
    }
}

/// The programs also run while the shell starts others, and several end at once.
#[test]
fn programs_can_run_at_any_moment() {
    for seed in 1..=60 {
        with_shell(|world, shell| {
            *world.schedule.borrow_mut() = Schedule::Random(seed);
            for (line, printed, result) in LINES {
                let expected = ((*printed).to_owned(), *result);
                assert_eq!(run(world, shell, line), expected, "{line} {seed}");
            }
        });
    }
}

/// Whenever somebody presses Ctrl+C or Ctrl+\, nothing is left.
#[test]
fn a_key_stops_all_programs() {
    for (stop, own) in [(Stop::CtrlC, 130), (Stop::CtrlBackslash, 131)] {
        for line in [
            "flood | cat | cat",
            "sleep | flood | lines",
            "cat | flood | quiet",
        ] {
            let mut results = Vec::new();
            for steps in 0..40 {
                with_shell(|world, shell| {
                    world.presses.borrow_mut().push_back((steps, stop));
                    // Some of them would never end by themselves.
                    let line = format!("{line} | hang; echo $?");
                    let (printed, result) = run(world, shell, &line);
                    results.push((printed, result));
                });
            }
            let expected = match stop {
                Stop::CtrlC => (String::new(), own),
                Stop::CtrlBackslash => (format!("{own}\n"), 0),
            };
            // `hang` itself presses Ctrl+C, so sometimes that comes first.
            let from_hang = (String::new(), 130);
            assert!(
                results
                    .iter()
                    .all(|one| *one == expected || *one == from_hang),
                "{results:?}"
            );
            assert!(results.contains(&expected));
        }
    }
}

/// The last program has ended before somebody presses a key. In bash, the result is 130 after
/// Ctrl+C all the same, and that of the last program after Ctrl+\.
#[test]
fn a_key_after_the_end_of_the_last_program() {
    for (first, line, printed, result) in [
        (1, "hang | code 4; echo no", "", 130),
        (1, "hang x | code 4; echo $?", "4\n", 0),
        (0, "code 4 | hang; echo no", "", 130),
        (0, "code 4 | hang x; echo $?", "131\n", 0),
        // All programs were faster.
        (0, "code 4 | race; echo no", "", 7),
    ] {
        with_shell(|world, shell| {
            *world.schedule.borrow_mut() = Schedule::Order(vec![first]);
            let expected = (printed.to_owned(), result);
            assert_eq!(run(world, shell, line), expected, "{line}");
        });
    }
}

/// Whichever request of the shell the server for pipes refuses, nothing is left, nobody waits for
/// ever, and the next line works.
#[test]
fn the_server_for_pipes_refuses_something() {
    let line = "many 9 | cat 2> e | lines | cat; code 5";
    for error in [Error::LimitReached, protocol::pipes::FULL] {
        for count in 0.. {
            let mut is_over = false;
            with_shell(|world, shell| {
                world.refuse_pipes(Refusal::after(count, error));
                assert_eq!(shell.run_line(line), None);
                world.check_nothing_is_left();
                assert_eq!(shell.last_result(), 5);
                is_over = !world.has_refused_pipes();
                let printed = world.printed();
                if is_over {
                    assert_eq!(printed, "9\n");
                } else if count < 3 {
                    // Not even one of them runs without all pipes.
                    let why = if error == Error::LimitReached {
                        "a limit is reached"
                    } else {
                        "there is not enough memory"
                    };
                    assert_eq!(printed, format!("shell: cannot make a pipe: {why}\n"));
                    assert_eq!(world.ran.borrow().len(), 1);
                    assert_eq!(world.file("home/e"), None);
                } else {
                    let printed = printed + &world.file("home/e").unwrap();
                    assert!(printed.contains("cannot be started"), "{count}: {printed}");
                }
                world.refuse_pipes(Refusal::default());
                assert_eq!(run(world, shell, "echo a | cat"), ("a\n".into(), 0));
            });
            if is_over {
                // 3 pipes with two ends each.
                assert_eq!(count, 9);
                break;
            }
        }
    }
}

/// The server for pipes can end at any moment, and a new one can take its place at once. Its
/// streams have the same numbers again.
#[test]
fn the_server_for_pipes_ends() {
    for has_new in [false, true] {
        for schedule in [
            Schedule::Order(vec![]),
            Schedule::Random(5),
            Schedule::Random(6),
        ] {
            for count in 0.. {
                let mut is_over = false;
                with_shell(|world, shell| {
                    *world.schedule.borrow_mut() = schedule.clone();
                    world.end_pipes_after(count, has_new);
                    let line = "many 9 | cat | cat | lines | cat; code 5";
                    assert_eq!(shell.run_line(line), None);
                    world.check_nothing_is_left();
                    assert_eq!(shell.last_result(), 5);
                    is_over = !world.have_pipes_ended();
                    let printed = world.printed();
                    if has_new && count <= 3 {
                        // At 0, the shell has connected a moment ago, and does not try a third
                        // time. After that, the new server gives a pipe the numbers of one that is
                        // gone.
                        let expected = "shell: cannot make a pipe: the server has ended\n";
                        assert_eq!(printed, expected, "{count}");
                        assert_eq!(world.ran.borrow().len(), 1, "{count}");
                    } else if is_over {
                        assert_eq!(printed, "9\n", "{count}");
                    }
                    if has_new || is_over {
                        world.end_pipes_after(usize::MAX, false);
                        assert_eq!(run(world, shell, "echo a | cat"), ("a\n".into(), 0));
                    } else {
                        let why = "shell: cannot make a pipe: not found\n";
                        assert_eq!(run(world, shell, "echo a | cat"), (why.into(), 126));
                        // Everything else goes on.
                        assert_eq!(run(world, shell, "cat a.txt"), ("one\n".into(), 0));
                    }
                });
                if is_over {
                    assert!(count > 20, "{count}");
                    break;
                }
            }
        }
    }
}

/// If the shell cannot hear when one program ends, that one must not go on, and the others do.
#[test]
fn one_program_cannot_be_watched() {
    for place in 0..3 {
        with_shell(|world, shell| {
            let line = "many 9 | cat | lines";
            run(world, shell, line);
            let before = world.root.server().requests().len();
            assert_eq!(run(world, shell, line), ("9\n".into(), 0));
            let requests = world.root.server().requests()[before..].to_vec();
            // Only requests of the shell count.
            let mut own = requests
                .iter()
                .filter(|(client, _)| *client == number(SHELL));
            let mut left = place;
            let watch = own.position(|(_, request)| {
                let is_watch = matches!(request, Either::Second(programs::Request::Watch { .. }));
                let is_wanted = is_watch && left == 0;
                left -= usize::from(is_watch && left > 0);
                is_wanted
            });
            let mut server = world.root.server();
            server.refuse_program_after(number(SHELL), watch.unwrap(), Error::LimitReached);
            drop(server);
            let expected = if place == 2 { ("", 126) } else { ("0\n", 0) };
            let expected = (expected.0.to_owned(), expected.1);
            assert_eq!(run(world, shell, line), expected, "{place}");
        });
    }
}

/// More pipelines than there can be pipes. The programs never ask a server, because the stand-in
/// for the root program has room for few connections.
#[test]
fn nothing_is_left_after_many_pipelines() {
    with_shell(|world, shell| {
        for _ in 0..50 {
            let line = "quiet | quiet 2> e | none 2> e | quiet | quiet > f";
            assert_eq!(run(world, shell, line), (String::new(), 0));
        }
        assert_eq!(run(world, shell, "many 9 | lines"), ("9\n".into(), 0));
    });
}

/// Runs a line in a new shell with an unusual order of the programs. Returns what
/// [`run_lines`] returns for bash.
fn outcome(line: &str, seed: u64) -> Outcome {
    let mut outcome = None;
    with_shell(|world, shell| {
        *world.schedule.borrow_mut() = Schedule::Random(seed);
        let end = shell.run_line(line);
        world.check_nothing_is_left();
        // How each of our messages can begin.
        let marked = |text: &str| {
            let starts = ["shell: ", "none: ", "./", "/home: ", "cd: ", "exit: "];
            with_marks(text, &starts)
        };
        let paths: Vec<String> = world.files.server().tree.keys().cloned().collect();
        let files = paths.iter().filter_map(|path| {
            let name = path.strip_prefix("home/")?;
            let text = world.file(path).filter(|_| !name.contains('/'))?;
            Some((name.to_owned(), marked(&text)))
        });
        outcome = Some(Outcome {
            files: files.collect(),
            printed: marked(&world.printed()),
            result: end.unwrap_or(shell.last_result()),
        });
    });
    outcome.unwrap()
}

/// Compares what the shell does with what bash does.
fn compare(lines: &[&str], seed: u64) -> Result<(), String> {
    let Some(from_bash) = run_lines(lines) else {
        return Ok(());
    };
    for (line, mut from_bash) in lines.iter().zip(from_bash) {
        let mut own = outcome(line, seed);
        for printed in [&mut own.printed, &mut from_bash.printed] {
            // Our terminal shows `stderr` too.
            *printed = printed
                .split_inclusive('\n')
                .filter(|line| {
                    !["MESSAGE", "to stderr", "cat: "]
                        .iter()
                        .any(|one| line.starts_with(one))
                })
                .collect();
        }
        if own != from_bash {
            return Err(format!(
                "{line}\n--- bash: {from_bash:?}\n--- this shell: {own:?}"
            ));
        }
    }
    Ok(())
}

#[test]
fn pipelines_do_the_same_in_bash() {
    let mut lines = vec![
        "echo hi | cat; echo $?",
        "cat *.txt | lines; cat none | lines; echo $?",
        "code 3 | code 4; echo $?; code 4 | code 0; echo $?; none | code 5; echo $?",
        "echo a | none; echo $?; echo a | ./none; echo $?; echo a | ./a.txt; echo $?",
        "echo a | ~ || echo $?",
        "flood | take 3; echo $?; flood | code 7; echo $?; flood | cat | cat | quiet; echo $?",
        "many 30000 | cat | lines; many 30000 | take 2 | lines",
        "echo a > new | lines; echo a | cat < a.txt; cat < none | lines; echo $?",
        "echo a | cat > none/x; echo $?; echo a | cat > none/x | lines; echo $?",
        "echo a | cat 2> e > none/x; echo $?; cat e",
        "code 1 || echo a || echo b; code 0 || echo c && echo d; code 1 && echo e || echo f",
        "code 1 && echo a; echo $?; code 0 || echo a; echo $?; code 5 || code 6 || echo $?",
        "code 1 | code 0 && echo a || echo b; code 0 | code 1 && echo a || echo b",
        "none 2> e; echo $?; cat e; none 2>> e | none 2> f; cat e f | lines",
        "cd none 2> e; cd a b 2>> e; exit a 2>> e; pwd 2>> e; lines < e",
        "cat 2> e < none; cat < none 2> f; cat 2> g > none/x; echo $?",
        "exit 3 2> e; echo no",
        "exit 1 2 2> e; echo no",
        "print a 2> e | print b 2> f | cat 2> g; cat e f g",
        "print a > e 2> f; print b >> e 2>> f; cat e f; print c 2> h > h; cat h",
        "echo 2> e; echo a2> e; echo '2'> f; echo \\2> g; echo 2 > h; echo 2 2>> h",
        "echo a | echo b | echo c; echo $? | cat",
        "'echo' a | cat; echo -n a | cat; echo -n -n | lines; echo -- a | cat; echo '' '' | cat",
        "echo a|cat|cat|cat|cat|cat|lines",
        "cd work; echo a | cat > y; cat y; cd ..; cat work/y | lines",
        "echo * > new | cat; cat new; echo * | cat",
        "cat 2>none/x | lines || echo no; code 2 2>'' || echo $?",
    ];
    // Without these, there would be nothing in the lines above that can differ.
    let known: Vec<_> = LINES.iter().map(|(line, ..)| *line).collect();
    lines.extend(known.iter().filter(|line| !line.contains("sleep")));
    for line in &lines {
        if let Err(refusal) = parse(line) {
            panic!("{line}: {refusal}");
        }
    }
    for seed in 1..=3 {
        if let Err(difference) = compare(&lines, seed) {
            panic!("{difference}");
        }
    }
}

/// Returns whether no file matters to two commands of a pipeline. They run at the same time, so
/// nobody knows what bash would do.
fn is_settled(line: &str) -> bool {
    let pipelines = parse(line).unwrap_or_default();
    pipelines.iter().all(|Pipeline { commands, .. }| {
        let mut names: Vec<_> = commands
            .iter()
            .flat_map(|one| {
                // The name of a program matters only if it is a path.
                let is_path = one.words[0].text().is_some_and(|name| name.contains('/'));
                let words = one.words.iter().skip(usize::from(!is_path));
                words.chain(one.redirections.iter().map(|one| &one.name))
            })
            .map(|word| replace_name(word, 0).trim_start_matches("./").to_owned())
            .collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        commands.len() == 1 || names.len() == count
    })
}

/// A line with several commands, some of which the shell refuses.
fn line() -> impl Strategy<Value = String> {
    let command = prop::sample::select(vec![
        "echo a",
        "echo b c",
        "echo $?",
        "cat",
        "cat",
        "cat a.txt",
        "cat e",
        "cat f",
        "cat none",
        "cat 'b c.txt'",
        "print x",
        "print $?",
        "code 0",
        "code 3",
        "code $?",
        "lines",
        "lines",
        "take 1",
        "many 5",
        "none",
        "./a.txt",
        "./none",
        "~",
        "quiet",
        "cd work",
        "cd none",
        "pwd",
        "exit",
        "exit 9",
        "exit 1 2",
        "true",
        "echo -e",
    ]);
    let kind = prop::sample::select(vec![">", ">>", "<", "2>", "2>>", "2> g <", "1>", "2>&1 >"]);
    // The first ones more often, so that there is something to read later.
    let file = prop::sample::select(vec![
        "e", "e", "f", "f", "g", "a.txt", "none/x", "none", "''",
    ]);
    let redirection = prop_oneof![
        3 => Just(String::new()),
        2 => (kind, file).prop_map(|(kind, file)| format!(" {kind} {file}")),
    ];
    let separator =
        prop::sample::select(vec![" | ", "|", " | ", " | ", " && ", " || ", "; ", "; "]);
    let command = (command, redirection.clone(), redirection, separator);
    prop::collection::vec(command, 1..7).prop_map(|commands| {
        let mut line = String::new();
        for (index, (command, one, other, separator)) in commands.iter().enumerate() {
            let separator = if index == 0 { "" } else { separator };
            line += &format!("{separator}{command}{one}{other}");
        }
        line
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 12, ..ProptestConfig::default() })]

    /// What the shell accepts does the same in bash, and of what it refuses, nothing runs.
    #[test]
    fn random_pipelines_do_the_same_in_bash(
        lines in prop::collection::vec(line(), 100),
        seed in 1..u64::MAX,
    ) {
        let (accepted, refused): (Vec<&str>, Vec<&str>) =
            lines.iter().map(String::as_str).partition(|line| parse(line).is_ok());
        prop_assert!(!accepted.is_empty() && !refused.is_empty());
        let settled: Vec<_> = accepted.into_iter().filter(|line| is_settled(line)).collect();
        compare(&settled, seed).map_err(TestCaseError::fail)?;
        with_shell(|world, shell| {
            shell.run_line("echo a > e; echo a; none; code 7");
            world.printed();
            let tree = world.files.server().tree.clone();
            let before = world.root.server().requests().len();
            let opened = world.files.server().opened.len();
            for line in refused {
                assert_eq!(shell.run_line(line), None);
                assert_eq!(shell.last_result(), 2, "{line}");
                let printed = world.printed();
                assert!(printed.starts_with("shell: "), "{line}: {printed}");
                assert_eq!(printed.lines().count(), 1, "{line}: {printed}");
            }
            assert_eq!(world.root.server().requests().len(), before);
            assert_eq!(world.files.server().opened.len(), opened);
            assert_eq!(world.files.server().tree, tree);
        });
    }
}
