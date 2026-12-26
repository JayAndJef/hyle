//! Random files.

use proptest::prelude::*;
use settings::{Colours, Font, Layout, MAX_PROMPT};

use super::*;

/// One setting of a file: its name and its value.
type Setting = (String, String);

/// Returns a value in quotes, or without them if it means the same.
fn quoted(value: &str, always: bool) -> String {
    let is_plain = value.trim_matches(' ') == value && !value.starts_with('"');
    if always || !is_plain {
        format!("\"{value}\"")
    } else {
        value.into()
    }
}

/// A prompt. A 10 would end its line, and a 13 could be taken for a part of that end.
fn prompt() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("{folder}$ ".to_owned()),
        "[ -~]{0,40}",
        "[^\n\r]{0,30}",
        "[ \"#=]{0,5}",
    ]
    .prop_filter("too long", |text| text.len() <= MAX_PROMPT)
}

prop_compose! {
    /// Settings of the user, and their lines.
    fn user_file()(
        layout in prop::sample::select(&Layout::ALL[..]),
        font in prop::sample::select(&Font::ALL[..]),
        colours in prop::sample::select(&Colours::ALL[..]),
        time_zone in -720_i16..=840,
        prompt in prompt(),
        always in any::<bool>(),
    ) -> ((Layout, Font, Colours, i16, String), Vec<Setting>) {
        let sign = if time_zone < 0 { '-' } else { '+' };
        let (hours, minutes) = (time_zone.abs() / 60, time_zone.abs() % 60);
        let settings = vec![
            ("keyboard".to_owned(), quoted(layout.name(), always)),
            ("font".to_owned(), quoted(font.name(), always)),
            ("colours".to_owned(), quoted(colours.name(), always)),
            ("time-zone".to_owned(), format!("{sign}{hours:02}:{minutes:02}")),
            ("prompt".to_owned(), quoted(&prompt, always)),
        ];
        ((layout, font, colours, time_zone, prompt), settings)
    }
}

/// How a number is written.
fn number(number: u64, is_hexadecimal: bool) -> String {
    if is_hexadecimal {
        format!("{number:#x}")
    } else {
        number.to_string()
    }
}

/// An amount of memory, and how it is written. With 18 programs, all shares together are at
/// most 72/75.
fn memory() -> impl Strategy<Value = (Memory, String)> {
    let pages = (1..=u64::MAX, any::<bool>())
        .prop_map(|(pages, hexadecimal)| (Memory::Pages(pages), number(pages, hexadecimal)));
    let share = (1_u64..=4, 75_u64..=1_000, any::<[bool; 2]>()).prop_map(|(parts, whole, how)| {
        let text = format!("{}/{}", number(parts, how[0]), number(whole, how[1]));
        (Memory::Share(Share::new(parts, whole).unwrap()), text)
    });
    prop_oneof![pages, share]
}

prop_compose! {
    /// What one program may use, and how that is written.
    fn resources()(
        (memory, memory_text) in memory(),
        first in 0_u64..=0xffff,
        last in 0_u64..=0xffff,
        interrupts in prop::collection::btree_set(0_u64..=176, 1..=4),
        range in (0_u64..=169, 0_u64..=8),
        hexadecimal in any::<bool>(),
    ) -> (Memory, Ports, [Interrupts; 2], [String; 4]) {
        let (first, last) = (first.min(last), first.max(last));
        let written = |one| number(one, hexadecimal);
        let numbers: Vec<_> = interrupts.iter().map(|one| written(*one)).collect();
        let ports_text = format!("{}-{}", written(first), written(last));
        let ports = Ports::new(first, last).unwrap();
        let (range, range_text) = match range {
            (_, 0) => (Interrupts::EMPTY_RANGE, "none".to_owned()),
            (first, count) => {
                let last = first + count - 1;
                let text = format!("{}-{}", written(first), written(last));
                (Interrupts::range(first, last).unwrap(), text)
            }
        };
        let texts = [memory_text, ports_text, numbers.join(" "), range_text];
        (memory, ports, [Interrupts::new(interrupts).unwrap(), range], texts)
    }
}

/// Priorities for the whole table that keep the order, by moving all of them.
fn priorities() -> impl Strategy<Value = [u64; 12]> {
    // The built-in ones are from 40 to 58, and the shell needs at least 21.
    (0_u64..=19, 0_u64..=3)
        .prop_map(|(down, up)| table().map(|program| (program.priority - down + up).min(61)))
}

