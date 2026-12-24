//! Builds a bootable disc image and runs it in QEMU.

use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;
use crate::run::{INIT_PACKAGES, KERNEL_TARGET, PROGRAM_TARGET, command, logged, root, work_dir};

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

/// The processor of the virtual machine. They differ in the vector registers that a
/// program can use.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Cpu {
    /// All that QEMU can imitate. It has AVX2, but not AVX-512.
    Max,
    /// The same without AVX.
    NoAvx,
    /// The same without the instructions that save AVX.
    NoXsave,
    /// That of this computer, with hardware virtualisation.
    Host,
}

impl Cpu {
    /// Returns the arguments for QEMU.
    const fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Max => &["-cpu", "max"],
            Self::NoAvx => &["-cpu", "max,-avx"],
            Self::NoXsave => &["-cpu", "max,-xsave"],
            Self::Host => &["-enable-kvm", "-cpu", "host"],
        }
    }

    /// Returns the end of the line in which the kernel says what programs can use.
    /// Without it, a boot could pass although it has tested other registers. The
    /// processor of this computer can be any, so [`boot_all`] uses it only if it has
    /// AVX-512.
    const fn report(self) -> Option<&'static str> {
        match self {
            Self::Max => Some("x87, MMX, SSE and AVX"),
            Self::NoAvx | Self::NoXsave => Some("x87, MMX and SSE"),
            Self::Host => None,
        }
    }
}

/// What an image has besides the kernel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Image {
    /// A program of `ktest` as the first program, and an archive that `ktest` reads.
    Ktest(&'static str),
    /// The whole system: the root program, and an archive with `init` and the programs
    /// that it starts.
    System,
}

impl Image {
    /// The image with the program that tests the kernel.
    pub const KTEST: Self = Self::Ktest(KTEST);

    /// Returns the start of the names of its files, so that no boot uses another image.
    const fn name(self) -> &'static str {
        match self {
            Self::Ktest(_) => "locos",
            Self::System => "locos-system",
        }
    }

    /// Returns the package and the name of the first program.
    const fn first_program(self) -> (&'static str, &'static str) {
        match self {
            Self::Ktest(program) => (KTEST, program),
            Self::System => (ROOT, ROOT),
        }
    }

    /// Returns how much RAM the computer gets.
    const fn ram(self, cpu: Cpu) -> &'static str {
        match (self, cpu) {
            // A real processor clears 128 MiB in about two turns, which is too fast for the
            // test that wants to interrupt a long call.
            (Self::Ktest(_), Cpu::Host) => "2G",
            (Self::Ktest(_), _) => "512M",
            // `init` uses all RAM several times. It is a little more than the root program
            // needs, so that this does not take too long.
            (Self::System, _) => "160M",
        }
    }

    /// Returns what must happen when it is booted, if all is well. `registers` is the end
    /// of the kernel's line about the vector registers, if it matters.
    fn passes(self, registers: Option<&'static str>) -> Expected {
        match self {
            Self::Ktest(_) => Expected {
                code: Some(PASSED),
                start: "ktest: passed",
                end: String::new(),
                registers,
                lines: &[],
            },
            Self::System => Expected {
                code: None,
                start: INIT_PASSED,
                end: INIT_PASSED.to_owned(),
                registers,
                lines: &LINES,
            },
        }
    }
}

/// How the kernel's line about the vector registers starts.
const REPORT: &str = "locOS: programs can use ";

/// What that line ends with if programs can use AVX-512.
const AVX_512: &str = "AVX and AVX-512";

/// How long a boot of `ktest` may take before it counts as a hang.
const TIME_LIMIT: Duration = Duration::from_secs(60);

/// How long the whole system may take. In a debug build, each Page that a program uses for
/// the first time takes about a thousandth of a second, and `init` uses all of them twice.
const SYSTEM_TIME_LIMIT: Duration = Duration::from_secs(300);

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

/// The computer on which a program is booted.
#[derive(Clone, Copy)]
struct Computer {
    /// What starts the bootloader.
    firmware: Firmware,
    /// The value of QEMU's option `-M`.
    machine: &'static str,
    /// The processor.
    cpu: Cpu,
    /// How much RAM it has, as QEMU wants it.
    ram: &'static str,
}

/// What a line of the root program starts with that says how `init` has ended.
const INIT_ENDED: &str = "root: init ended";

