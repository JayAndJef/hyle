//! `ps`, `free`, `date`, `sleep`, `clear`, `reboot`, `shutdown`, `crash` and `spin`.

use protocol::memory::Limit;
use protocol::programs::{Amount, Priority, StartAddress};
use protocol::start_page::Streams;
use protocol::{Error, ProgramNumber};
use runtime::root::Root;

use crate::others_on_paper::{ERRORS, OUTPUT};
use crate::world::{TIME, World, name, ran, stream_at};

#[test]
fn ps_lists_all_programs() {
    let world = World::new();
    let init = Root::with_calls(world.root.client(1));
    let create = |text| {
        let limit = Limit::new(200).unwrap();
        let program = init
            .create(limit, Priority::new(5).unwrap(), false)
            .unwrap();
        init.set_name(program, name(text)).unwrap();
        program
    };
    let (new, running, ended) = (create("new-one"), create("a-long-name"), create("ended"));
    let amount = |amount| Amount::new(amount).unwrap();
    init.give_share(new, amount(1)).unwrap();
    init.give_share(running, amount(125)).unwrap();
    init.give_share(ended, amount(794)).unwrap();
    // The program that `a-long-name` creates is untrusted too.
    init.mark_untrusted(running).unwrap();
    init.mark_untrusted(ended).unwrap();
    let start = StartAddress::new(0x40_0000).unwrap();
    init.begin(running, start, 0).unwrap();
    init.begin(ended, start, 0).unwrap();
    init.stop(ended).unwrap();
    let limit = Limit::new(80).unwrap();
    let child = Root::with_calls(world.root.client(running.get()));
    let child = child.create(limit, Priority::new(5).unwrap(), false);
    // All with the same share together. What is less than a thousandth does not show.
    world.root.server().run(running, 2_000_000_000);
    world.root.server().run(child.unwrap(), 1_041_999_999);
    // `ps` uses the share of `init` here.
    let ps = ProgramNumber::new(100).unwrap();
    world.root.server().run(ps, 61_002_000_000);
    // 1 is `init`, 2 to 5 are the servers, and 100 is `ps`. How much `init` has depends on the
    // buffers of the servers.
    let ran = world.run("ps");
    let pages = init.next_program(0).unwrap().unwrap().pages;
    let table = format!(
        "\
NUMBER  CREATOR  STATE      KIB    SHARE  SECONDS  NAME
     1        0  running   {:>4}      2.0   61.002  init
     2        1  running    384     of 1           -
     3        1  running    320     of 1           -
     4        1  running    320     of 1           -
     5        1  running    320     of 1           -
   100        1  running    320     of 1           -
  1000        1  new        320      0.1    0.000  new-one
  1001        1  running!   640     12.5    3.041  a-long-name
  1002        1  ended!     320                    ended
  1003     1001  new!       320  of 1001           -
",
        pages * 4
    );
    assert_eq!(ran.out, table);
    assert_eq!((ran.result, ran.errors.as_str()), (0, ""));
}

/// A program can end while `ps` asks for it. Its row then lacks something, but is there.
#[test]
fn ps_goes_on_if_a_program_disappears() {
    for after in 1..=3 {
        let world = World::new();
        let streams = Streams {
            stdin: None,
            stdout: stream_at("terminal/1", OUTPUT),
            stderr: stream_at("terminal/1", ERRORS),
        };
        world.root.server().refuse_after(after, Error::NotFound);
        let ran = world.run_with_streams(&["ps"], streams);
        assert_eq!((ran.result, ran.errors.as_str()), (0, ""), "{after}");
        // The names of the columns, four servers and `ps`.
        assert_eq!(ran.out.lines().count(), 6, "{}", ran.out);
    }
}

#[test]
fn free_says_how_much_ram_there_is() {
    let world = World::new();
    let init = Root::with_calls(world.root.client(1));
    let ran = world.run("free");
    let overview = init.overview().unwrap();
    let lines: Vec<Vec<&str>> = ran
        .out
        .lines()
        .map(|line| line.split_whitespace().collect())
        .collect();
    assert_eq!(lines[0], ["total", "used", "free"]);
    let numbers: Vec<u64> = lines[1][1..]
        .iter()
        .map(|number| number.parse().unwrap())
        .collect();
    assert_eq!((lines[1][0], lines.len()), ("RAM:", 2));
    assert_eq!(numbers[0], overview.pages * 4);
    assert_eq!(numbers[1] + numbers[2], numbers[0]);
    // The columns are straight.
    let ends = |line: &str, word: &str| line.find(word).unwrap() + word.len();
    let (head, row) = ran.out.split_once('\n').unwrap();
    assert_eq!(ends(head, "total"), ends(row, lines[1][1]));
    assert_eq!(head.len(), row.trim_end().len());
}