prop_compose! {
    /// Settings for all programs, and their lines.
    fn system_file()(
        resources in prop::collection::vec(resources(), 12),
        priorities in priorities(),
        // With 18 programs, that is at most 918. `usb` needs 8.
        times in prop::collection::vec(8_u64..=51, 12),
    ) -> ([Program<'static>; 12], Vec<Setting>) {
        let mut programs = table();
        let mut settings = Vec::new();
        for (((program, resources), priority), time) in
            programs.iter_mut().zip(resources).zip(priorities).zip(times)
        {
            program.time = Some(time);
            let (memory, ports, [list, range], [a, b, list_text, range_text]) = resources;
            let (interrupts, c) = if program.name == "usb" {
                (range, range_text)
            } else {
                (list, list_text)
            };
            program.priority = priority;
            program.memory = memory;
            program.ports = Some(ports);
            program.interrupts = interrupts;
            for (setting, value) in [
                ("priority", priority.to_string()),
                ("memory", a),
                ("time", time.to_string()),
                ("ports", b),
                ("interrupts", c),
            ] {
                settings.push((format!("{}.{setting}", program.name), value));
            }
        }
        (programs, settings)
    }
}

/// Lines that change nothing.
fn filler() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("   ".into()),
        " {0,3}#[^\n\r]{0,30}"
    ]
}

/// Writes settings in any order, with filler between them and spaces around everything.
fn written(settings: Vec<Setting>) -> impl Strategy<Value = Vec<String>> {
    let count = settings.len();
    let settings = Just(settings).prop_shuffle();
    let fillers = prop::collection::vec(prop::collection::vec(filler(), 0..3), count);
    let spaces = prop::collection::vec([0_usize..3, 0..3, 0..3, 0..3], count);
    (settings, fillers, spaces).prop_map(|(settings, fillers, spaces)| {
        let mut lines = Vec::new();
        for (((name, value), filler), spaces) in settings.into_iter().zip(fillers).zip(spaces) {
            lines.extend(filler);
            let [a, b, c, d] = spaces.map(|count| " ".repeat(count));
            lines.push(format!("{a}{name}{b}={c}{value}{d}"));
        }
        lines
    })
}