/// The line that the root program prints if `init` has ended with 0.
const INIT_PASSED: &str = "root: init ended with code 0";

/// What programs must print in the whole system, through the log server and in this order. In
/// front of each line is the number of its program. The programs cannot see the serial port,
/// so only this shows whether lines mix, and whether the log server ends those that nobody
/// ends.
const LINES: [&str; 6] = [
    // Printed between the two parts of the next line, by another program.
    "lines: hello",
    "lines: one, two",
    // Its program has ended without ending the line.
    "lines: bye",
    // The log server is started again between these two.
    "restart: before",
    "restart: after",
    "init: all checks passed",
];

/// What programs print while there is no log server. It must never appear.
const LOST: &str = "restart: lost";

/// What must happen when a program is booted.
struct Expected {
    /// QEMU's exit code. `None` if the system does not end by itself. Then the line below
    /// decides alone, and the computer is turned off when it is there.
    code: Option<i32>,
    /// The start of a line that the serial port must print. An exit code alone
    /// could come from something else.
    start: &'static str,
    /// The end of the same line.
    end: String,
    /// The end of the line that starts with [`REPORT`], if it matters.
    registers: Option<&'static str>,
    /// What programs must print through the log server, as in [`LINES`].
    lines: &'static [&'static str],
}

/// The program that tests the kernel, and its package.
const KTEST: &str = "ktest";

/// The root program, and its package.
const ROOT: &str = "root";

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
const FORBIDDEN: [Forbidden; 12] = [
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
        program: "use_avx512",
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
            boot(1, Image::KTEST, firmware, build, Cpu::Max)
                .map_err(|reason| format!("{} build, {name}: {reason}", build.name()))?;
        }
        boot_system(build)
            .map_err(|reason| format!("{} build, whole system: {reason}", build.name()))?;
    }
    let _lock = lock()?;
    let ktest = Image::KTEST;
    let iso = build_iso(ktest, Build::Debug)?;
    // The firmware says where the hole is, and each kind has its own way.
    for (firmware, name) in FIRMWARE {
        let computer = Computer {
            firmware,
            machine: PC_WITH_HOLE,
            ..pc(ktest, Cpu::Max)
        };
        boot_once(&iso, computer, &ktest.passes(Cpu::Max.report()))
            .map_err(|reason| format!("RAM with a hole, {name}: {reason}"))?;
    }
    for (cpu, name) in [(Cpu::NoAvx, "AVX"), (Cpu::NoXsave, "XSAVE")] {
        boot_once(&iso, pc(ktest, cpu), &ktest.passes(cpu.report()))
            .map_err(|reason| format!("without {name}: {reason}"))?;
    }
    let avx_512 = match missing_for_avx_512() {
        None => {
            boot_once(&iso, pc(ktest, Cpu::Host), &ktest.passes(Some(AVX_512)))
                .map_err(|reason| format!("with AVX-512: {reason}"))?;
            "with AVX-512 on this computer's processor".to_owned()
        }
        Some(reason) => format!("AVX-512 NOT TESTED ({reason})"),
    };

    let stopped = |program, start, end, cpu: Cpu, registers| {
        let expected = Expected {
            code: Some(FAILED),
            start,
            end,
            registers,
            lines: &[],
        };
        let iso = build_iso(Image::Ktest(program), Build::Debug)?;
        boot_once(&iso, pc(Image::Ktest(program), cpu), &expected)
            .map_err(|reason| format!("{program}: {reason}"))
    };
    let ended = "ERROR no Thread is left to run";
    let report = Cpu::Max.report();
    stopped("end_self", ended, String::new(), Cpu::Max, report)?;
    for test in &FORBIDDEN {
        let end = format!(", error code {}", test.code);
        stopped(test.program, test.fault, end.clone(), Cpu::Max, report)?;
        // QEMU cannot imitate AVX-512, so there it would be a fault in any case. Only a
        // processor that has it shows whether the kernel forbids it.
        if test.program == "use_avx512" && missing_for_avx_512().is_none() {
            stopped(test.program, test.fault, end, Cpu::Host, Some(AVX_512))?;
        }
    }
    let count = FORBIDDEN.len();
    Ok(format!(
        "BIOS and UEFI, each with a debug build, a release build and a hole in RAM; \
         without AVX and without XSAVE; {avx_512}; {count} forbidden programs stopped; \
         the whole system in both builds"
    ))
}

