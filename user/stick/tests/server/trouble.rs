//! Sticks that misbehave at any order.

use protocol::Error;
use protocol::files::{DISK_FAILED, EntryKind};
use stick::Release;

use super::image::{self, FAT12};
use super::paper::{Misstep, Part, Stick, Wrong};
use super::table::{
    Ended, Table, list, listed, look_up, make, make_folder, read, remove, rename, values,
};

/// The content of a file that nobody touches.
const OLD: [u8; 3_000] = [0xa5; 3_000];

/// A stick that has the file `old` already.
fn with_old() -> Stick {
    let mut table = Table::new(image::plain(FAT12));
    table.job(make("old")).write("old", None, &OLD).quiet();
    assert!(table.run().iter().all(Result::is_ok));
    table.used.pop().unwrap().plugged_in_again()
}

/// Adds some jobs of all kinds.
fn add_jobs(table: &mut Table) {
    table
        .job(make_folder("d"))
        .job(make("d/a file with a long name"));
    table.write("d/a file with a long name", None, &[7; 9_000]);
    table.job(read("d/a file with a long name", 100, 5_000));
    table.job(rename("d/a file with a long name", "b"));
    table.job(remove("d", EntryKind::Folder)).job(list(""));
    table.quiet();
    table.job(look_up("b"));
}

/// Carries out these jobs on a stick that `change` has changed. The error of a job does not
/// matter, but there must be no other than that the stick has failed, or what follows from that.
fn run(stick: &Stick, change: impl FnOnce(&mut Stick)) -> (Table, Vec<Ended>) {
    let mut stick = Stick::new(stick.bytes.clone(), 512, stick.writable.clone());
    change(&mut stick);
    let mut table = Table::new(stick);
    add_jobs(&mut table);
    let results = table.run();
    (table, results)
}

/// Checks that the file which nobody touches is still there.
fn assert_old(mut table: Table) {
    table.steps.clear();
    table.log.clear();
    table.again().job(read("old", 0, 9_999));
    let result = table.run_one();
    assert!(result.unwrap().1 == OLD, "{:?}", table.log);
}

const MISSTEPS: [Misstep; 15] = [
    Misstep::Refuses,
    Misstep::Line,
    Misstep::TooLong,
    Misstep::Short(0),
    Misstep::Short(5),
    Misstep::Short(512),
    Misstep::ShortSecretly(0),
    Misstep::ShortSecretly(20),
    Misstep::Status(Wrong::Signature),
    Misstep::Status(Wrong::Number),
    Misstep::Status(Wrong::Length(0)),
    Misstep::Status(Wrong::Length(12)),
    Misstep::Status(Wrong::Code(2)),
    Misstep::Status(Wrong::Code(3)),
    Misstep::Status(Wrong::Code(255)),
];

/// Returns whether nobody may notice this misstep, because the second attempt works.
fn is_repaired(misstep: Misstep, part: Part) -> bool {
    match misstep {
        Misstep::Line | Misstep::TooLong => true,
        Misstep::Status(_) => true,
        // Refused data means that the command has failed.
        _ => matches!(part, Part::Command | Part::Status),
    }
}

#[test]
fn one_misstep_at_any_order_does_no_harm() {
    let stick = with_old();
    let (right, results) = run(&stick, |_| {});
    assert!(results.iter().all(Result::is_ok));
    let parts = &right.used[0].parts;
    assert!(parts.len() > 100);
    // This stick says once that it has been reset, so the first command is repeated.
    for (order, part) in parts.iter().enumerate() {
        for misstep in MISSTEPS {
            let case = format!("{misstep:?} at order {order}, {part:?}");
            let (table, found) = run(&stick, |stick| {
                stick.missteps.insert(order, misstep);
            });
            if misstep == Misstep::TooLong && order < 10 {
                // The time for getting ready is over after that.
                assert!(table.log[0].ends_with("it does not get ready") || *right.log == table.log);
                continue;
            }
            if is_repaired(misstep, *part) {
                assert_eq!(table.log, right.log, "{case}");
                for (found, right) in found.iter().zip(&results) {
                    assert_eq!(found, right, "{case}");
                }
                assert!(table.used[0].bytes == right.used[0].bytes, "{case}");
                continue;
            }
            // Only this command has failed. So the stick stays, if it could be used before.
            let is_open = table.log[0].starts_with("stick: /usb is a stick");
            assert!(is_open || table.log[0].contains("cannot use"), "{case}");
            if is_open {
                assert_eq!(table.log.last().unwrap(), "stick: /usb is gone", "{case}");
                let errors = found
                    .iter()
                    .filter(|result| values(result) == Err(DISK_FAILED));
                assert!(errors.count() <= 1, "{case}");
                assert!(found.last().is_some(), "{case}");
            }
            assert_old(table);
        }
    }
}

