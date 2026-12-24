//! Builds a bootable disc image and runs it in QEMU.

use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;
use crate::run::{command, logged, root, work_dir};

/// The Limine bootloader, `v10.x-binary` at a fixed commit.
const LIMINE_URL: &str = "https://github.com/limine-bootloader/limine.git";
const LIMINE_COMMIT: &str = "7a9013f305de0bea1f6310e76e7baba30499fef0";

/// UEFI firmware for QEMU, checked against its published SHA-256 checksum.
const OVMF_URL: &str = "https://github.com/rust-osdev/ovmf-prebuilt/releases/download/edk2-stable202611-r1/edk2-stable202611-r1-bin.tar.xz";
const OVMF_SHA256: &str = "b8d88df5e1e8c485b133e704bb8c2bf73b054fb721de6832e8f926319a923554";

/// The firmware that starts the bootloader.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Firmware {
    /// QEMU's built-in BIOS.
    Bios,
    /// UEFI, which most real computers use.
    Uefi,
}

/// How the kernel and the programs are compiled.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Build {
    /// Without optimisations and with all debug checks.
    Debug,
    /// With optimisations, as for real use.
    Release,
}

impl Build {
    /// Returns the name of the folder in which cargo puts the results. The files
    /// of our images have it in their names too, so that a boot never uses an
    /// image of the other kind.
    const fn name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }
}

/// How long one boot may take before it counts as a hang.
const TIME_LIMIT: Duration = Duration::from_secs(60);

/// QEMU's exit code when the kernel reports success.
const PASSED: i32 = 33;

/// QEMU's exit code when the kernel reports failure.
const FAILED: i32 = 35;

/// Both kinds of firmware, with their names.
const FIRMWARE: [(Firmware, &str); 2] = [(Firmware::Bios, "BIOS"), (Firmware::Uefi, "UEFI")];

/// An ordinary PC.
const PC: &str = "q35";

/// A PC with half of its RAM above 4 GiB and a large hole below that.
const PC_WITH_HOLE: &str = "q35,max-ram-below-4g=256M";

/// What must happen when a program is booted.
struct Expected {
    /// QEMU's exit code.
    code: i32,
    /// The start of a line that the serial port must print. An exit code alone
    /// could come from something else.
    start: &'static str,
    /// The end of the same line.
    end: String,
}

/// The program that tests the kernel.
const KTEST: &str = "ktest";

/// A program that does something forbidden, which the kernel must stop.
struct Forbidden {
    /// The name of the program in `user/ktest/src/bin`.
    program: &'static str,
    /// The fault that the kernel must report.
    fault: &'static str,
    /// The error code of the processor. For a page fault, bit 0 says that the
    /// page is mapped but the access was not allowed.
    code: &'static str,
}

/// All programs that do something forbidden.
const FORBIDDEN: [Forbidden; 13] = [
    Forbidden {
        program: "read_null",
        fault: "ERROR program stopped: page fault (14) at 0x0,",
        code: "0x4",
    },
    Forbidden {
        program: "read_kernel",
        fault: "ERROR program stopped: page fault (14) at 0xffffffff80000000,",
        code: "0x5",
    },
    Forbidden {
        program: "read_ram",
        fault: "ERROR program stopped: page fault (14) at 0xffff800000100000,",
        code: "0x5",
    },
    Forbidden {
        program: "write_code",
        fault: "ERROR program stopped: page fault (14) at 0x400000,",
        code: "0x7",
    },
    Forbidden {
        program: "write_info",
        fault: "ERROR program stopped: page fault (14) at 0x7fff80000000,",
        code: "0x7",
    },
    Forbidden {
        program: "run_stack",
        fault: "ERROR program stopped: page fault (14) at 0x7fff3fff",
        code: "0x15",
    },
    Forbidden {
        program: "overflow_stack",
        fault: "ERROR program stopped: page fault (14) at 0x7fff3ffeffff,",
        code: "0x6",
    },
    Forbidden {
        program: "stop_interrupts",
        fault: "ERROR program stopped: general protection fault (13)",
        code: "0x0",
    },
    Forbidden {
        program: "use_port",
        fault: "ERROR program stopped: general protection fault (13)",
        code: "0x0",
    },
    Forbidden {
        program: "fake_fault",
        fault: "ERROR program stopped: general protection fault (13)",
        code: "0x42",
    },
    Forbidden {
        program: "use_x87",
        fault: "ERROR program stopped: use of floating point (7)",
        code: "0x0",
    },
    Forbidden {
        program: "use_sse",
        fault: "ERROR program stopped: invalid instruction (6)",
        code: "0x0",
    },
    Forbidden {
        program: "trace_call",
        fault: "ERROR program stopped: debug exception (1)",
        code: "0x0",
    },
];