/// Boots the whole system, and once more on this computer's processor if that has AVX-512.
fn boot_system(build: Build) -> Result {
    boot(1, Image::System, Firmware::Bios, build, Cpu::Max)?;
    if missing_for_avx_512().is_none() {
        let _lock = lock()?;
        let iso = build_iso(Image::System, build)?;
        boot_once(
            &iso,
            pc(Image::System, Cpu::Host),
            &Image::System.passes(Some(AVX_512)),
        )
        .map_err(|reason| format!("with AVX-512: {reason}"))?;
    }
    Ok(())
}

/// Returns an ordinary PC with this processor, for this image.
const fn pc(image: Image, cpu: Cpu) -> Computer {
    Computer {
        firmware: Firmware::Bios,
        machine: PC,
        cpu,
        ram: image.ram(cpu),
    }
}

/// Returns what this computer lacks to test AVX-512, or `None` if it can. QEMU cannot
/// imitate these registers, so the processor must have them.
fn missing_for_avx_512() -> Option<&'static str> {
    let kvm = File::options().read(true).write(true).open("/dev/kvm");
    if kvm.is_err() {
        return Some("/dev/kvm cannot be used");
    }
    let processor = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let has_it = processor.split_whitespace().any(|word| word == "avx512f");
    (!has_it).then_some("this processor does not have it")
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
pub fn boot(
    times: u32,
    image: Image,
    firmware: Firmware,
    build: Build,
    cpu: Cpu,
) -> Result<String> {
    if times == 0 {
        return Err("asked for 0 boots, which would prove nothing".to_owned());
    }
    let _lock = lock()?;
    let iso = build_iso(image, build)?;
    let computer = Computer {
        firmware,
        ..pc(image, cpu)
    };
    let start = Instant::now();
    for run in 1..=times {
        boot_once(&iso, computer, &image.passes(cpu.report()))
            .map_err(|reason| format!("boot {run} of {times}: {reason}"))?;
    }
    let average =
        start.elapsed().as_secs_f32() / f32::from(u16::try_from(times).unwrap_or(u16::MAX));
    Ok(format!("boots passed: {times}, {average:.1}s each"))
}

/// Boots the image once. Only [`Cpu::Host`] uses hardware virtualisation.
fn boot_once(iso: &Path, computer: Computer, expected: &Expected) -> Result {
    let serial = work_dir()?.join("serial.log");
    // An old log must not be mistaken for output of this boot.
    let _ = fs::remove_file(&serial);
    let mut qemu = memory_limited("qemu-system-x86_64");
    qemu.args(["-M", computer.machine])
        .args(computer.cpu.arguments())
        .args(["-m", computer.ram])
        .args(["-display", "none", "-no-reboot"])
        .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
        // A device made for testing drivers.
        .args(["-device", "edu"])
        .arg("-serial")
        .arg(format!("file:{}", serial.display()))
        .arg("-cdrom")
        .arg(iso);
    if computer.firmware == Firmware::Uefi {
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
    let time_limit = if expected.code.is_some() {
        TIME_LIMIT
    } else {
        SYSTEM_TIME_LIMIT
    };
    let status = loop {
        match vm.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if expected.code.is_none() && init_has_ended(&read_serial(&serial)) => {
                // Both can fail only if QEMU has already gone.
                let _ = vm.kill();
                let _ = vm.wait();
                break None;
            }
            Ok(None) if start.elapsed() < time_limit => thread::sleep(Duration::from_millis(50)),
            outcome => {
                // Both can fail only if QEMU has already gone.
                let _ = vm.kill();
                let _ = vm.wait();
                let why = match outcome {
                    Err(e) => format!("lost track of QEMU: {e}"),
                    _ => format!("no result after {}s", time_limit.as_secs()),
                };
                return Err(format!("{why} (serial log: {})", serial.display()));
            }
        }
    };
    let text = read_serial(&serial);
    let is_expected =
        |line: &str| line.starts_with(expected.start) && line.ends_with(&expected.end);
    let code = status.and_then(|status| status.code());
    let is_code_right = expected.code.is_none() || code == expected.code;
    if is_code_right && text.lines().any(is_expected) {
        check_lines(&text, expected.lines)
            .map_err(|reason| format!("{reason} (serial log: {})", serial.display()))?;
        let mut reports = text.lines().filter_map(|line| line.strip_prefix(REPORT));
        return match expected.registers {
            Some(end) if !reports.any(|report| report.ends_with(end)) => Err(format!(
                "programs should have been able to use {end} (serial log: {})",
                serial.display()
            )),
            _ => Ok(()),
        };
    }
    let clue = text.lines().rfind(|line| line.contains("ERROR"));
    let status = status.map_or_else(|| "turned off".to_owned(), |status| status.to_string());
    Err(format!(
        "{}, QEMU {status} (serial log: {})",
        clue.map_or_else(|| format!("missing: {}", expected.start), str::to_owned),
        serial.display()
    ))
}

