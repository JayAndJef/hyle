//! Ctrl+C and Ctrl+\ while Unix programs run, from "Unix programs" and "Results" in
//! `docs/spec/shell.md`.
//!
//! What the programs do is in [`tools`](crate::tools). `stay` and `u-wait` wait for ever. `u-catch
//! 2 7` handles Ctrl+C, prints `got 2` each time, and ends with 7 after the second one.

use proptest::prelude::*;
use protocol::programs::{self, Recipients, Signal};
use protocol::terminal::Stop::{self, CtrlBackslash, CtrlC};
use runtime::either::Either;

use crate::stand_ins::{SHELL, Schedule, TestShell, World, name, number, with_shell};

/// Runs a line while somebody presses these keys, each one when all programs wait. Returns what is
/// printed, and the result.
#[track_caller]
fn run(
    world: &World<'_, '_>,
    shell: &mut TestShell<'_, '_>,
    line: &str,
    keys: &[Stop],
) -> (String, u8) {
    world.press(keys);
    assert_eq!(shell.run_line(line), None, "{line}");
    let left = std::mem::take(&mut *world.presses.borrow_mut());
    assert_eq!(left, [], "{line}: nobody had to press these");
    // The mode and the group in front too.
    world.check_nothing_is_left();
    (world.printed(), shell.last_result())
}

/// Runs lines, and compares what they print, and their results.
#[track_caller]
fn check(cases: &[(&str, &[Stop], &str, u8)]) {
    for (line, keys, printed, result) in cases {
        with_shell(|world, shell| {
            let expected = ((*printed).to_owned(), *result);
            assert_eq!(run(world, shell, line, keys), expected, "{line}, {keys:?}");
        });
    }
}

const C: &[Stop] = &[CtrlC];
const BACKSLASH: &[Stop] = &[CtrlBackslash];

/// "If somebody stops a command with Ctrl+C, the rest of the line does not run either. For a Unix
/// program, that is so if its result is 130."
#[test]
fn ctrl_c_for_one_unix_program() {
    check(&[
        // It does not handle the signal.
        ("u-wait; echo no", C, "", 130),
        ("u-wait || echo no", C, "", 130),
        // It handles it, and ends.
        ("u-catch 1 0; echo $?", C, "got 2\n0\n", 0),
        ("u-catch 1 0 && echo yes", C, "got 2\nyes\n", 0),
        ("u-catch 1 5; echo $?", C, "got 2\n5\n", 0),
        ("u-catch 1 5 && echo no", C, "got 2\n", 5),
        ("u-catch 1 5 || echo yes", C, "got 2\nyes\n", 0),
        ("u-catch 1 130; echo no", C, "got 2\n", 130),
        ("u-catch 1 130 || echo no", C, "got 2\n", 130),
        // It handles it, and goes on.
        (
            "u-catch 2 7; echo $?",
            &[CtrlC, CtrlC],
            "got 2\ngot 2\n7\n",
            0,
        ),
        (
            "u-catch 3 130; echo no",
            &[CtrlC; 3],
            "got 2\ngot 2\ngot 2\n",
            130,
        ),
        // Nobody has pressed anything.
        ("u-code 130; echo yes", &[], "yes\n", 0),
        // The next one has its own group in front.
        (
            "u-catch 1 0; u-catch 1 5; echo $?",
            &[CtrlC, CtrlC],
            "got 2\ngot 2\n5\n",
            0,
        ),
        (
            "u-catch 1 0; u-wait; echo no",
            &[CtrlC, CtrlC],
            "got 2\n",
            130,
        ),
        (
            "u-catch 1 0; stay; echo no",
            &[CtrlC, CtrlC],
            "got 2\n",
            130,
        ),
        ("u-code 3; stay; echo no", C, "", 130),
    ]);
}