#[test]
fn an_error_of_the_root_program_is_no_empty_table() {
    let world = World::new();
    let streams = || Streams {
        stdin: None,
        stdout: stream_at("terminal/1", OUTPUT),
        stderr: stream_at("terminal/1", ERRORS),
    };
    // For each program, `ps` asks for its number, its name, its time and its mark.
    for (tool, after, what) in [
        ("ps", 0, "the list of programs"),
        ("ps", 1, "the list of programs"),
        ("ps", 2, "the list of programs"),
        ("ps", 3, "the list of programs"),
        ("ps", 4, "the list of programs"),
        ("free", 0, "the RAM"),
    ] {
        world.root.server().refuse_after(after, Error::NotAllowed);
        let ran = world.run_with_streams(&[tool], streams());
        let message = format!("{tool}: {what}: not allowed\n");
        assert_eq!(ran, self::ran(1, "", &message));
    }
}

#[test]
fn date_prints_the_time_of_the_clock() {
    let world = World::new();
    assert_eq!(TIME, 1_782_604_800);
    assert_eq!(
        world.run("date"),
        ran(0, "Sun Jun 28 00:01:01 UTC 2026\n", "")
    );
    world.set_zone(330);
    let text = "Sun Jun 28 05:31:01 +05:30 2026\n";
    assert_eq!(world.run("date"), ran(0, text, ""));
    world.set_zone(-60);
    let text = "Sat Jun 27 23:01:01 -01:00 2026\n";
    assert_eq!(world.run("date"), ran(0, text, ""));
    world.end(4);
    world.fails("date", "date: the clock: not found");
    world.fails("sleep 1", "sleep: the clock: not found");
}

#[test]
fn sleep_waits_for_all_numbers_together() {
    let world = World::new();
    for line in [
        "sleep 1",
        "sleep 0.5",
        "sleep .0001",
        "sleep 0",
        "sleep 1 0.25 2",
        "sleep -- 3",
    ] {
        world.quietly(line);
    }
    assert_eq!(world.pauses(), [1_000, 500, 1, 3_250, 3_000]);
    // 50 days are more than one request can say.
    world.quietly("sleep 4320000");
    assert_eq!(
        world.pauses()[5..],
        [
            u32::MAX,
            4_320_000_000_u64.wrapping_sub(u64::from(u32::MAX)) as u32
        ]
    );
}

#[test]
fn sleep_waits_only_if_all_numbers_are_right() {
    let world = World::new();
    for (line, message) in [
        ("sleep", "it needs a number of seconds"),
        ("sleep x", "x: no number of seconds"),
        ("sleep 1 2s", "2s: no number of seconds"),
        ("sleep ''", ": no number of seconds"),
        ("sleep -1", "-1: there is no such option"),
        ("sleep 1 -x", "-x: there is no such option"),
    ] {
        world.fails(line, &format!("sleep: {message}"));
    }
    assert!(world.pauses().is_empty());
    world.refuse_time(Error::LimitReached);
    world.fails(
        "sleep 1",
        "sleep: the clock: too many programs or files are in use",
    );
}

#[test]
fn clear_moves_the_cursor_and_forgets_all_lines() {
    let world = World::new();
    assert_eq!(world.run("clear"), ran(0, "\x1b[H\x1b[2J\x1b[3J", ""));
}

#[test]
fn reboot_asks_the_power_server() {
    let world = World::new();
    // On paper, the computer goes on.
    world.fails(
        "reboot",
        "reboot: this computer cannot be restarted by a program",
    );
    assert_eq!(world.restarts(), 1);
}

#[test]
fn shutdown_says_what_to_do_if_the_computer_stays_on() {
    let world = World::new();
    world.fails(
        "shutdown",
        "shutdown: this computer does not switch off by itself. Hold the power button.",
    );
    assert_eq!((world.switched_off(), world.restarts()), (1, 0));
    for (error, reason) in [
        (Error::NotAllowed, "not allowed"),
        (Error::LimitReached, "too many programs or files are in use"),
        (
            Error::UnknownOperation,
            "the server does not know this request",
        ),
    ] {
        world.answer_switch_off(Some(error));
        let message = format!("shutdown: the power server: {reason}. Hold the power button.");
        world.fails("shutdown", &message);
    }
    assert_eq!(world.switched_off(), 4);
    // The root program says `NotFound` too, but that means something else.
    world.end(5);
    world.fails(
        "shutdown",
        "shutdown: the power server: not found. Hold the power button.",
    );
}

#[test]
fn a_tool_without_arguments_does_nothing_if_there_is_one() {
    let world = World::new();
    for tool in [
        "ps", "free", "date", "clear", "reboot", "shutdown", "crash", "spin",
    ] {
        world.fails(
            &format!("{tool} x"),
            &format!("{tool}: x: this tool has no arguments"),
        );
        world.fails(
            &format!("{tool} -x"),
            &format!("{tool}: -x: there is no such option"),
        );
        world.fails(
            &format!("{tool} --help"),
            &format!("{tool}: --help: there is no such option"),
        );
        world.fails(
            &format!("{tool} -- -x"),
            &format!("{tool}: -x: this tool has no arguments"),
        );
    }
    assert_eq!((world.restarts(), world.switched_off()), (0, 0));
}

/// The memory on paper stays readable after it was given back. So this shows only that the
/// tool gets that far.
#[test]
fn crash_reads_memory_that_it_has_given_back() {
    let world = World::new();
    world.fails("crash", "crash: it could read memory that it does not have");
    let requests = world.root.server().requests().len();
    assert!(requests > 0);
}