/// Checks that programs have printed these lines in this order. Others can come between them.
fn check_lines(text: &str, expected: &[&str]) -> Result {
    if text.contains(LOST) {
        return Err(format!("printed without a log server: {LOST}"));
    }
    let mut lines = text.lines().filter_map(without_number);
    match expected
        .iter()
        .find(|wanted| !lines.any(|line| line == **wanted))
    {
        Some(missing) => Err(format!(
            "missing, or at the wrong place: [number] {missing}"
        )),
        None => Ok(()),
    }
}

/// Returns what stands behind the number of the program in a line of the log server.
fn without_number(line: &str) -> Option<&str> {
    let (number, text) = line.strip_prefix('[')?.split_once("] ")?;
    number.parse::<u64>().ok().map(|_| text)
}

/// Returns what the serial port has printed until now.
fn read_serial(log: &Path) -> String {
    let text = fs::read(log).unwrap_or_default();
    String::from_utf8_lossy(&text).into_owned()
}

/// Returns whether the root program has printed a whole line about the end of `init`.
fn init_has_ended(text: &str) -> bool {
    let mut lines = text.split_inclusive('\n');
    lines.any(|line| line.starts_with(INIT_ENDED) && line.ends_with('\n'))
}

/// Describes a call to `program` that the system stops if it uses over 3 GB of
/// memory. Without a systemd user session, as in CI, there is no limit.
fn memory_limited(program: &str) -> Command {
    let limits = ["--user", "--scope", "--quiet", "-p", "MemoryMax=3G"];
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

/// Returns the archive for an image with `ktest`, which checks that it can read exactly
/// these files.
fn files_for_ktest() -> Result<Vec<u8>> {
    // 251 does not divide 4,096, so no two Pages of this file are the same.
    let numbers: Vec<u8> = (0..251).cycle().take(10_000).collect();
    write_archive(&[("hello", b"Hello, locOS!"), ("numbers", &numbers)])
}

/// Returns the archive for the whole system. `built` is the folder with the programs.
fn files_for_system(built: &Path) -> Result<Vec<u8>> {
    let mut files = Vec::new();
    for name in [
        "init",
        "helper",
        "log-server",
        "example-server",
        "example-client",
    ] {
        let path = built.join(name);
        let file = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        files.push((name, file));
    }
    let files: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(name, file)| (*name, &file[..]))
        .collect();
    write_archive(&files)
}

/// Puts files into an archive.
fn write_archive(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let fail = |e| format!("cannot write the archive: {e:?}");
    let mut archive = vec![0; archive::size(files).map_err(fail)?];
    archive::write(files, &mut archive).map_err(fail)?;
    Ok(archive)
}