/// Boots the test program in several ways, also in a release build, and then each
/// program that the kernel must stop.
///
/// # Errors
/// Fails if any boot does not end as it should.
pub fn boot_all() -> Result<String> {
    for build in [Build::Debug, Build::Release] {
        for (firmware, name) in FIRMWARE {
            boot(1, firmware, build)
                .map_err(|reason| format!("{} build, {name}: {reason}", build.name()))?;
        }
    }
    let _lock = lock()?;
    let iso = build_iso(KTEST, Build::Debug)?;
    // The firmware says where the hole is, and each kind has its own way.
    for (firmware, name) in FIRMWARE {
        boot_once(&iso, firmware, PC_WITH_HOLE, &ktest_passes())
            .map_err(|reason| format!("RAM with a hole, {name}: {reason}"))?;
    }

    let stopped = |program: &str, start, end| {
        let expected = Expected {
            code: FAILED,
            start,
            end,
        };
        let iso = build_iso(program, Build::Debug)?;
        boot_once(&iso, Firmware::Bios, PC, &expected)
            .map_err(|reason| format!("{program}: {reason}"))
    };
    let ended = "ERROR no Thread is left to run";
    stopped("end_self", ended, String::new())?;
    for test in &FORBIDDEN {
        let end = format!(", error code {}", test.code);
        stopped(test.program, test.fault, end)?;
    }
    let count = FORBIDDEN.len();
    Ok(format!(
        "BIOS and UEFI, each with a debug build, a release build and a hole in RAM; \
         {count} forbidden programs stopped"
    ))
}

/// Returns what must happen when the test program is booted.
fn ktest_passes() -> Expected {
    Expected {
        code: PASSED,
        start: "ktest: passed",
        end: String::new(),
    }
}

