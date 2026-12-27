//! Measures how long system calls take, which programs use the processor, and how long somebody at
//! the screen waits.
//!
//! No gate runs this. Nothing here is too slow: the numbers are for people, who compare them
//! before and after a change. All of them need hardware virtualisation, because without it QEMU
//! translates every instruction, and the times would be those of QEMU.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::thread::{self, ScopedJoinHandle};
use std::time::{Duration, Instant};

use crate::Result;
use crate::disk;
use crate::far_end::FarEnd;
use crate::qemu::{self, Build, Cable, Image, Iommu, Machine, Slot};
use crate::run::work_dir;
use crate::samples::{self, Marks, Owner, Sample};
use crate::system::{PROMPT, Person, is_waiting, read, virtio};

/// What the lines of the program `measure` start with.
const LINE: &str = "measure: ";

/// How long each activity is watched.
const WATCHED: Duration = Duration::from_secs(10);

/// How long an activity goes on before that.
const WARM_UP: Duration = Duration::from_millis(500);

/// The time between two looks at the screen. Each one keeps QEMU busy for a moment.
const PAUSE: Duration = Duration::from_millis(200);

/// How long the shell may take for a line or a key.
const REACTION: Duration = Duration::from_secs(15);

/// The time from one key to the next when somebody types: 20 keys in a second.
const KEY: Duration = Duration::from_millis(50);

/// The size of each file that the programs read. The disk has [`FILES`] of them.
const FILE_SIZE: usize = 1 << 20;

/// The names of these files.
const FILES: [&str; 8] = ["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8"];

