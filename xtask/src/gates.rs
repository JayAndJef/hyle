//! The quality gates and how they are run.

use std::collections::BTreeSet;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use crate::run::{KERNEL_TARGET, PROGRAM_PACKAGES, PROGRAM_TARGET, command, logged, read_log};
use crate::{Result, docs, laptop, prose, qemu, scripts, stops, system, trust, unix};

/// The nightly compiler Miri needs. The crates themselves build with stable Rust.
const MIRI_TOOLCHAIN: &str = "+nightly-2026-12-01";

/// Build jobs per gate. Several gates run at once, so each takes a few.
pub const JOBS: &str = "3";

/// When a gate runs. Gates of the same stage run at the same time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// In `cargo xtask check`.
    Quick,
    /// In `cargo xtask ci`, after the quick gates.
    Slow,
    /// In `cargo xtask ci`, after the slow gates and alone, because it uses every
    /// processor.
    Busy,
    /// In `cargo xtask ci`, last and alone, because a busy computer could make a
    /// boot exceed its time limit.
    Last,
}

/// A check that must pass before work is merged.
struct Gate {
    /// The name used on the command line and for log files.
    name: &'static str,
    /// When it runs.
    stage: Stage,
    /// Runs the check and returns a short summary.
    run: fn() -> Result<String>,
}

/// Uses the whole system through its keyboard and its screen, in both builds.
fn test_system() -> Result<String> {
    let builds = [qemu::Build::Debug, qemu::Build::Release];
    let results: Result<Vec<_>> = builds.into_iter().map(system::test).collect();
    results.map(|results| results.join("; "))
}

/// Every gate.
const GATES: [Gate; 22] = [
    Gate {
        name: "fmt",
        stage: Stage::Quick,
        run: || cargo("fmt", &["fmt", "--all", "--check"]),
    },
    Gate {
        name: "prose",
        stage: Stage::Quick,
        run: prose::check,
    },
    Gate {
        name: "trust",
        stage: Stage::Quick,
        run: trust::check,
    },
    Gate {
        name: "clippy",
        stage: Stage::Quick,
        run: clippy,
    },
    Gate {
        name: "clippy-kernel",
        stage: Stage::Quick,
        run: clippy_kernel,
    },
    Gate {
        name: "test",
        stage: Stage::Quick,
        run: test,
    },
    Gate {
        name: "miri",
        stage: Stage::Busy,
        run: miri,
    },
    Gate {
        name: "arm",
        stage: Stage::Quick,
        run: arm,
    },
    Gate {
        name: "docs",
        stage: Stage::Quick,
        run: docs::build,
    },
    Gate {
        name: "kani",
        stage: Stage::Slow,
        run: kani,
    },
    Gate {
        name: "qemu",
        stage: Stage::Last,
        run: qemu::boot_all,
    },
    Gate {
        name: "system",
        stage: Stage::Last,
        run: test_system,
    },
    Gate {
        name: "nvme",
        stage: Stage::Last,
        run: system::nvme::test,
    },
    Gate {
        name: "usb",
        stage: Stage::Last,
        run: system::usb::test,
    },
    Gate {
        name: "stick",
        stage: Stage::Last,
        run: system::stick::test,
    },
    Gate {
        name: "home-stick",
        stage: Stage::Last,
        run: system::home_stick::test,
    },
    Gate {
        name: "network",
        stage: Stage::Last,
        run: system::network::test,
    },
    Gate {
        name: "posix",
        stage: Stage::Last,
        run: unix::test,
    },
    Gate {
        name: "unix",
        stage: Stage::Last,
        run: scripts::test,
    },
    Gate {
        name: "laptop",
        stage: Stage::Last,
        run: laptop::test,
    },
    Gate {
        name: "stops",
        stage: Stage::Last,
        run: stops::test,
    },
    Gate {
        name: "sequences",
        stage: Stage::Slow,
        run: sequences,
    },
];

