//! `log`.

use protocol::Error;

use crate::world::{World, ran};

/// Makes lines with the numbers from `first` to before `end`, with 10 bytes each.
fn lines(first: usize, end: usize) -> String {
    (first..end)
        .map(|number| format!("[7] {number:05}\n"))
        .collect()
}

fn world(text: &str) -> World {
    let world = World::new();
    world.add_log(text);
    world
}

#[test]
fn it_prints_all_old_lines() {
    // None, few, exactly one buffer, and as many as the server keeps.
    for count in [0, 1, 409, 410, 6_553] {
        let text = lines(0, count);
        assert_eq!(world(&text).run("log"), ran(0, &text, ""), "{count}");
    }
    let exact = format!("{}{}\n", lines(0, 409), "x".repeat(5));
    assert_eq!(exact.len(), 4_096);
    assert_eq!(world(&exact).run("log"), ran(0, &exact, ""));
}

/// What was dropped before the first answer is not missing.
#[test]
fn it_begins_with_the_first_line_that_is_kept() {
    let world = world(&lines(0, 1_000));
    world.change_log(|log| log.first = 200);
    assert_eq!(world.run("log"), ran(0, &lines(20, 1_000), ""));
    assert_eq!(world.run("log -n 2"), ran(0, &lines(998, 1_000), ""));
}

/// Otherwise `log` would never end while somebody writes all the time.
#[test]
fn it_stops_at_the_end_that_the_first_answer_names() {
    for command in ["log", "log -n 700"] {
        let world = world(&lines(0, 700));
        world.change_log(|log| {
            log.meanwhile = (0..100).map(|_| (0, lines(0, 500))).collect();
            // What comes before the first answer still counts.
            log.meanwhile[0].1 = lines(700, 701);
        });
        let first = usize::from(command != "log");
        assert_eq!(world.run(command), ran(0, &lines(first, 701), ""));
    }
}

#[test]
fn it_says_that_lines_are_missing() {
    const MISSING: &str = "log: some lines are missing\n";
    // The first answer ends within line 409.
    let begun = format!("{}[7] 00\n", lines(0, 409));
    assert_eq!(begun.len(), 4_097);
    for (dropped, rest) in [
        (600, lines(600, 1_000)),
        // Everything that the first answer has named, and exactly that or more.
        (1_000, String::new()),
        (1_100, String::new()),
    ] {
        let change = |world: &World| {
            world.change_log(|log| {
                log.meanwhile = [(0, String::new()), (dropped * 10, lines(1_000, 1_200))].into();
            });
        };
        let world = world(&lines(0, 1_000));
        change(&world);
        let expected = ran(0, &format!("{begun}{rest}"), MISSING);
        assert_eq!(world.run("log"), expected, "{dropped}");
    }
    // Two times.
    let world = world(&lines(0, 1_500));
    world.change_log(|log| {
        log.meanwhile = [(0, ""), (5_000, ""), (10_000, "")]
            .map(|(first, text)| (first, text.to_owned()))
            .into();
    });
    let second = format!("{}[7] 00\n", lines(500, 909));
    let expected = format!("{begun}{second}{}", lines(1_000, 1_409));
    let result = world.run("log");
    assert!(result.out.starts_with(&expected));
    assert!(result.out.ends_with(&lines(1_409, 1_500)));
    assert_eq!((result.result, result.errors), (0, MISSING.repeat(2)));
}

/// With `-n`, a line that was only begun is a line too.
#[test]
fn the_last_lines_can_have_a_gap() {
    let world = world(&lines(0, 700));
    world.change_log(|log| log.meanwhile = [(0, String::new()), (6_980, String::new())].into());
    let expected = format!("[7] 00408\n[7] 00\n{}", lines(698, 700));
    let message = "log: some lines are missing\n";
    assert_eq!(world.run("log -n 4"), ran(0, &expected, message));
}

#[test]
fn it_prints_as_many_lines_as_tail() {
    let text = lines(0, 1_000);
    let world = world(&text);
    world.write("same", text.as_bytes());
    for number in ["0", "1", "5", "999", "1000", "1001", "99999999999999999999"] {
        let expected = world.run(&format!("tail -n {number} same"));
        assert_eq!(world.run(&format!("log -n {number}")), expected, "{number}");
        assert_eq!(world.run(&format!("log -n{number}")), expected, "{number}");
    }
    assert_eq!(world.run("log -n 7 -n 1"), ran(0, &lines(999, 1_000), ""));
}

#[test]
fn it_refuses_wrong_words() {
    let world = world("[7] a\n");
    for (line, message) in [
        ("log -n", "-n: a value is missing"),
        ("log -n x", "-n: x: this is no number of lines"),
        ("log -n -1", "-n: -1: this is no number of lines"),
        ("log -n x -n 1", "-n: x: this is no number of lines"),
        ("log -f", "-f: there is no such option"),
        ("log 5", "5: there is only the option -n"),
    ] {
        world.fails(line, &format!("log: {message}"));
    }
}

#[test]
fn it_says_what_is_wrong_with_the_server() {
    let world = World::new();
    world.fails("log", "log: the log server: not found");
    world.add_log(&lines(0, 1_000));
    world.change_log(|log| log.refusal = Some((0, Error::LimitReached)));
    let message = "the log server: too many programs or files are in use";
    world.fails("log", &format!("log: {message}"));
    // What came before is printed all the same.
    world.change_log(|log| log.refusal = Some((1, Error::Gone)));
    let result = world.run("log");
    assert_eq!(result.out, &lines(0, 1_000)[..4_096]);
    let message = "log: the log server: the server has ended\n";
    assert_eq!((result.result, &*result.errors), (1, message));
}