/// Builds the kernel, the programs, and a disc image that boots through BIOS or UEFI.
fn build_iso(image: Image, build: Build) -> Result<PathBuf> {
    let limine = fetch_limine()?;
    let mut kernel = command("cargo", &["build", "-p", "kernel"]);
    kernel
        .args(["--target", KERNEL_TARGET])
        // The kernel ends QEMU and prints for programs only with this.
        .args(["--features", "testing"])
        .env(
            "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS",
            "-C relocation-model=static",
        );
    let build_programs = |packages: &[&str]| {
        let mut compile = command("cargo", &["build"]);
        compile
            .args(packages)
            .args(["--target", PROGRAM_TARGET])
            .env(
                "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
                "-C relocation-model=static",
            );
        compile
    };
    let (package, first_program) = image.first_program();
    let first = match image {
        Image::Ktest(_) => build_programs(&["-p", package]),
        // Without the feature, there is only the library.
        Image::System => build_programs(&["-p", package, "--features", "program"]),
    };
    let mut compile = vec![("kernel-build", kernel), ("first-program-build", first)];
    if image == Image::System {
        let mut others = build_programs(&INIT_PACKAGES);
        // The archive lies in RAM, and names of functions would make up most of it.
        others
            .env("CARGO_PROFILE_DEV_STRIP", "symbols")
            .env("CARGO_PROFILE_RELEASE_STRIP", "symbols");
        compile.push(("init-build", others));
    }
    for (log, mut compile) in compile {
        if build == Build::Release {
            compile.arg("--release");
        }
        logged(log, &mut compile)?;
    }

    let name = format!("{}-{}", image.name(), build.name());
    let disc = work_dir()?.join(format!("disc-{name}"));
    let boot = disc.join("boot/limine");
    // Leftovers from an earlier image would end up in this one.
    let _ = fs::remove_dir_all(&disc);
    fs::create_dir_all(&boot).map_err(|e| format!("cannot create {}: {e}", boot.display()))?;
    let built = |triple| root().join("target").join(triple).join(build.name());
    let kernel = built(KERNEL_TARGET).join("kernel");
    copy(&kernel, &disc.join("boot/kernel.elf"))?;
    let programs = built(PROGRAM_TARGET);
    copy(
        &programs.join(first_program),
        &disc.join("boot/program.elf"),
    )?;
    let archive = disc.join("boot/programs.archive");
    let files = match image {
        Image::Ktest(_) => files_for_ktest()?,
        Image::System => files_for_system(&programs)?,
    };
    fs::write(&archive, files).map_err(|e| format!("cannot write {}: {e}", archive.display()))?;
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

    let iso = work_dir()?.join(format!("{name}.iso"));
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

    use super::{LINES, check_lines, files_for_ktest, init_has_ended};

    /// The test in `ktest` relies on these files.
    #[test]
    fn the_archive_holds_the_files_for_ktest() {
        let bytes = files_for_ktest().unwrap();
        let files: Vec<_> = Archive::new(&bytes).unwrap().files().collect();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0], ("hello", &b"Hello, locOS!"[..]));
        let (name, numbers) = files[1];
        assert_eq!((name, numbers.len()), ("numbers", 10_000));
        assert!((0..10_000).all(|i| usize::from(numbers[i]) == i % 251));
    }

    /// What the serial port prints if all is well, with other lines before and between.
    const PRINTED: &str = "locOS: programs can use x87\n[1] init: ok: a\n[9] lines: hello\n\
        [8] lines: one, two\n[10] lines: bye\n[1] init: ok: b\n[20] restart: before\n\
        [20] restart: after\r\n[1] init: all checks passed\nroot: init ended with code 0\n";

    #[test]
    fn the_lines_of_programs_have_an_order() {
        assert_eq!(check_lines(PRINTED, &LINES), Ok(()));
        assert_eq!(check_lines("anything", &[]), Ok(()));
        for (from, to) in [
            // Mixed.
            ("[8] lines: one, two", "[8] lines: one, [9] lines: hello"),
            // In the wrong order.
            (
                "lines: hello\n[8] lines: one, two",
                "lines: one, two\n[8] lines: hello",
            ),
            // Without the number of the program, or with something else.
            ("[1] init: all", "init: all"),
            ("[1] init: all", "[] init: all"),
            ("[1] init: all", "[a] init: all"),
            // Not a whole line.
            ("bye\n", "bye[1] \n"),
            (
                "[20] restart: after",
                "[20] restart: lost\n[20] restart: after",
            ),
        ] {
            assert!(PRINTED.contains(from), "{from}");
            let changed = PRINTED.replace(from, to);
            assert!(check_lines(&changed, &LINES).is_err(), "{to}");
        }
    }

    #[test]
    fn only_a_whole_line_of_the_root_program_ends_a_boot() {
        for text in [
            "",
            "[1] init: ok: something\n",
            "[1] root: init ended with code 0\n",
            "root: init ended with code 0",
        ] {
            assert!(!init_has_ended(text), "{text}");
        }
        for text in [
            "[1] init: all checks passed\nroot: init ended with code 0\n",
            "root: init ended with code 101\r\n",
        ] {
            assert!(init_has_ended(text), "{text}");
        }
    }
}