/// Runs the quick gates, then the others if `everything` is set.
///
/// # Errors
/// Fails if any gate fails. All of them run either way.
pub fn run_all(everything: bool) -> Result {
    let mut failed = run_stage(Stage::Quick);
    if everything {
        for stage in [Stage::Slow, Stage::Busy, Stage::Last] {
            failed.extend(run_stage(stage));
        }
    }
    if failed.is_empty() {
        println!("all gates passed");
        Ok(())
    } else {
        Err(format!("failed gates: {}", failed.join(", ")))
    }
}

/// Runs the gates of one stage at the same time and returns the names of those
/// that failed.
fn run_stage(stage: Stage) -> Vec<&'static str> {
    thread::scope(|scope| {
        let running: Vec<_> = GATES
            .iter()
            .filter(|gate| gate.stage == stage)
            .map(|gate| (gate.name, scope.spawn(|| report(gate))))
            .collect();
        running
            .into_iter()
            .filter_map(|(name, thread)| (!matches!(thread.join(), Ok(true))).then_some(name))
            .collect()
    })
}

/// Runs the gate called `name`.
///
/// # Errors
/// Fails if the gate fails or does not exist.
pub fn run_one(name: &str) -> Result {
    let Some(gate) = GATES.iter().find(|gate| gate.name == name) else {
        let names: Vec<_> = GATES.iter().map(|gate| gate.name).collect();
        return Err(format!("no gate `{name}`; there are: {}", names.join(", ")));
    };
    if report(gate) {
        Ok(())
    } else {
        Err(format!("failed gates: {name}"))
    }
}

/// Runs one gate, prints its line and returns whether it passed.
fn report(gate: &Gate) -> bool {
    let start = Instant::now();
    let result = (gate.run)();
    let passed = result.is_ok();
    let seconds = start.elapsed().as_secs_f32();
    match result {
        Ok(summary) => println!("ok    {:<13} {seconds:>5.1}s  {summary}", gate.name),
        Err(reason) => println!("ERROR {:<13} {seconds:>5.1}s  {reason}", gate.name),
    }
    passed
}

/// Runs cargo with a limited number of build jobs.
fn cargo(log: &str, args: &[&str]) -> Result<String> {
    logged(log, command("cargo", args).env("CARGO_BUILD_JOBS", JOBS))?;
    Ok(String::new())
}

fn clippy() -> Result<String> {
    let args = [
        "clippy",
        "--workspace",
        "--exclude",
        "kernel",
        "--exclude",
        "ktest",
        "--exclude",
        "system-test",
        "--all-targets",
    ];
    cargo("clippy", &[&args[..], &["--", "-D", "warnings"]].concat())
}

/// Checks the kernel as it is for real use, and as it is for tests, and then the
/// programs.
fn clippy_kernel() -> Result<String> {
    let args = ["clippy", "-p", "kernel", "--target", KERNEL_TARGET];
    let strict = ["--", "-D", "warnings"];
    cargo("clippy-kernel", &[&args[..], &strict].concat())?;
    let testing = ["--features", "testing"];
    cargo("clippy-kernel", &[&args[..], &testing, &strict].concat())?;
    let args = ["clippy", "-p", "ktest", "--target", PROGRAM_TARGET];
    cargo("clippy-ktest", &[&args[..], &strict].concat())?;
    let args = ["clippy", "--target", PROGRAM_TARGET];
    cargo(
        "clippy-init",
        &[&args[..], &PROGRAM_PACKAGES, &strict].concat(),
    )?;
    let root = ["-p", "root", "--features", "program"];
    cargo("clippy-root", &[&args[..], &root, &strict].concat())
}

fn test() -> Result<String> {
    cargo(
        "test",
        &[
            "test",
            "--workspace",
            "--exclude",
            "kernel",
            "--exclude",
            "ktest",
            "--exclude",
            "system-test",
        ],
    )?;
    let log = read_log("test")?;
    let passed = sum_before(&log, " passed");
    let ignored = sum_before(&log, " ignored");
    if passed == 0 {
        return Err("no test ran".to_owned());
    }
    Ok(format!("{passed} passed, {ignored} ignored"))
}

