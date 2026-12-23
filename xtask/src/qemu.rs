//! Builds a bootable disc image and runs it in QEMU.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;
use crate::run::{command, logged, root, work_dir};

/// The Limine bootloader, `v9.x-binary` at a fixed commit.
const LIMINE_URL: &str = "https://github.com/limine-bootloader/limine.git";
const LIMINE_COMMIT: &str = "ee5d29cd0a8034612dcd1df3f00052480db785c5";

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

/// How long one boot may take before it counts as a hang.
const TIME_LIMIT: Duration = Duration::from_secs(60);

/// QEMU's exit code when the kernel reports success.
const PASSED: i32 = 33;

/// QEMU's exit code when the kernel reports failure.
const FAILED: i32 = 35;

/// A program to boot, and what must happen.
struct Test {
    /// The name of the program in `user/ktest/src/bin`.
    program: &'static str,
    /// QEMU's exit code.
    code: i32,
    /// What the serial port must print. An exit code alone could come from
    /// something else.
    text: &'static str,
}

/// The program that tests the kernel.
const KTEST: Test = Test {
    program: "ktest",
    code: PASSED,
    text: "ktest: passed",
};

/// Programs that do something forbidden, which the kernel must stop.
const FORBIDDEN: [Test; 4] = [
    Test {
        program: "read_null",
        code: FAILED,
        text: "ERROR program stopped: page fault (14) at 0x0,",
    },
    Test {
        program: "read_kernel",
        code: FAILED,
        text: "ERROR program stopped: page fault (14) at 0xffffffff80000000,",
    },
    Test {
        program: "write_code",
        code: FAILED,
        text: "ERROR program stopped: page fault (14) at 0x400000,",
    },
    Test {
        program: "run_stack",
        code: FAILED,
        text: "ERROR program stopped: page fault (14) at 0x7fff3fff",
    },
];

/// Boots the test program through BIOS and through UEFI, and then each program
/// that does something forbidden.
///
/// # Errors
/// Fails if any boot does not end as it should.
pub fn boot_all() -> Result<String> {
    boot(1, Firmware::Bios)?;
    boot(1, Firmware::Uefi)?;
    let _lock = lock()?;
    for test in &FORBIDDEN {
        let iso = build_iso(test.program)?;
        boot_once(&iso, Firmware::Bios, test)
            .map_err(|reason| format!("{}: {reason}", test.program))?;
    }
    let count = FORBIDDEN.len();
    Ok(format!("BIOS and UEFI, {count} forbidden programs stopped"))
}

/// Makes sure that no other VM of ours runs until the returned file is closed.
/// Several at once have been linked to a crash of the development laptop.
fn lock() -> Result<File> {
    let path = work_dir()?.join("qemu.lock");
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
pub fn boot(times: u32, firmware: Firmware) -> Result<String> {
    if times == 0 {
        return Err("asked for 0 boots, which would prove nothing".to_owned());
    }
    let _lock = lock()?;
    let iso = build_iso(KTEST.program)?;
    let start = Instant::now();
    for run in 1..=times {
        boot_once(&iso, firmware, &KTEST)
            .map_err(|reason| format!("boot {run} of {times}: {reason}"))?;
    }
    let average =
        start.elapsed().as_secs_f32() / f32::from(u16::try_from(times).unwrap_or(u16::MAX));
    Ok(format!("boots passed: {times}, {average:.1}s each"))
}

/// Boots the image once with 512 MB of RAM and no hardware virtualisation.
fn boot_once(iso: &Path, firmware: Firmware, test: &Test) -> Result {
    let serial = work_dir()?.join("serial.log");
    // An old log must not be mistaken for output of this boot.
    let _ = fs::remove_file(&serial);
    let mut qemu = memory_limited("qemu-system-x86_64");
    qemu.args([
        "-M",
        "q35",
        "-cpu",
        "max",
        "-m",
        "512M",
        "-display",
        "none",
        "-no-reboot",
    ])
    .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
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
    if status.code() == Some(test.code) && text.contains(test.text) {
        return Ok(());
    }
    let clue = text.lines().rfind(|line| line.contains("ERROR"));
    Err(format!(
        "{}, QEMU {status} (serial log: {})",
        clue.map_or_else(|| format!("missing: {}", test.text), str::to_owned),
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

/// Builds the kernel, the test programs, and a disc image that boots the kernel
/// through BIOS or UEFI with `program` as the first program.
fn build_iso(program: &str) -> Result<PathBuf> {
    let limine = fetch_limine()?;
    let mut build = command(
        "cargo",
        &[
            "build",
            "-p",
            "kernel",
            "-p",
            "ktest",
            "--target",
            "x86_64-unknown-none",
        ],
    );
    build.env(
        "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS",
        "-C relocation-model=static",
    );
    logged("kernel-build", &mut build)?;

    let disc = work_dir()?.join("disc");
    let boot = disc.join("boot/limine");
    // Leftovers from an earlier image would end up in this one.
    let _ = fs::remove_dir_all(&disc);
    fs::create_dir_all(&boot).map_err(|e| format!("cannot create {}: {e}", boot.display()))?;
    let built = root().join("target/x86_64-unknown-none/debug");
    copy(&built.join("kernel"), &disc.join("boot/kernel.elf"))?;
    copy(&built.join(program), &disc.join("boot/program.elf"))?;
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

    let iso = work_dir()?.join("locos.iso");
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