/// What happens while the processor is watched.
enum Activity {
    /// Nothing.
    Rest,
    /// Somebody types.
    Typing,
    /// This line runs, and starts again when it has ended.
    Line(&'static str),
}

/// All activities, with a description.
const ACTIVITIES: [(&str, Activity); 7] = [
    ("nothing: the shells wait", Activity::Rest),
    ("somebody types 20 keys in a second", Activity::Typing),
    ("one program computes", Activity::Line("spin")),
    ("a program prints files", Activity::Line("cat t* t* t* t*")),
    (
        "a program reads files, and another one counts",
        Activity::Line("cat t* t* t* t* | wc"),
    ),
    (
        "a program copies files",
        Activity::Line("cp t1 x; cp t2 x; cp t3 x; cp t4 x"),
    ),
    (
        "the shell starts one program after another",
        Activity::Line("ls; ls; ls; ls; ls; ls; ls; ls"),
    ),
];

/// Fails if this computer cannot measure.
fn check_kvm() -> Result {
    if qemu::has_kvm() {
        Ok(())
    } else {
        Err("/dev/kvm cannot be used, and without it the times would be those of QEMU".to_owned())
    }
}

/// Measures how long system calls take, and prints a table.
///
/// # Errors
/// Fails if this computer has no hardware virtualisation, or if the program fails.
pub fn calls() -> Result {
    check_kvm()?;
    let printed = qemu::output_of("measure")?;
    for line in printed.lines().filter_map(|line| line.strip_prefix(LINE)) {
        println!("{}", line.trim_end());
    }
    Ok(())
}

/// Measures how much of the processor's time each program uses during some activities, and
/// prints a table for each.
///
/// # Errors
/// Fails if this computer has no hardware virtualisation, or if the system does not react.
pub fn programs(iommu: Iommu) -> Result {
    check_kvm()?;
    let path = work_dir()?.join("measure-disk.img");
    let text = b"This is a line with 64 bytes, as they are usual in a text file.\n";
    let text: Vec<u8> = text.iter().copied().cycle().take(FILE_SIZE).collect();
    disk::make(&path, disk::TEST_SIZE, &FILES.map(|name| (name, &text[..])))?;
    let socket = work_dir()?.join("samples.sock");
    let build = Build::Release;
    let disk = &[virtio(&path, Slot::FirstBus)];
    let mut person = Person::new(Image::System, build, Some(&socket), iommu, disk)?;
    let marks = Marks::new(&qemu::programs(build)?)?;
    person.wait_for_start()?;
    println!(
        "Shares of one processor in %. Terminals and shells are each counted together. The \
         column\n\"kernel\" is the part of the share in which the kernel worked for the program."
    );
    for (name, activity) in &ACTIVITIES {
        let samples = watch(&mut person, activity, || {
            samples::take(&socket, &marks, Instant::now() + WATCHED)
        })
        .map_err(|reason| format!("{name}: {reason}"))?;
        print!("{}", table(name, &samples));
    }
    Ok(())
}

/// How often each line of [`WAITS`] runs. The one in the middle counts.
const TIMES: usize = 5;

/// How often a key is pressed.
const KEYS: usize = 20;

/// If the screen stays the same for this long, the last picture is read.
const STILL: Duration = Duration::from_millis(100);

/// How many pictures are kept, each with a few MiB.
const PICTURES: usize = 64;

/// The longest wait that makes sense.
const LONGEST: Duration = Duration::from_secs(120);

/// The size of the large file.
const LARGE_FILE: usize = 10 << 20;

/// What somebody waits for, and the line for it.
const WAITS: [(&str, &str); 8] = [
    ("`echo` alone", ""),
    (
        "`ls`, 10 times",
        "ls; ls; ls; ls; ls; ls; ls; ls; ls; ls && ",
    ),
    ("`cat` prints 1 MiB", "cat t1 && "),
    ("`cp` of 10 MiB", "cp large copy && "),
    ("`cat` of 10 MiB to `wc`", "cat large | wc && "),
    (
        "`cp` of 10 files with 64 bytes",
        "cp s0 s1 s2 s3 s4 s5 s6 s7 s8 s9 d && ",
    ),
    (
        "`fetch` of 4 MiB into a file",
        "fetch -o page 10.0.2.2/large && ",
    ),
    ("`fetch` of 25 bytes", "fetch 10.0.2.2/hello && "),
];

/// Measures how long somebody at the screen waits: from power on to the prompt, from a key to its
/// character, and for some usual lines. Each time includes that between two pictures of the screen,
/// a few milliseconds. The one from power on is about 50 to 140 ms too long, because the screen is
/// looked at less often there, and reading a picture takes time too.
///
/// The last column says how often the disk had to store everything for certain, in the last of the
/// runs. That takes most of the time of a change.
///
/// # Errors
/// Fails if the system does not start, or a line takes far too long.
pub fn waiting(iommu: Iommu) -> Result {
    check_kvm()?;
    let folder = work_dir()?;
    let path = folder.join("measure-disk.img");
    let text = b"This is a line with 64 bytes, as they are usual in a text file.\n";
    let large: Vec<u8> = text.iter().copied().cycle().take(LARGE_FILE).collect();
    let small: Vec<String> = (0..10).map(|number| format!("s{number}")).collect();
    let mut files = vec![("large", &large[..]), ("t1", &large[..FILE_SIZE])];
    files.extend(small.iter().map(|name| (name.as_str(), &text[..])));
    disk::make(&path, disk::TEST_SIZE, &files)?;
    let disk = [virtio(&path, Slot::FirstBus)];
    let cable = Cable {
        far: &folder.join("cable-far.sock"),
        hyle: &folder.join("cable-hyle.sock"),
    };
    let _far = FarEnd::start(cable.far, cable.hyle)?;
    let devices = qemu::cable_arguments(Some(cable), iommu);
    let devices: Vec<_> = devices.iter().map(String::as_str).collect();
    let socket = folder.join("qemu.sock");
    let iso = qemu::build_iso(Image::System, Build::Release)?;

    let start = Instant::now();
    let machine = Machine::start_from_disc(&iso, &socket, iommu, &disk, &devices)?;
    let mut person = Person::sit_down(machine, iommu, &disk, &socket)?;
    person.wait_for_start()?;
    let mut waits = vec![("from power on to the prompt", vec![start.elapsed()], None)];
    // The network and the shells of the other terminals are still busy.
    thread::sleep(Duration::from_secs(3));
    person.type_line("mkdir d")?;
    person.control.press(&["ret"])?;

    let mut keys = Vec::new();
    for _ in 0..KEYS {
        empty_screen(&mut person)?;
        let start = Instant::now();
        person.control.tap("a")?;
        let is_there = |rows: &[String]| rows == [format!("{PROMPT} a")];
        keys.push(wait(&mut person, "a character", start, is_there)?);
        person.control.press(&["backspace"])?;
    }
    waits.push(("from a key to its character", keys, None));
    for (name, line) in WAITS {
        let mut times = Vec::new();
        let mut stored = 0;
        for _ in 0..TIMES {
            let before = flushes(&mut person)?;
            empty_screen(&mut person)?;
            person.type_line(&format!("{line}echo end"))?;
            let start = Instant::now();
            person.control.tap("ret")?;
            let is_done = |rows: &[String]| matches!(rows, [.., end, prompt] if end == "end" && prompt == PROMPT);
            times.push(wait(&mut person, name, start, is_done)?);
            // The first time can be another one, because it makes the files.
            stored = flushes(&mut person)?.saturating_sub(before);
        }
        waits.push((name, times, Some(stored)));
    }
    println!(
        "{:<34} {:>9} {:>9} {:>9} {:>9}",
        "in ms", "middle", "least", "most", "flushes"
    );
    for (name, mut times, stored) in waits {
        times.sort();
        let stored = stored.map_or("-".to_owned(), |stored| stored.to_string());
        let [middle, least, most] =
            [times.len() / 2, 0, times.len() - 1].map(|index| times[index].as_secs_f64() * 1_000.0);
        println!("{name:<34} {middle:>9.1} {least:>9.1} {most:>9.1} {stored:>9}");
    }
    Ok(())
}

/// Returns how often the disk has been told to store everything for certain.
fn flushes(person: &mut Person) -> Result<u64> {
    let answer = person.control.monitor("info blockstats")?;
    // One table for each disk, with a row such as "Flush:  6  4978705": how many, and how long.
    let mut counts = answer.split("Flush:").skip(1).peekable();
    let has_any = counts.peek().is_some();
    let counts = counts.map(|row| {
        row.split_whitespace()
            .next()
            .and_then(|n| n.parse::<u64>().ok())
    });
    let sum = counts.sum::<Option<u64>>();
    sum.filter(|_| has_any)
        .ok_or_else(|| format!("no number of flushes in {answer}"))
}

/// Clears the screen, and waits until only the prompt is there.
fn empty_screen(person: &mut Person) -> Result {
    person.control.press(&["ctrl", "l"])?;
    person
        .wait_for("an empty screen", REACTION, |rows| rows == [PROMPT])
        .map(drop)
}

/// Takes pictures of the screen as quickly as possible until one is right, and returns the time from
/// `start` to the first of these. Reading a picture takes much longer than taking one. So another
/// Thread does that, and only if the screen stays the same for a while.
fn wait(
    person: &mut Person,
    what: &str,
    start: Instant,
    is_right: impl Fn(&[String]) -> bool + Sync,
) -> Result<Duration> {
    let font = person.font();
    // In the middle of drawing, there can be half a character.
    let is_right = |picture: &[u8]| read(&font, picture).is_ok_and(|rows| is_right(&rows));
    let is_right = &is_right;
    let mut pictures: VecDeque<(Duration, Arc<Vec<u8>>)> = VecDeque::new();
    let found = thread::scope(|scope| {
        let mut is_read = false;
        // The time of the picture that somebody reads now, and the one who does.
        let mut reading: Option<(Duration, ScopedJoinHandle<'_, bool>)> = None;
        loop {
            let picture = person.glance()?;
            let time = start.elapsed();
            if time > LONGEST {
                let rows = person.look()?.join("\n");
                return Err(format!("{what} takes too long. The screen:\n{rows}"));
            }
            if pictures.back().is_none_or(|(_, last)| **last != picture) {
                pictures.push_back((time, Arc::new(picture)));
                is_read = false;
                if pictures.len() > PICTURES {
                    pictures.pop_front();
                }
            }
            if let Some((since, reader)) = reading.take_if(|(_, reader)| reader.is_finished())
                && reader.join().is_ok_and(|is_right| is_right)
            {
                return Ok(since);
            }
            if let Some((since, picture)) = pictures.back()
                && !is_read
                && reading.is_none()
                && time - *since >= STILL
            {
                is_read = true;
                let picture = Arc::clone(picture);
                reading = Some((*since, scope.spawn(move || is_right(&picture))));
            }
        }
    })?;
    // Perhaps it was already right before, and only something else has changed.
    let before = pictures.iter().rev().filter(|(time, _)| *time < found);
    let before = before.take_while(|(_, picture)| is_right(picture));
    Ok(before.last().map_or(found, |(time, _)| *time))
}

/// Keeps an activity going for as long as `measure` runs in a thread of its own, and returns what
/// that one returns.
fn watch<T: Send>(
    person: &mut Person,
    activity: &Activity,
    measure: impl FnOnce() -> Result<T> + Send,
) -> Result<T> {
    if let Activity::Line(line) = activity {
        person.type_line(line)?;
        person.control.press(&["ret"])?;
    }
    thread::sleep(WARM_UP);
    let measured = thread::scope(|scope| {
        let measuring = scope.spawn(measure);
        while !measuring.is_finished() {
            match activity {
                Activity::Rest => thread::sleep(PAUSE),
                Activity::Typing => {
                    let start = Instant::now();
                    person.control.press(&["a"])?;
                    thread::sleep(KEY.saturating_sub(start.elapsed()));
                }
                Activity::Line(line) => {
                    if is_waiting(&person.look()?) {
                        repeat(person, line)?;
                    }
                    thread::sleep(PAUSE);
                }
            }
        }
        let result = measuring.join();
        result.map_err(|_| "the measuring thread has panicked".to_owned())?
    })?;
    // Ends the line, whether it is running or was only typed.
    person.control.press(&["ctrl", "c"])?;
    person.wait_for("the prompt after Ctrl+C", REACTION, is_waiting)?;
    person.control.press(&["ctrl", "l"])?;
    person.wait_for("an empty screen", REACTION, |rows| {
        rows.len() == 1 && is_waiting(rows)
    })?;
    Ok(measured)
}

/// Runs the last line again.
fn repeat(person: &mut Person, line: &str) -> Result {
    person.control.press(&["up"])?;
    person.wait_for("the line before", REACTION, |rows| {
        rows.last().is_some_and(|row| row.ends_with(line))
    })?;
    person.control.press(&["ret"])
}

/// Describes who had the processor, with the largest share first.
fn table(name: &str, samples: &[Sample]) -> String {
    let mut owners: BTreeMap<Owner, (usize, usize)> = BTreeMap::new();
    for sample in samples {
        let (all, in_kernel) = owners.entry(sample.owner).or_default();
        *all += 1;
        *in_kernel += usize::from(sample.in_kernel);
    }
    let mut owners: Vec<_> = owners.into_iter().collect();
    owners.sort_by_key(|(owner, (all, _))| (std::cmp::Reverse(*all), *owner));
    let count = samples.len();
    // Nobody has more than some ten thousand samples, so nothing is lost.
    let share = |part: usize| part as f64 / count.max(1) as f64;
    let mut text = format!("\n{name} ({count} samples)\n");
    text += &format!("  {:<28} {:>6} {:>7} {:>7}\n", "", "share", "+-", "kernel");
    for (owner, (all, in_kernel)) in owners {
        let name = match owner {
            Owner::Program(name) => name,
            Owner::Asleep => "(nobody, it sleeps)",
            Owner::Unknown => "(not recognised)",
        };
        let part = share(all);
        // In 95 of 100 measurements, the real share is within two standard deviations.
        let error = 2.0 * (part * (1.0 - part) / count.max(1) as f64).sqrt();
        let [part, error, in_kernel] = [part, error, share(in_kernel)].map(|x| x * 100.0);
        text += &format!("  {name:<28} {part:>6.2} {error:>7.2} {in_kernel:>7.2}\n");
    }
    // Without a single hit in n samples, the share is below 3/n in 95 of 100 cases.
    let below = 300.0 / count.max(1) as f64;
    text + &format!("  {:<28} <{below:>5.2}\n", "every other program")
}

#[cfg(test)]
mod tests {
    use super::table;
    use crate::samples::{Owner, Sample};

    #[test]
    fn the_table_has_the_share_of_each_program() {
        let sample = |owner, in_kernel| Sample { owner, in_kernel };
        let mut samples = vec![sample(Owner::Asleep, true); 700];
        samples.extend([sample(Owner::Program("files"), true); 50]);
        samples.extend([sample(Owner::Program("files"), false); 150]);
        samples.extend([sample(Owner::Program("log"), false); 90]);
        samples.extend([sample(Owner::Unknown, true); 10]);
        let expected = "
test (1000 samples)
                                share      +-  kernel
  (nobody, it sleeps)           70.00    2.90   70.00
  files                         20.00    2.53    5.00
  log                            9.00    1.81    0.00
  (not recognised)               1.00    0.63    1.00
  every other program          < 0.30
";
        assert_eq!(table("test", &samples), expected);
    }

    #[test]
    fn a_table_without_samples_does_no_harm() {
        assert!(table("test", &[]).contains("0 samples"));
    }
}