/// "Ctrl+\ ends all of them, without asking." And: "After Ctrl+\, it goes on, as after any other
/// command that has failed."
#[test]
fn ctrl_backslash_ends_everything() {
    check(&[
        ("u-wait; echo $?", BACKSLASH, "131\n", 0),
        ("u-wait || echo $?", BACKSLASH, "131\n", 0),
        ("u-wait && echo no", BACKSLASH, "", 131),
        ("u-catch 1 0; echo $?", BACKSLASH, "131\n", 0),
        ("u-family 3; echo $?", BACKSLASH, "131\n", 0),
        ("u-job 0 3; echo $?", BACKSLASH, "131\n", 0),
        ("u-gone 1 3; echo $?", BACKSLASH, "131\n", 0),
        ("u-front 0 3; echo $?", BACKSLASH, "131\n", 0),
        ("u-front 1 3; echo $?", BACKSLASH, "131\n", 0),
        ("u-wait | u-catch 1 0; echo $?", BACKSLASH, "131\n", 0),
        ("stay | u-catch 1 0; echo $?", BACKSLASH, "131\n", 0),
        ("u-catch 1 0 | stay; echo $?", BACKSLASH, "131\n", 0),
        ("u-wait | stay | u-wait; echo $?", BACKSLASH, "131\n", 0),
        // The last one had ended before.
        ("u-wait | u-code 4; echo $?", BACKSLASH, "4\n", 0),
        ("u-wait | code 4; echo $?", BACKSLASH, "4\n", 0),
        ("stay | u-code 4; echo $?", BACKSLASH, "4\n", 0),
        // After Ctrl+C.
        (
            "u-catch 2 7; echo $?",
            &[CtrlC, CtrlBackslash],
            "got 2\n131\n",
            0,
        ),
        (
            "u-catch 3 130; echo $?",
            &[CtrlC, CtrlC, CtrlBackslash],
            "got 2\ngot 2\n131\n",
            0,
        ),
        (
            "stay | u-catch 2 7; echo $?",
            &[CtrlC, CtrlBackslash],
            "got 2\n131\n",
            0,
        ),
        (
            "u-wait | u-catch 2 7; echo $?",
            &[CtrlC, CtrlBackslash],
            "got 2\n131\n",
            0,
        ),
    ]);
}

/// "The shell asks the terminal which group is in front, and sends signal 2 to it."
#[test]
fn ctrl_c_goes_to_the_group_in_front() {
    check(&[
        // Its own program is in the same group.
        ("u-family 0 3; echo $?", C, "got 2\nchild: signal 2\n3\n", 0),
        // Only the other group is in front, as while `bash` runs a command.
        ("u-job 0 3; echo $?", C, "child: signal 2\n3\n", 0),
        ("u-job 0 130; echo no", C, "child: signal 2\n", 130),
        // "If no program is in it any more, it sends the signal to each program."
        ("u-gone 1 3; echo $?", C, "got 2\n3\n", 0),
        (
            "u-gone 2 3; echo $?",
            &[CtrlC, CtrlC],
            "got 2\ngot 2\n3\n",
            0,
        ),
        // Nothing is in front, or a group of a program that does not exist or is not the shell's.
        ("u-front 0 3; echo $?", C, "got 2\n3\n", 0),
        ("u-front 2 3; echo $?", C, "got 2\n3\n", 0),
        ("u-front 3 3; echo $?", C, "got 2\n3\n", 0),
        // Programs for Hyle next to it do not matter.
        ("stay | u-job 0 3; echo $?", C, "child: signal 2\n3\n", 0),
    ]);
}

/// A program can also put the group of the shell in front. "If it is alone there, the answer is 0
/// programs" in `docs/spec/copies.md`, so no program is in this group either.
#[test]
fn ctrl_c_still_works_if_the_shell_itself_is_in_front() {
    check(&[("u-front 1 3; echo $?", C, "got 2\n3\n", 0)]);
}