/// Makes sure that no other VM of ours runs until the returned file is closed.
/// Several at once can overload the computer.
///
/// The file lies outside the repository, because each git worktree has a target
/// folder of its own.
fn lock() -> Result<File> {
    let folder = env::var_os("XDG_RUNTIME_DIR").map_or_else(env::temp_dir, PathBuf::from);
    let path = folder.join("locos-qemu.lock");
    let lock = File::create(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    lock.try_lock()
        .map_err(|_| "another locOS VM is running; only one may run at a time".to_owned())?;
    Ok(lock)
}

/// Builds the image and boots it `times` times, one after another.
///
/// # Errors
/// Fails on the first boot that does not report success, or if another VM of
/// ours is running.
pub fn boot(times: u32, firmware: Firmware, build: Build) -> Result<String> {
    if times == 0 {
        return Err("asked for 0 boots, which would prove nothing".to_owned());
    }
    let _lock = lock()?;
    let iso = build_iso(KTEST, build)?;
    let start = Instant::now();
    for run in 1..=times {
        boot_once(&iso, firmware, PC, &ktest_passes())
            .map_err(|reason| format!("boot {run} of {times}: {reason}"))?;
    }
    let average =
        start.elapsed().as_secs_f32() / f32::from(u16::try_from(times).unwrap_or(u16::MAX));
    Ok(format!("boots passed: {times}, {average:.1}s each"))
}

/// Boots the image once with 512 MB of RAM and no hardware virtualisation.
fn boot_once(iso: &Path, firmware: Firmware, machine: &str, expected: &Expected) -> Result {
    let serial = work_dir()?.join("serial.log");
    // An old log must not be mistaken for output of this boot.
    let _ = fs::remove_file(&serial);
    let mut qemu = memory_limited("qemu-system-x86_64");
    qemu.args([
        "-M",
        machine,
        "-cpu",
        "max",
        "-m",
        "512M",
        "-display",
        "none",
        "-no-reboot",
    ])
    .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
    // A device made for testing drivers.
    .args(["-device", "edu"])
    .arg("-serial")
    .arg(format!("file:{}", serial.display()))
    .arg("-cdrom")
    .arg(iso);
    if firmware == Firmware::Uefi {
        let code = fetch_ovmf()?.join("x64/code.fd");
        qemu.arg("-drive").arg(format!(
            "if=pflash,format=raw,readonly=on,file={}",
            code.display()
        ));
    }
    let mut vm = qemu
        .spawn()
        .map_err(|e| format!("cannot start QEMU: {e}"))?;
    let start = Instant::now();
    let status = loop {
        match vm.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < TIME_LIMIT => thread::sleep(Duration::from_millis(50)),
            outcome => {
                // Both can fail only if QEMU has already gone.
                let _ = vm.kill();
                let _ = vm.wait();
                let why = match outcome {
                    Err(e) => format!("lost track of QEMU: {e}"),
                    _ => format!("no result after {}s", TIME_LIMIT.as_secs()),
                };
                return Err(format!("{why} (serial log: {})", serial.display()));
            }
        }
    };
    let text = fs::read(&serial).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let is_expected =
        |line: &str| line.starts_with(expected.start) && line.ends_with(&expected.end);
    if status.code() == Some(expected.code) && text.lines().any(is_expected) {
        return Ok(());
    }
    let clue = text.lines().rfind(|line| line.contains("ERROR"));
    Err(format!(
        "{}, QEMU {status} (serial log: {})",
        clue.map_or_else(|| format!("missing: {}", expected.start), str::to_owned),
        serial.display()
    ))
}

/// Describes a call to `program` that the system stops if it uses over 2 GB of
/// memory. Without a systemd user session, as in CI, there is no limit.
fn memory_limited(program: &str) -> Command {
    let limits = ["--user", "--scope", "--quiet", "-p", "MemoryMax=2G"];
    let available = Command::new("systemd-run")
        .args(limits)
        .arg("true")
        .output()
        .is_ok_and(|output| output.status.success());
    if available {
        let mut command = command("systemd-run", &limits);
        command.arg(program);
        command
    } else {
        command(program, &[])
    }
}

/// Returns the archive for the disc image. `ktest` checks that it can read exactly
/// these files.
fn programs() -> Result<Vec<u8>> {
    // 251 does not divide 4,096, so no two Pages of this file are the same.
    let numbers: Vec<u8> = (0..251).cycle().take(10_000).collect();
    let files: [(&str, &[u8]); 2] = [("hello", b"Hello, locOS!"), ("numbers", &numbers)];
    let fail = |e| format!("cannot write the archive: {e:?}");
    let mut archive = vec![0; archive::size(&files).map_err(fail)?];
    archive::write(&files, &mut archive).map_err(fail)?;
    Ok(archive)
}