/// A line that is wrong in both files.
fn broken() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z]{1,9}",
        "[A-Z ]{1,9} = de",
        "= [a-z]{0,9}",
        "x[a-z./-]{0,9} = [ -~]{0,20}",
        "(keyboard|font|colours|time-zone) = [?-]{0,5}",
        "prompt = a{101,200}",
        "(files|shell)\\.(priority|memory|time|ports|interrupts) = [a-z/-]{0,9}",
        // Without an `n`, because `none` is right.
        "usb\\.(priority|memory|time|ports|interrupts) = [a-m/-]{0,9}",
        "(files|shell|log)\\.priority = (0|62|999)",
        "(files|shell|log)\\.time = (0|1001)",
        "keyboard = a{1014,1100}",
        "#a{1024,1100}",
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 5_000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn any_bytes_are_survived(file in prop::collection::vec(any::<u8>(), 0..2_000)) {
        read_user(&file);
        read_system(&file);
    }

    /// With more of what a file can have than random bytes.
    #[test]
    fn any_text_is_survived(
        parts in prop::collection::vec(
            prop_oneof![
                "[ \n\r\"=#./0-9x+:-]{0,6}",
                "\\PC{0,3}",
                prop::sample::select(&[
                    "keyboard", "font", "colours", "time-zone", "prompt", "files", "shell",
                    "log", "screen", "usb", "none", "-", ".priority", ".memory", ".time", ".ports", ".interrupts", " = ",
                    "\n", "0x", "18446744073709551615", "/18446744073709551557", "+14:00",
                ][..]).prop_map(String::from),
            ],
            0..200,
        ),
    ) {
        let file = parts.concat();
        let (user, _) = read_user(file.as_bytes());
        prop_assert!(user.prompt.len() <= MAX_PROMPT);
        prop_assert!((-720..=840).contains(&user.time_zone));
        let (programs, _) = read_system(file.as_bytes());
        check_rules(&programs)?;
    }

    #[test]
    fn a_file_of_the_user_reads_back_the_same(
        ((layout, font, colours, time_zone, prompt), lines) in user_file()
            .prop_flat_map(|(user, settings)| (Just(user), written(settings))),
        end in prop::sample::select(&["\n", "\r\n"][..]),
    ) {
        let file = lines.join(end);
        let expected = User { layout, font, colours, time_zone, prompt: &prompt };
        prop_assert_eq!(read_user(file.as_bytes()), (expected, vec![]));
    }

    #[test]
    fn a_file_of_the_system_reads_back_the_same(
        (programs, lines) in system_file()
            .prop_flat_map(|(programs, settings)| (Just(programs), written(settings))),
        end in prop::sample::select(&["\n", "\r\n"][..]),
    ) {
        let file = lines.join(end);
        prop_assert_eq!(read_system(file.as_bytes()), (programs, vec![]));
    }

    /// A broken line is reported with its number, and all others mean the same as without it.
    #[test]
    fn a_broken_line_changes_no_other(
        user in user_file().prop_flat_map(|(_, settings)| written(settings)),
        system in system_file().prop_flat_map(|(_, settings)| written(settings)),
        broken in broken(),
        place in any::<prop::sample::Index>(),
    ) {
        let with = |lines: &[String]| {
            let mut lines = lines.to_vec();
            let place = place.index(lines.len() + 1);
            lines.insert(place, broken.clone());
            (lines.join("\n"), u32::try_from(place + 1).unwrap())
        };
        let right = user.join("\n");
        let (file, line) = with(&user);
        let (found, mistakes) = read_user(file.as_bytes());
        prop_assert_eq!(found, read_user(right.as_bytes()).0);
        let lines: Vec<_> = mistakes.iter().map(|(line, _)| *line).collect();
        prop_assert_eq!(lines, [line]);

        let right = system.join("\n");
        let (file, line) = with(&system);
        let (found, mistakes) = read_system(file.as_bytes());
        prop_assert_eq!(found, read_system(right.as_bytes()).0);
        let lines: Vec<_> = mistakes.iter().map(|(line, _)| *line).collect();
        prop_assert_eq!(lines, [line]);
    }

    /// Whatever priorities, shares and amounts of time a file has, what comes out keeps the rules. What does not
    /// count is reported, and all the rest counts.
    #[test]
    fn the_result_always_keeps_the_rules(
        priorities in prop::collection::btree_map(0..12_usize, 1_u64..=61, 0..6),
        shares in prop::collection::btree_map(0..12_usize, (1_u64..=4, 4_u64..=60), 0..6),
        times in prop::collection::btree_map(0..12_usize, 8_u64..=150, 0..6),
    ) {
        let mut lines = Vec::new();
        for (index, priority) in &priorities {
            lines.push(format!("{}.priority = {priority}", NAMES[*index]));
        }
        for (index, (parts, whole)) in &shares {
            lines.push(format!("{}.memory = {parts}/{whole}", NAMES[*index]));
        }
        for (index, time) in &times {
            lines.push(format!("{}.time = {time}", NAMES[*index]));
        }
        let (programs, mistakes) = read_system(lines.join("\n").as_bytes());
        check_rules(&programs)?;
        let mut line = 0;
        let mut dropped = || {
            line += 1;
            mistakes.iter().any(|(number, _)| *number == line)
        };
        for (index, priority) in priorities {
            let built_in = table()[index].priority;
            let expected = if dropped() { built_in } else { priority };
            prop_assert_eq!(programs[index].priority, expected);
        }
        let mut dropped_shares = Vec::new();
        for (index, (parts, whole)) in shares {
            let share = Memory::Share(Share::new(parts, whole).unwrap());
            dropped_shares.push(dropped());
            let is_dropped = dropped_shares.ends_with(&[true]);
            let expected = if is_dropped { table()[index].memory } else { share };
            prop_assert_eq!(programs[index].memory, expected);
        }
        // All of them, or none.
        dropped_shares.dedup();
        prop_assert!(dropped_shares.len() <= 1);
        let mut dropped_times = Vec::new();
        for (index, time) in times {
            dropped_times.push(dropped());
            let is_dropped = dropped_times.ends_with(&[true]);
            let expected = if is_dropped { table()[index].time } else { Some(time) };
            prop_assert_eq!(programs[index].time, expected);
        }
        dropped_times.dedup();
        prop_assert!(dropped_times.len() <= 1);
    }
}

/// Checks the three rules across several settings in another way than the crate does.
fn check_rules(programs: &[Program<'_>]) -> Result<(), TestCaseError> {
    let mut sum = 0.0;
    let mut time = 0;
    for client in programs {
        prop_assert!((client.lowest_priority..=61).contains(&client.priority));
        for server in programs {
            if client.uses.contains(&server.name) {
                prop_assert!(client.priority < server.priority);
            }
        }
        for _ in 0..client.count {
            time += client.time.unwrap_or(0);
        }
        if let Memory::Share(share) = client.memory {
            sum += share.of(1 << 40) as f64 / (1_u64 << 40) as f64 * f64::from(client.count);
        }
    }
    prop_assert!(sum <= 1.0 + 1e-9, "{}", sum);
    prop_assert!(time <= MAX_TIME, "{}", time);
    Ok(())
}
