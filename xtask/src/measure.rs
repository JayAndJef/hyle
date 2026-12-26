//! Measures how long system calls take, and which programs use the processor.
//!
//! No gate runs this. Nothing here is too slow: the numbers are for people, who compare them
//! before and after a change. Both need hardware virtualisation, because without it QEMU
//! translates every instruction, and the times would be those of QEMU.

use std::collections::BTreeMap;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;
use crate::disk;
use crate::qemu::{self, Build, Image, Iommu, Slot};
use crate::run::work_dir;
use crate::samples::{self, Marks, Owner, Sample};
use crate::system::{Person, is_waiting, virtio};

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