#[test]
fn a_stick_can_be_pulled_out_at_any_order() {
    let stick = with_old();
    let (right, results) = run(&stick, |_| {});
    for order in 0..right.used[0].orders {
        let (mut table, found) = run(&stick, |stick| stick.gone_at = Some(order));
        // What had an answer is there, and one job at most was in progress.
        for (number, (found, right)) in found.iter().zip(&results).enumerate() {
            if values(found) == Err(DISK_FAILED) {
                break;
            }
            assert_eq!(found, right, "order {order}, job {number}");
        }
        let done = found.iter().filter(|result| result.is_ok()).count();
        assert!(found.len() <= done + 1);
        let expected = if table.opened.is_empty() { 0 } else { 2 };
        assert_eq!(table.log.len(), expected, "{:?}", table.log);

        table.steps.clear();
        table.again().job(list("")).job(read("b", 0, 9_999));
        let after = table.run();
        // The mark was set, so this is one line more.
        assert!(table.log[expected].contains("/usb is a stick"));
        if (1..5).contains(&done) {
            assert!(listed(&after[0]).contains(&"d/".into()), "order {order}");
        }
        if done >= 5 {
            assert_eq!(
                after[1].as_ref().unwrap().1,
                vec![7; 9_000],
                "order {order}"
            );
        }
        assert_old(table);
    }
}

/// Returns the first order of this part that belongs to the first job that writes.
fn order_of(stick: &Stick, part: Part) -> usize {
    let (table, _) = run(stick, |_| {});
    let parts = &table.used[0].parts;
    let first = parts
        .iter()
        .position(|part| *part == Part::DataOut)
        .unwrap()
        - 1;
    let mut parts = parts.iter().enumerate().skip(first);
    parts.find(|(_, own)| **own == part).unwrap().0
}

#[test]
fn the_second_failure_ends_everything() {
    let stick = with_old();
    let command = order_of(&stick, Part::Command);
    let data = order_of(&stick, Part::DataOut);
    let status = order_of(&stick, Part::Status);
    for (first, misstep, distance, reason) in [
        // The reset lies between the two attempts.
        (
            command,
            Misstep::Refuses,
            2,
            "it refuses to talk about commands",
        ),
        (command, Misstep::Line, 2, "there are errors on the line"),
        (command, Misstep::TooLong, 2, "it does not answer"),
        (command, Misstep::Short(9), 2, "it has lost step"),
        (data, Misstep::Line, 3, "there are errors on the line"),
        (status, Misstep::TooLong, 4, "it does not answer"),
        (
            status,
            Misstep::Status(Wrong::Length(5)),
            4,
            "it answers in a wrong form",
        ),
        (
            status,
            Misstep::Status(Wrong::Signature),
            4,
            "it answers in a wrong form",
        ),
        (
            status,
            Misstep::Status(Wrong::Number),
            4,
            "it answers in a wrong form",
        ),
        (
            status,
            Misstep::Status(Wrong::Code(3)),
            4,
            "it has lost step",
        ),
        (
            status,
            Misstep::Status(Wrong::Code(2)),
            4,
            "it has lost step",
        ),
        // It is only the reset that fails.
        (command + 1, Misstep::Refuses, 0, "it cannot be reset"),
        (command + 1, Misstep::Line, 0, "it cannot be reset"),
        (command + 1, Misstep::TooLong, 0, "it cannot be reset"),
    ] {
        let (table, results) = run(&stick, |stick| {
            if distance == 0 {
                stick.missteps.insert(first - 1, Misstep::Line);
            }
            stick.missteps.insert(first, misstep);
            stick.missteps.insert(first + distance, misstep);
        });
        assert_eq!(results.len(), 1);
        assert_eq!(values(&results[0]), Err(DISK_FAILED));
        let last = table.log.last().unwrap();
        assert_eq!(
            *last,
            format!("WARN stick: given up: {reason}"),
            "{misstep:?}"
        );
        assert_eq!(table.released, [Release::Forget]);
        assert_eq!(table.used[0].resets, 1);
        assert_old(table);
    }
}