/// "If several Unix programs run in one pipeline, it sends the signal to each program that it has
/// started, and to its group."
#[test]
fn ctrl_c_for_several_unix_programs() {
    check(&[
        ("u-wait | u-wait; echo no", C, "", 130),
        ("u-wait | u-catch 1 4; echo $?", C, "got 2\n4\n", 0),
        ("u-catch 1 4 > f | u-wait; echo no", C, "", 130),
        ("u-wait | u-catch 1 130; echo no", C, "got 2\n", 130),
        (
            "u-catch 1 3 > f | u-catch 1 4; echo $?; cat f",
            C,
            "got 2\n4\ngot 2\n",
            0,
        ),
        (
            "u-catch 1 3 > f | u-catch 1 5 > g | u-catch 1 4; echo $?; cat f g",
            C,
            "got 2\n4\ngot 2\ngot 2\n",
            0,
        ),
        // The groups of both: the program of the first one ends too.
        (
            "u-family 0 3 > f | u-catch 1 4; echo $?; cat f",
            C,
            "got 2\n4\ngot 2\nchild: signal 2\n",
            0,
        ),
        // One of them goes on, and the shell goes on waiting for it.
        (
            "u-catch 1 3 > f | u-catch 2 4; echo $?; cat f",
            &[CtrlC, CtrlC],
            "got 2\ngot 2\n4\ngot 2\n",
            0,
        ),
        (
            "u-catch 2 3 > f | u-catch 1 4; echo $?; cat f",
            &[CtrlC, CtrlC],
            "got 2\n4\ngot 2\ngot 2\n",
            0,
        ),
        // The first one is in front, but has ended.
        ("u-code 0 | u-catch 1 4; echo $?", C, "got 2\n4\n", 0),
        ("u-code 0 | u-wait; echo no", C, "", 130),
        // Or it could not be started.
        ("none 2> e | u-catch 1 4; echo $?", C, "got 2\n4\n", 0),
    ]);
}

/// "Programs for Hyle in the same line end at once, as ever."
#[test]
fn ctrl_c_for_both_kinds() {
    check(&[
        ("stay | u-wait; echo no", C, "", 130),
        ("u-wait | stay; echo no", C, "", 130),
        ("stay | u-catch 1 4; echo $?", C, "got 2\n4\n", 0),
        ("stay | u-catch 1 130; echo no", C, "got 2\n", 130),
        ("u-catch 1 4 > f | stay; echo no", C, "", 130),
        ("stay | u-catch 1 4 > f | stay; echo no", C, "", 130),
        (
            "u-catch 1 3 > f | stay | u-catch 1 4; echo $?",
            C,
            "got 2\n4\n",
            0,
        ),
        // The Unix program goes on.
        (
            "stay | u-catch 2 4; echo $?",
            &[CtrlC, CtrlC],
            "got 2\ngot 2\n4\n",
            0,
        ),
        ("u-catch 2 4 > f | stay; echo no", &[CtrlC, CtrlC], "", 130),
        // It had ended before.
        ("u-code 0 | stay; echo no", C, "", 130),
        ("u-code 0 | stay | code 4; echo no", C, "", 130),
    ]);
}

/// The programs for Hyle do not wait until the Unix programs have ended.
#[test]
fn programs_for_hyle_end_with_the_first_ctrl_c() {
    for line in [
        "stay | u-catch 2 4",
        "u-catch 2 4 > f | stay",
        "stay | u-catch 2 4 > f | stay",
    ] {
        with_shell(|world, shell| {
            let before = world.root.server().requests().len();
            run(world, shell, line, &[CtrlC, CtrlC]);
            let requests = world.root.server().requests()[before..].to_vec();
            let place = |find: &dyn Fn(&programs::Request) -> bool| -> Vec<usize> {
                let own = requests.iter().enumerate();
                own.filter(|(_, (client, request))| {
                    client.get() == SHELL && matches!(request, Either::Second(one) if find(one))
                })
                .map(|(index, _)| index)
                .collect()
            };
            let stops = place(&|one| matches!(one, programs::Request::Stop { .. }));
            let signals = place(&|one| matches!(one, programs::Request::SendSignal { .. }));
            assert_eq!(stops.len(), line.matches("stay").count(), "{line}");
            assert!(
                stops.last() < signals.last(),
                "{line}: {stops:?} {signals:?}"
            );
        });
    }
}

/// "If somebody stops a command with Ctrl+C, the rest of the line does not run", also if the last
/// program had ended before. See `pipelines::a_key_after_the_end_of_the_last_program`.
#[test]
fn ctrl_c_after_the_end_of_the_last_program() {
    check(&[("stay | code 4; echo no", C, "", 130)]);
    with_shell(|world, shell| {
        let (printed, result) = run(world, shell, "u-wait | code 4; echo no", C);
        assert_eq!(printed, "");
        // The page does not say which of the two. In bash, it is 130.
        assert!([4, 130].contains(&result), "{result}");
    });
}

