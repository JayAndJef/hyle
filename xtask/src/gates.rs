//! The quality gates and how they are run.

use std::thread;
use std::time::Instant;

use crate::run::{command, logged, read_log};
use crate::{Result, docs, prose, qemu, trust};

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

/// Every gate.
const GATES: [Gate; 13] = [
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
        stage: Stage::Quick,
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
        name: "sequences",
        stage: Stage::Slow,
        run: sequences,
    },
    Gate {
        name: "legacy",
        stage: Stage::Slow,
        run: legacy,
    },
];

/// Runs the quick gates, then the others if `everything` is set.
///
/// # Errors
/// Fails if any gate fails. All of them run either way.
pub fn run_all(everything: bool) -> Result {
    let mut failed = run_stage(Stage::Quick);
    if everything {
        failed.extend(run_stage(Stage::Slow));
        failed.extend(run_stage(Stage::Last));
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
        "--all-targets",
    ];
    cargo("clippy", &[&args[..], &["--", "-D", "warnings"]].concat())
}

fn clippy_kernel() -> Result<String> {
    let args = [
        "clippy",
        "-p",
        "kernel",
        "-p",
        "ktest",
        "--target",
        "x86_64-unknown-none",
    ];
    cargo(
        "clippy-kernel",
        &[&args[..], &["--", "-D", "warnings"]].concat(),
    )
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
    let cases = "20000";
    let mut test = command("cargo", &["test", "--release", "-p", "kcore"]);
    test.env("KCORE_CASES", cases).env("CARGO_BUILD_JOBS", JOBS);
    logged("sequences", &mut test)?;
    match sum_before(&read_log("sequences")?, " passed") {
        0 => Err("no test ran".to_owned()),
        passed => Ok(format!("{passed} passed, {cases} random sequences")),
    }
}

/// Adds up the numbers directly before `word` in a log.
fn sum_before(log: &str, word: &str) -> u32 {
    log.match_indices(word)
        .filter_map(|(at, _)| log[..at].rsplit(' ').next()?.parse::<u32>().ok())
        .sum()
}

/// The slowest groups of tests under Miri. Each gets a process of its own,
/// because Miri uses one processor.
const MIRI_GROUPS: [&str; 14] = [
    "invariants::",
    "ops::",
    "rules::attaching",
    "rules::copy",
    "rules::dying",
    "rules::flushing",
    "rules::mapping",
    "rules::moving",
    "rules::reset",
    "rules::retype",
    "rules::revoke",
    "rules::threads",
    "rules::turns",
    "sequences::",
];

/// Runs the core's tests in an interpreter that reports undefined behaviour,
/// including pointers made from plain numbers.
fn miri() -> Result<String> {
    // Builds everything first, so that the processes below do not wait for each
    // other.
    miri_tests("miri", &["--no-run"])?;
    let mut parts: Vec<Vec<&str>> = MIRI_GROUPS.map(|group| vec!["--", group]).into();
    // The last process runs every test that is in none of the groups.
    let mut others = vec!["--"];
    others.extend(MIRI_GROUPS.iter().flat_map(|group| ["--skip", group]));
    parts.push(others);
    let passed: Vec<Result<u32>> = thread::scope(|scope| {
        let running: Vec<_> = parts
            .iter()
            .enumerate()
            .map(|(number, part)| {
                scope.spawn(move || {
                    let log = format!("miri-{number}");
                    miri_tests(&log, part)?;
                    match sum_before(&read_log(&log)?, " passed") {
                        0 => Err(format!("no test ran with {part:?}")),
                        passed => Ok(passed),
                    }
                })
            })
            .collect();
        running
            .into_iter()
            .map(|part| part.join().unwrap_or(Err("a thread stopped".to_owned())))
            .collect()
    });
    let passed = passed.into_iter().sum::<Result<u32>>()?;
    Ok(format!("{passed} passed"))
}

/// Runs `cargo miri test` on the portable crates with more arguments.
fn miri_tests(log: &str, arguments: &[&str]) -> Result {
    let start = [MIRI_TOOLCHAIN, "miri", "test", "-p", "kcore", "-p", "abi"];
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
        &["check", "-p", "abi", "-p", "kcore", "--target", target],
    )
}

/// Runs the bounded proofs. Kani uses its own compiler, not the one that builds
/// the kernel.
fn kani() -> Result<String> {
    // Three at a time, because one proof can need more than a gigabyte.
    let arguments = ["kani", "-p", "kcore", "-j", "3", "--output-format", "terse"];
    cargo("kani", &arguments)?;
    match sum_before(&read_log("kani")?, " successfully verified harnesses") {
        0 => Err("no proof ran".to_owned()),
        proofs => Ok(format!("{proofs} proofs")),
    }
}

/// Builds the old kernel without booting it, because it hangs at random.
fn legacy() -> Result<String> {
    let mut make = command("make", &["-C", "legacy", "kernel"]);
    make.env_remove("RUSTUP_TOOLCHAIN")
        .env("CARGO_BUILD_JOBS", JOBS);
    logged("legacy", &mut make)?;
    Ok("built, not booted".to_owned())
}