/// Runs the core's tests in a release build, with many more random sequences.
/// Release builds leave out checks that the other gates run with.
fn sequences() -> Result<String> {
    /// How many sequences each random test runs, in all processes together.
    const SEQUENCES: usize = 20_000;
    /// How many processes share them. Each starts with other random numbers.
    const PROCESSES: usize = 10;

    let base = ["test", "--release", "-p", "kcore"];
    let run = |log: &str, arguments: &[&str]| {
        let mut test = command("cargo", &[&base[..], arguments].concat());
        test.env("KCORE_CASES", (SEQUENCES / PROCESSES).to_string())
            .env("CARGO_BUILD_JOBS", JOBS);
        logged(log, &mut test)?;
        match sum_before(&read_log(log)?, " passed") {
            0 => Err(format!("no test ran, see {log}.log")),
            passed => Ok(passed),
        }
    };
    // Built once, so that the processes do not wait for each other.
    let mut build = command("cargo", &[&base[..], &["--no-run"]].concat());
    logged("sequences", build.env("CARGO_BUILD_JOBS", JOBS))?;
    let results: Vec<Result<u32>> = thread::scope(|scope| {
        let running: Vec<_> = (0..PROCESSES)
            .map(|number| {
                scope.spawn(move || match number {
                    // The first one runs all other tests too.
                    0 => run("sequences", &[]),
                    _ => run(
                        &format!("sequences-{number}"),
                        &["--test", "spec", "--", "sequences::"],
                    ),
                })
            })
            .collect();
        running
            .into_iter()
            .map(|process| process.join().unwrap_or(Err("a thread stopped".to_owned())))
            .collect()
    });
    let passed = results.into_iter().collect::<Result<Vec<_>>>()?[0];
    Ok(format!("{passed} passed, {SEQUENCES} random sequences"))
}

/// Adds up the numbers directly before `word` in a log.
fn sum_before(log: &str, word: &str) -> u32 {
    log.match_indices(word)
        .filter_map(|(at, _)| log[..at].rsplit(' ').next()?.parse::<u32>().ok())
        .sum()
}

/// How many processes run tests under Miri at once. Each uses one processor.
const MIRI_PROCESSES: usize = 12;

/// Into how many batches the tests are split. A process that has finished one
/// takes the next, so a few slow tests do not hold up the rest.
const MIRI_BATCHES: usize = 24;

/// By far the slowest test. It gets a batch of its own, which starts first.
const MIRI_SLOWEST: &str = "sequences::the_core_behaves_like_the_model";

/// Runs the core's tests in an interpreter that reports undefined behaviour,
/// including pointers made from plain numbers.
fn miri() -> Result<String> {
    // This also builds everything, so that the processes below do not wait for
    // each other.
    let targets = ["--lib", "--tests"];
    let list = [&targets[..], &["--", "--list", "--format=terse"]].concat();
    miri_tests("miri", &list)?;
    let log = read_log("miri")?;
    let listed: Vec<&str> = log
        .lines()
        .filter_map(|line| line.strip_suffix(": test"))
        .collect();
    // A name can exist in two crates. Each process runs it in both.
    let names: BTreeSet<&str> = listed.iter().copied().collect();

    // Slow tests are often next to each other in the list, so neighbours go into
    // different batches.
    let mut batches = vec![[&targets[..], &["--", "--exact"]].concat(); MIRI_BATCHES];
    let others = names.into_iter().filter(|name| *name != MIRI_SLOWEST);
    for (number, name) in others.enumerate() {
        batches[1 + number % (MIRI_BATCHES - 1)].push(name);
    }
    batches[0].push(MIRI_SLOWEST);
    batches.push(vec!["--doc"]);
    let next = AtomicUsize::new(0);
    // Runs batches until none is left. Returns how many tests passed and were
    // ignored, apart from the examples in the last batch.
    let work = || -> Result<(u32, u32)> {
        let (mut passed, mut ignored) = (0, 0);
        loop {
            let number = next.fetch_add(1, Ordering::Relaxed);
            let Some(batch) = batches.get(number) else {
                return Ok((passed, ignored));
            };
            let log = format!("miri-{number}");
            miri_tests(&log, batch)?;
            if number < MIRI_BATCHES {
                let log = read_log(&log)?;
                passed += sum_before(&log, " passed");
                ignored += sum_before(&log, " ignored");
            }
        }
    };
    let results: Vec<Result<(u32, u32)>> = thread::scope(|scope| {
        let running: Vec<_> = (0..MIRI_PROCESSES).map(|_| scope.spawn(work)).collect();
        running
            .into_iter()
            .map(|process| process.join().unwrap_or(Err("a thread stopped".to_owned())))
            .collect()
    });
    let results = results.into_iter().collect::<Result<Vec<_>>>()?;
    let passed: u32 = results.iter().map(|(passed, _)| passed).sum();
    let ignored: u32 = results.iter().map(|(_, ignored)| ignored).sum();
    if usize::try_from(passed + ignored) != Ok(listed.len()) {
        return Err(format!(
            "{} tests are listed, but {passed} passed and {ignored} were ignored",
            listed.len()
        ));
    }
    Ok(format!("{passed} passed, {ignored} ignored"))
}