/// Ctrl+C has ended nobody here: the only program that ran has handled it. So the rest of the line
/// runs, as in bash. "For a Unix program, that is so if its result is 130."
#[test]
fn the_line_goes_on_if_ctrl_c_has_ended_nobody() {
    check(&[("u-catch 1 3 > f | code 4; echo $?", C, "4\n", 0)]);
}

/// "For a Unix program, that is so if its result is 130", whether it ends before or after the
/// shell has asked to hear of its end.
#[test]
fn the_moment_of_the_end_changes_nothing() {
    for (line, file) in [
        ("stay | u-code 4; echo $?", "u-code"),
        ("stay | u-code 0; echo $?", "u-code"),
        ("u-wait | u-code 4; echo $?", "u-code"),
        ("stay | code 4; echo $?", "code"),
    ] {
        for keys in [C, BACKSLASH] {
            let outcomes = [false, true].map(|at_once| {
                let mut outcome = None;
                with_shell(|world, shell| {
                    if at_once {
                        let code = if line.contains(" 4") { 4 } else { 0 };
                        world.root.server().end_at_begin(name(file), code);
                    }
                    outcome = Some(run(world, shell, line, keys));
                });
                outcome
            });
            assert_eq!(outcomes[0], outcomes[1], "{line}, {keys:?}");
        }
    }
}

/// "After each line, the shell sets the usual mode of the terminal again, and puts no group in
/// front." [`run`] checks that.
#[test]
fn the_terminal_is_as_usual_after_each_line() {
    for (line, keys) in [
        ("u-raw 0 0", &[][..]),
        ("u-raw 0 7", &[]),
        ("u-raw 0 0 | code 1", &[]),
        ("u-raw 0 0 || echo no", &[]),
        ("u-raw 0 0 && none", &[]),
        ("u-raw 0 0; cd none", &[]),
        ("u-raw 0 0; echo a > none/x", &[]),
        ("u-raw 0 0; ./a.txt", &[]),
        ("u-raw 0 0; exit 1 2", &[]),
        ("u-raw 0 0 | stay; echo no", C),
        ("u-raw 0 0 | u-wait; echo no", C),
        ("u-raw 0 0 | u-wait; echo no", BACKSLASH),
    ] {
        with_shell(|world, shell| {
            // So something was unusual.
            run(world, shell, line, keys);
            assert!(world.ran.borrow()[0].words[0] == "u-raw");
        });
    }
    // Also after a line that ends the shell.
    with_shell(|world, shell| {
        assert_eq!(shell.run_line("u-raw 0 0; exit 3"), Some(3));
        world.check_nothing_is_left();
    });
    // The next line can be typed as usual.
    with_shell(|world, shell| {
        world.types_text("u-raw 0 4\necho $?\n");
        world.types([crate::editor::ctrl('d')]);
        assert_eq!(shell.run(), Ok(0));
        // A line with only the 4, among the rows of the editor.
        let printed = world.printed();
        assert!(printed.lines().any(|line| line == "4"), "{printed:?}");
        world.check_nothing_is_left();
    });
}

/// How a program has ended, by what the root program was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// It could not be started.
    Never,
    /// By itself.
    Exit(u8),
    /// By the signal for Ctrl+C.
    Signal,
    /// The shell has stopped it.
    Stop,
}

/// Returns how the program with this number has ended.
fn end_of(requests: &[(protocol::ProgramNumber, Request)], program: u64) -> End {
    let interrupt = Signal::new(2);
    let mut handles = false;
    for (client, request) in requests {
        let Either::Second(request) = request else {
            continue;
        };
        match (client.get(), request) {
            (own, programs::Request::Exit { code }) if own == program => {
                return End::Exit((code % 256).try_into().unwrap());
            }
            (
                own,
                programs::Request::Handle {
                    signals,
                    program: None,
                },
            ) if own == program => {
                handles = signals.has(interrupt.unwrap());
            }
            (SHELL, programs::Request::Stop { program: stopped }) if *stopped == program => {
                return End::Stop;
            }
            (SHELL, programs::Request::SendSignal { to, signal }) => {
                let to_it = [Recipients::Program(program), Recipients::Group(program)];
                if *signal == interrupt && to_it.contains(to) && !handles {
                    return End::Signal;
                }
            }
            _ => {}
        }
    }
    panic!("program {program} has not ended");
}

type Request = Either<protocol::memory::Request, programs::Request>;