#[test]
fn missing_bytes_mean_that_nothing_is_certain() {
    let stick = with_old();
    let (right, _) = run(&stick, |_| {});
    let parts = &right.used[0].parts;
    let mut unnoticed = 0;
    for order in (0..parts.len()).filter(|order| parts[*order] == Part::Status) {
        let (table, found) = run(&stick, |stick| {
            stick
                .missteps
                .insert(order, Misstep::Status(Wrong::Missing(5)));
        });
        let failed = found
            .iter()
            .filter(|result| values(result) == Err(DISK_FAILED));
        let failed = failed.count();
        assert!(failed <= 1, "order {order}");
        unnoticed += usize::from(parts[order - 1] == Part::DataOut && failed == 0);
        assert_eq!(table.used[0].resets, 0);
        assert_old(table);
    }
    // One write belongs to no job: the mark for "clean".
    assert_eq!(unnoticed, 1);
}

#[test]
fn a_status_can_be_refused_twice() {
    let stick = with_old();
    let status = order_of(&stick, Part::Status);
    let (table, results) = run(&stick, |stick| {
        stick.missteps.insert(status, Misstep::Refuses);
        stick.missteps.insert(status + 2, Misstep::Refuses);
    });
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(table.used[0].resets, 1);
}

#[test]
fn one_job_has_ninety_seconds() {
    let stick = with_old();
    let (right, _) = run(&stick, |_| {});
    let parts = &right.used[0].parts;
    let first = order_of(&stick, Part::Command);
    // Each second attempt works. But every command takes 30 seconds first.
    let (table, results) = run(&stick, |stick| {
        for order in (first..parts.len()).step_by(5) {
            stick.missteps.insert(order, Misstep::TooLong);
        }
    });
    assert_eq!(values(&results[0]), Err(DISK_FAILED));
    let last = table.log.last().unwrap();
    assert_eq!(last, "WARN stick: given up: a request has taken too long");
    assert!((90_000..125_000).contains(&table.now), "{}", table.now);
}

#[test]
fn reasons_have_their_consequences() {
    let stick = with_old();
    let (right, results) = run(&stick, |_| {});
    let commands = right.used[0].commands.len();
    for number in 8..commands {
        for (key, code) in [
            (6, 0x29),
            (2, 0x04),
            (3, 0x11),
            (4, 0x44),
            (7, 0x27),
            (5, 0x24),
        ] {
            for fails_quietly in [false, true] {
                let mut stick = Stick::new(stick.bytes.clone(), 512, stick.writable.clone());
                stick.fails_quietly = fails_quietly;
                stick.reasons_at.insert(number, (key, code));
                let mut table = Table::new(stick);
                add_jobs(&mut table);
                let found = table.run();
                let case = format!("{key}, {code:#x} at command {number}");
                assert_eq!(table.log.last().unwrap(), "stick: /usb is gone", "{case}");
                let has_failed = found.iter().any(Result::is_err);
                match key {
                    6 | 2 => {
                        assert!(!has_failed, "{case}");
                        assert_eq!(found, results, "{case}");
                    }
                    7 if table.opened == [false] => {
                        // Everything that changes something fails from then on.
                        let last = found.iter().rfind(|result| result.is_err());
                        let error = last.map(|result| values(result).unwrap_err());
                        assert!(matches!(
                            error,
                            None | Some(Error::NotAllowed | Error::NotFound)
                        ));
                    }
                    _ => {
                        let is_failure = |result: &&Ended| values(result) == Err(DISK_FAILED);
                        assert!(found.iter().filter(is_failure).count() <= 1, "{case}");
                    }
                }
                assert_old(table);
            }
        }
    }
}