/// Builds the kernel, the test programs, and a disc image that boots the kernel
/// through BIOS or UEFI with `program` as the first program. The image also has the
/// archive.
fn build_iso(program: &str, build: Build) -> Result<PathBuf> {
    let limine = fetch_limine()?;
    let mut compile = command(
        "cargo",
        &[
            "build",
            "-p",
            "kernel",
            "-p",
            "ktest",
            // The kernel ends QEMU and prints for programs only with this.
            "--features",
            "kernel/testing",
            "--target",
            "x86_64-unknown-none",
        ],
    );
    if build == Build::Release {
        compile.arg("--release");
    }
    compile.env(
        "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS",
        "-C relocation-model=static",
    );
    logged("kernel-build", &mut compile)?;

    let disc = work_dir()?.join(format!("disc-{}", build.name()));
    let boot = disc.join("boot/limine");
    // Leftovers from an earlier image would end up in this one.
    let _ = fs::remove_dir_all(&disc);
    fs::create_dir_all(&boot).map_err(|e| format!("cannot create {}: {e}", boot.display()))?;
    let built = root().join("target/x86_64-unknown-none").join(build.name());
    copy(&built.join("kernel"), &disc.join("boot/kernel.elf"))?;
    copy(&built.join(program), &disc.join("boot/program.elf"))?;
    let archive = disc.join("boot/programs.archive");
    fs::write(&archive, programs()?)
        .map_err(|e| format!("cannot write {}: {e}", archive.display()))?;
    copy(
        &root().join("kernel/limine.conf"),
        &boot.join("limine.conf"),
    )?;
    for name in [
        "limine-bios.sys",
        "limine-bios-cd.bin",
        "limine-uefi-cd.bin",
    ] {
        copy(&limine.join(name), &boot.join(name))?;
    }

    let iso = work_dir()?.join(format!("locos-{}.iso", build.name()));
    let mut image = command(
        "xorriso",
        &["-as", "mkisofs", "-b", "boot/limine/limine-bios-cd.bin"],
    );
    image
        .args(["-no-emul-boot", "-boot-load-size", "4", "-boot-info-table"])
        .args(["--efi-boot", "boot/limine/limine-uefi-cd.bin"])
        .args([
            "-efi-boot-part",
            "--efi-boot-image",
            "--protective-msdos-label",
        ])
        .arg(&disc)
        .arg("-o")
        .arg(&iso);
    logged("iso", &mut image)?;
    Ok(iso)
}

/// Downloads Limine into `vendor/`, in a folder named after the version, unless it is already there.
fn fetch_limine() -> Result<PathBuf> {
    let dir = root().join(format!("vendor/limine-{LIMINE_COMMIT}"));
    if !dir.join("limine-bios.sys").exists() {
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let steps: [&[&str]; 3] = [
            &["init", "-q"],
            &["fetch", "-q", "--depth=1", LIMINE_URL, LIMINE_COMMIT],
            &["checkout", "-q", "FETCH_HEAD"],
        ];
        for step in steps {
            logged("limine", command("git", step).current_dir(&dir))?;
        }
    }
    Ok(dir)
}

/// Downloads the UEFI firmware into `vendor/`, in a folder named after its checksum, unless it is already there.
fn fetch_ovmf() -> Result<PathBuf> {
    let dir = root().join(format!("vendor/ovmf-{OVMF_SHA256}"));
    if !dir.join("x64/code.fd").exists() {
        fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let archive = work_dir()?.join("ovmf.tar.xz");
        let mut download = command(
            "curl",
            &["--fail", "--silent", "--show-error", "--location"],
        );
        logged("ovmf", download.arg("--output").arg(&archive).arg(OVMF_URL))?;
        let sums = work_dir()?.join("ovmf.sha256");
        fs::write(&sums, format!("{OVMF_SHA256}  {}\n", archive.display()))
            .map_err(|e| format!("cannot write {}: {e}", sums.display()))?;
        logged("ovmf", command("sha256sum", &["--check"]).arg(&sums))?;
        let mut unpack = command("tar", &["--extract", "--strip-components=1", "--file"]);
        logged("ovmf", unpack.arg(&archive).arg("--directory").arg(&dir))?;
    }
    Ok(dir)
}

/// Copies one file.
fn copy(from: &Path, to: &Path) -> Result {
    fs::copy(from, to)
        .map(drop)
        .map_err(|e| format!("cannot copy {}: {e}", from.display()))
}

#[cfg(test)]
mod tests {
    use archive::Archive;

    use super::programs;

    /// The test in `ktest` relies on these files.
    #[test]
    fn the_archive_holds_the_files_for_ktest() {
        let bytes = programs().unwrap();
        let files: Vec<_> = Archive::new(&bytes).unwrap().files().collect();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0], ("hello", &b"Hello, locOS!"[..]));
        let (name, numbers) = files[1];
        assert_eq!((name, numbers.len()), ("numbers", 10_000));
        assert!((0..10_000).all(|i| usize::from(numbers[i]) == i % 251));
    }
}