/// What the page says about a pipeline: its result, and whether the rest of the line runs. `None`
/// where it does not say enough.
fn model(commands: &[&str], ends: &[End], stops: &[Stop]) -> (Option<u8>, Option<bool>) {
    let is_unix = |place: usize| commands[place].starts_with("u-") && ends[place] != End::Never;
    let has = |stop| stops.contains(&stop);
    let result_of = |place: usize| match ends[place] {
        End::Never => 127,
        End::Exit(code) => code,
        End::Signal => 130,
        // "Programs for Hyle in the same line end at once." So the first key counts for them.
        End::Stop if !is_unix(place) && stops[0] == CtrlC => 130,
        End::Stop => 131,
    };
    // What can never happen.
    for (place, end) in ends.iter().enumerate() {
        match end {
            End::Stop if is_unix(place) => assert!(has(CtrlBackslash), "{commands:?} {ends:?}"),
            End::Stop => assert!(!stops.is_empty(), "{commands:?} {ends:?}"),
            End::Signal => assert!(is_unix(place) && has(CtrlC), "{commands:?} {ends:?}"),
            End::Never | End::Exit(_) => {}
        }
    }
    let last = ends.len() - 1;
    let result = result_of(last);
    if !has(CtrlC) {
        return (Some(result), Some(true));
    }
    if has(CtrlBackslash) {
        // Both were pressed. The page only says what each of them does alone.
        return (Some(result), (result == 131).then_some(true));
    }
    if is_unix(last) {
        return (Some(result), Some(result != 130));
    }
    if ends.contains(&End::Stop) {
        return (Some(130), Some(false));
    }
    // The last one is not a Unix program and had ended before. Two tests above are about this.
    (None, None)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..ProptestConfig::default() })]

    /// Any programs, any keys at any moment, and programs that run in any order.
    #[test]
    fn random_pipelines_and_keys(
        commands in prop::collection::vec(
            prop::sample::select(vec![
                "code 0", "code 3", "stay", "stay", "sleep", "none", "u-none", "cat a.txt",
                "u-code 0", "u-code 3", "u-code 130", "u-wait", "u-wait", "u-sleep", "u-cat a.txt",
                "u-catch 1 0", "u-catch 1 5", "u-catch 1 130", "u-catch 2 0", "u-catch 3 6",
                "u-gone 1 0", "u-gone 2 7",
            ]),
            1..=5,
        ),
        keys in prop::collection::vec((0..12_usize, prop::bool::weighted(0.75)), 0..4),
        seed in 1..u64::MAX,
    ) {
        with_shell(|world, shell| {
            *world.schedule.borrow_mut() = Schedule::Random(seed);
            for (steps, is_c) in &keys {
                let stop = if *is_c { CtrlC } else { CtrlBackslash };
                world.presses.borrow_mut().push_back((*steps, stop));
            }
            // Some of them would never end.
            world.press(&[CtrlBackslash; 2]);
            let before = world.root.server().requests().len();
            let line = commands.join(" | ") + "; echo $? > after";
            assert_eq!(shell.run_line(&line), None);
            world.check_nothing_is_left();
            world.presses.borrow_mut().clear();

            let requests = world.root.server().requests()[before..].to_vec();
            // One such request for each program, in the order of the pipeline.
            let mut started = requests.iter().filter_map(|(client, request)| match request {
                Either::Second(programs::Request::SetName { program, .. })
                    if *client == number(SHELL) => Some(*program),
                _ => None,
            });
            let ends: Vec<End> = commands
                .iter()
                .map(|command| {
                    if command.ends_with("none") {
                        End::Never
                    } else {
                        end_of(&requests, started.next().unwrap())
                    }
                })
                .collect();
            assert_eq!(started.next(), None);
            let stops = world.terminal.server().stops.clone();
            let (result, goes_on) = model(&commands, &ends, &stops);
            let after = world.file("home/after");
            let found = after.as_ref().map_or(shell.last_result(), |text| {
                text.trim_end().parse().unwrap()
            });
            let why = format!("{line}: {ends:?}, {stops:?}");
            if let Some(result) = result {
                assert_eq!(found, result, "{why}");
            }
            if let Some(goes_on) = goes_on {
                assert_eq!(after.is_some(), goes_on, "{why}");
            }
        });
    }
}