#[test]
fn a_stick_that_only_says_it_was_reset_is_not_believed_for_ever() {
    let mut table = Table::new(with_old());
    table.job(list("")).change(|stick| {
        stick.reasons.extend([(None, 6, 0x29); 1_000]);
    });
    table.job(read("old", 0, 100));
    let results = table.run();
    assert_eq!(values(&results[1]), Err(DISK_FAILED));
    assert!(table.used[0].orders < 200);
}

#[test]
fn a_stick_that_is_busy_gets_five_seconds() {
    let mut table = Table::new(with_old());
    table.job(make("other")).write("other", None, &[1; 60_000]);
    assert!(table.run().iter().all(Result::is_ok));
    table.again();
    table.job(list("")).change(|stick| stick.not_ready = 40);
    table.job(read("old", 0, 3_000));
    table.change(|stick| stick.not_ready = 1_000);
    table.job(read("other", 30_000, 1_000));
    table.change(|stick| stick.not_ready = 0);
    table.job(read("other", 0, 60_000));
    let before = table.now;
    let results = table.run();
    assert!(results[1].is_ok());
    assert_eq!(values(&results[2]), Err(DISK_FAILED));
    assert!(results[3].is_ok());
    assert!(
        (9_000..11_500).contains(&(table.now - before)),
        "{}",
        table.now
    );
}

#[test]
fn a_bad_sector_only_harms_its_file() {
    let mut table = Table::new(image::plain(FAT12));
    table.job(make("a")).job(make("b"));
    table
        .write("a", None, &[1; 65_536])
        .write("b", None, &[2; 65_536]);
    assert!(table.run().iter().all(Result::is_ok));
    let ones = table.used[0]
        .bytes
        .chunks(512)
        .position(|sector| sector == [1; 512]);
    let bad = ones.unwrap() as u64 + 20;
    table.again().change(move |stick| {
        stick.bad.insert(bad);
    });
    for position in (0..65_536).step_by(512) {
        table.job(read("a", position, 512));
    }
    table.job(read("a", 0, 65_536)).job(read("b", 0, 65_536));
    table
        .write("a", Some(20 * 512), &[3; 512])
        .write("a", Some(0), &[3; 512]);
    let results = table.run();
    for (number, result) in results[..128].iter().enumerate() {
        assert_eq!(result.is_err(), number == 20, "{number}");
    }
    assert_eq!(values(&results[128]), Err(DISK_FAILED));
    assert!(results[129].is_ok());
    assert_eq!(values(&results[130]), Err(DISK_FAILED));
    assert!(results[131].is_ok());
}

#[test]
fn a_write_that_fails_leaves_the_library_in_step() {
    // After each failure, everything that is written must still fit together.
    let stick = with_old();
    let (right, _) = run(&stick, |_| {});
    let parts = right.used[0].parts.clone();
    let writes = parts
        .iter()
        .enumerate()
        .filter(|(_, part)| **part == Part::DataOut);
    for (order, _) in writes {
        let mut table = Table::new(Stick::new(stick.bytes.clone(), 512, stick.writable.clone()));
        table.sticks[0].missteps.insert(order, Misstep::Refuses);
        add_jobs(&mut table);
        for name in ["x", "y", "z"] {
            table
                .job(make(name))
                .write(name, None, name.repeat(2_000).as_bytes());
        }
        for name in ["x", "y", "z"] {
            table.job(read(name, 0, 9_999));
        }
        let results = table.run();
        for (name, result) in ["x", "y", "z"].iter().zip(&results[results.len() - 3..]) {
            assert_eq!(result.as_ref().unwrap().1, name.repeat(2_000).as_bytes());
        }
        assert_old(table);
    }
}

#[test]
fn junk_from_a_device_never_stops_the_server() {
    let stick = with_old();
    let mut opened = 0;
    for seed in 1..2_000 {
        let mut table = Table::new(Stick::new(stick.bytes.clone(), 512, 0..0));
        table.checks_storing = false;
        table.sticks[0].junk = Some(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed));
        add_jobs(&mut table);
        let _ = table.run();
        opened += table.opened.len();
        assert!(table.used[0].orders < 100_000);
    }
    assert!(opened > 0, "the junk never looks like a stick");
}