/// Runs `cargo miri test` on `kcore` and `abi` with more arguments. The crates
/// `archive`, `elf`, `partitions` and `protocol` have nothing to find for Miri: they forbid unsafe
/// code and use no crate that contains any.
fn miri_tests(log: &str, arguments: &[&str]) -> Result {
    let start = [
        MIRI_TOOLCHAIN,
        "miri",
        "test",
        "-p",
        "kcore",
        "-p",
        "abi",
        "-p",
        "elf",
    ];
    let mut miri = command("cargo", &[&start[..], arguments].concat());
    miri.env("MIRIFLAGS", "-Zmiri-strict-provenance")
        .env("CARGO_BUILD_JOBS", JOBS);
    logged(log, &mut miri)
}

/// Checks that the portable crates also compile for ARM.
fn arm() -> Result<String> {
    let target = "aarch64-unknown-none";
    cargo(
        "arm",
        &[
            "check",
            "-p",
            "abi",
            "-p",
            "archive",
            "-p",
            "elf",
            "-p",
            "kcore",
            "-p",
            "partitions",
            "-p",
            "protocol",
            "-p",
            "settings",
            "--target",
            target,
        ],
    )
}

/// Runs the bounded proofs. Kani uses its own compiler, not the one that builds
/// the kernel.
fn kani() -> Result<String> {
    let jobs = proofs_at_once(&fs::read_to_string("/proc/meminfo").unwrap_or_default()).to_string();
    let arguments = [
        "kani",
        "-p",
        "kcore",
        "-p",
        "elf",
        "-j",
        &jobs,
        "--output-format",
        "terse",
    ];
    cargo("kani", &arguments)?;
    match sum_before(&read_log("kani")?, " successfully verified harnesses") {
        0 => Err("no proof ran".to_owned()),
        proofs => Ok(format!("{proofs} proofs")),
    }
}

/// Returns how many proofs may run at once: one for each 8 GiB of RAM, from 1 to 3.
/// The largest proof needs about 600 MB, which leaves room for larger ones. `memory` is
/// the text of `/proc/meminfo`. Where that does not exist, proofs run one at a time.
fn proofs_at_once(memory: &str) -> u64 {
    let total = memory
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:")?.strip_suffix("kB"))
        .and_then(|number| number.trim().parse::<u64>().ok())
        .unwrap_or(0);
    (total / (8 << 20)).clamp(1, 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_machines_run_one_proof_at_a_time() {
        let of = |gib: u64| proofs_at_once(&format!("MemTotal: {} kB\nMemFree: 1 kB\n", gib << 20));
        assert_eq!([7, 8, 15, 16, 29, 64].map(of), [1, 1, 1, 2, 3, 3]);
        assert_eq!(proofs_at_once(""), 1);
    }
}
