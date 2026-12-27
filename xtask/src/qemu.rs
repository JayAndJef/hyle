//! Builds a bootable disc image and runs it in QEMU.

use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

use archive::Contents;

use crate::Result;
use crate::real_disk::PARTITION;
use crate::run::{
    KERNEL_TARGET, PROGRAM_PACKAGES, PROGRAM_TARGET, command, logged, root, work_dir,
};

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
    pub const fn name(self) -> &'static str {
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
            // QEMU hides the promise of a steady counter, unless the computer can never move
            // to another host.
            Self::Host => &["-enable-kvm", "-cpu", "host,migratable=no,+invtsc"],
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

    /// Returns the end of the line in which the kernel says how fast the clock counts. The
    /// kernel measures time in two ways, and both have to be tested. QEMU never promises a
    /// steady counter if it imitates the processor. With hardware virtualisation, it does
    /// if this computer has one.
    fn clock(self) -> &'static str {
        let info = || fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        if self == Self::Host && has_steady_counter(&info()) {
            "steady, says the CPU"
        } else {
            "maybe not steady, so the kernel uses the timer"
        }
    }
}

/// Reports whether the processor promises a steady counter. `info` is the text of
/// `/proc/cpuinfo`, where Linux divides the promise into two words.
fn has_steady_counter(info: &str) -> bool {
    ["constant_tsc", "nonstop_tsc"].map(|flag| info.split_whitespace().any(|word| word == flag))
        == [true; 2]
}

/// What an image has besides the kernel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Image {
    /// A program of `ktest` as the first program, and an archive that `ktest` reads.
    Ktest(&'static str),
    /// The root program, and an archive with a test in the place of `init` and the programs
    /// that it starts.
    SystemTest,
    /// The whole system, as people use it.
    System,
    /// The same with [`PROBE`] in `/bin`, with ways to make a terminal and the driver of the disk
    /// crash, and with one to let a terminal compute without end.
    SystemWithProbe,
    /// The whole system with the Unix programs in `/usr`, which `cargo xtask unix` has built.
    SystemWithUnix,
    /// The same with the tests of the C library in `/usr/bin`, which begin with `posix-`.
    SystemWithUnixTests,
}

impl Image {
    /// The image with the program that tests the kernel.
    pub const KTEST: Self = Self::Ktest(KTEST);

    /// Returns the start of the names of its files, so that no boot uses another image.
    const fn name(self) -> &'static str {
        match self {
            Self::Ktest(_) => "hyle-ktest",
            Self::SystemTest => "hyle-system-test",
            Self::System => "hyle",
            Self::SystemWithProbe => "hyle-probe",
            Self::SystemWithUnix => "hyle-unix",
            Self::SystemWithUnixTests => "hyle-unix-tests",
        }
    }

    /// Returns the package and the name of the first program.
    const fn first_program(self) -> (&'static str, &'static str) {
        match self {
            Self::Ktest(program) => (KTEST, program),
            Self::SystemTest
            | Self::System
            | Self::SystemWithProbe
            | Self::SystemWithUnix
            | Self::SystemWithUnixTests => (ROOT, ROOT),
        }
    }

    /// Returns whether the kernel gets the feature `testing`. Only with it can the kernel end
    /// QEMU, and the root program print.
    const fn tests_kernel(self) -> bool {
        matches!(self, Self::Ktest(_) | Self::SystemTest)
    }

    /// Returns how much RAM the computer gets.
    const fn ram(self, cpu: Cpu) -> &'static str {
        match (self, cpu) {
            // A real processor clears 128 MiB in about two turns, which is too fast for the
            // test that wants to interrupt a long call.
            (Self::Ktest(_), Cpu::Host) => "2G",
            (Self::Ktest(_), _) => "512M",
            // The test uses all RAM several times. It is a little more than the root program
            // needs, so that this does not take too long.
            (Self::SystemTest, _) => "160M",
            (Self::System | Self::SystemWithProbe, _) => "512M",
            // The files of `/usr` are in RAM twice. One terminal can use a twelfth of the RAM for
            // all its programs together, and each copy of `bash` counts more than 3 MiB.
            (Self::SystemWithUnix, _) => "2G",
            // One script has 41 programs at the same time.
            (Self::SystemWithUnixTests, _) => "3G",
        }
    }

    /// Returns what must happen when it is booted, if all is well. `registers` is the end
    /// of the kernel's line about the vector registers, if it matters.
    fn passes(self, registers: Option<&'static str>) -> Expected {
        match self {
            Self::Ktest(program) => Expected {
                code: Some(PASSED),
                start: "ktest: passed",
                // Only this program has tests for all kinds of computers.
                end: if program == KTEST {
                    Iommu::None.end_of_ktest().to_owned()
                } else {
                    String::new()
                },
                registers,
                has_log_server: false,
            },
            Self::SystemTest
            | Self::System
            | Self::SystemWithProbe
            | Self::SystemWithUnix
            | Self::SystemWithUnixTests => Expected {
                code: None,
                start: INIT_PASSED,
                end: INIT_PASSED.to_owned(),
                registers,
                has_log_server: true,
            },
        }
    }
}

/// How the kernel's line about the vector registers starts.
const REPORT: &str = "hyle: programs can use ";

/// How the kernel's line about the speed of the clock starts.
const CLOCK: &str = "hyle: the clock counts ";

/// What the line about the registers ends with if programs can use AVX-512.
const AVX_512: &str = "AVX and AVX-512";

/// How the kernel's line starts if it can protect others from untrusted programs. It goes on with
/// whether the buffers must be cleared.
pub const PROTECTED: &str = "hyle: untrusted programs are kept apart, and ";

/// How the kernel's line starts if it cannot. The reason follows.
pub const NOT_PROTECTED: &str = "hyle: no protection from untrusted programs: ";

/// How a line of `ktest` starts that says whether the buffers were cleared.
const TESTED: &str = "ktest: untrusted programs tested, and ";

/// What the last line of `ktest` ends with if it could not test untrusted programs.
const NOT_FORGETTING: &str = ", forgetting NOT TESTED (no protection)";

/// How long a boot of `ktest` may take before it counts as a hang. The slowest one, a debug
/// build with an IOMMU, takes about 50 seconds if this computer is busy.
const TIME_LIMIT: Duration = Duration::from_secs(120);

/// How long the whole system may take. In a debug build, each Page that a program uses for
/// the first time takes about a thousandth of a second, and `init` uses all of them twice. That is
/// about four minutes in all, and more if this computer is busy.
const SYSTEM_TIME_LIMIT: Duration = Duration::from_secs(600);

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

/// How a line of `ktest` starts that says which line the kernel must print soon after it.
const ANNOUNCED: &str = "ktest: expect ";

/// The lines of `ktest` before and after it lets a device try 200 times what it may not do.
const FLOOD: [&str; 2] = [
    "ktest: many blocked accesses",
    "ktest: end of the blocked accesses",
];

/// How many lines about these the kernel may print. One more counts the others. QEMU's IOMMU of
/// Intel has room for only one report at a time, so there it can be fewer, without a count.
const FLOOD_LINES: usize = 10;

/// What limits the devices of the virtual computer.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum, Debug)]
pub enum Iommu {
    /// Nothing, so each can write to all RAM.
    None,
    /// An IOMMU of AMD.
    Amd,
    /// An IOMMU of Intel.
    Intel,
    /// An IOMMU of Intel without "Snoop Control". The kernel lets nobody connect a device behind
    /// it, so also the disk stays blocked.
    IntelWithoutSnoop,
}

impl Iommu {
    /// Returns the value of QEMU's option `-M` for this kind of computer.
    fn machine(self, machine: &str, cpu: Cpu) -> String {
        // With hardware virtualisation, Linux imitates the interrupt controllers, unless this
        // says that QEMU does it. Then interrupts would go around QEMU's IOMMU.
        if self != Self::None && cpu == Cpu::Host {
            format!("{machine},kernel-irqchip=split")
        } else {
            machine.to_owned()
        }
    }

    /// Returns the arguments that add it. They must come before all other devices.
    const fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::None => &[],
            Self::Amd => &["-device", "amd-iommu,dma-remap=on,intremap=on"],
            // Without `eim`, it could not send interrupts to an x2APIC, which the kernel uses.
            // QEMU leaves that out by default if it imitates the interrupt controllers itself.
            Self::Intel => &[
                "-device",
                "intel-iommu,intremap=on,eim=on,aw-bits=48,snoop-control=on",
            ],
            Self::IntelWithoutSnoop => &[
                "-device",
                "intel-iommu,intremap=on,eim=on,aw-bits=48,snoop-control=off",
            ],
        }
    }

    /// Returns what the kernel prints at boot if this limits devices.
    pub const fn report(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Amd => Some("hyle: 1 IOMMU of AMD limits devices"),
            Self::Intel | Self::IntelWithoutSnoop => Some("hyle: 1 IOMMU of Intel limits devices"),
        }
    }

    /// Returns how the last line of `ktest` ends.
    const fn end_of_ktest(self) -> &'static str {
        match self {
            Self::None => "passed without an IOMMU",
            Self::Amd => "passed with an IOMMU of AMD",
            Self::Intel => "passed with an IOMMU of Intel",
            Self::IntelWithoutSnoop => "passed with an IOMMU of Intel that refuses all devices",
        }
    }

    /// Returns the settings of a disk or network card, so that its accesses go through this.
    const fn of_disk(self) -> &'static str {
        match self {
            Self::None => "",
            // Without the second one, QEMU stops with an error as soon as the disk is used.
            _ => ",iommu_platform=on,ioeventfd=off",
        }
    }
}

/// The computer on which a program is booted.
#[derive(Clone, Copy)]
pub struct Computer {
    /// What starts the bootloader.
    pub firmware: Firmware,
    /// The value of QEMU's option `-M`.
    machine: &'static str,
    /// The processor.
    cpu: Cpu,
    /// How much RAM it has, as QEMU wants it.
    ram: &'static str,
    /// What limits its devices.
    pub iommu: Iommu,
}

impl Computer {
    /// Returns the arguments for QEMU that add the devices for tests, and the IOMMU before them.
    fn devices(self) -> Vec<&'static str> {
        let edu = match self.iommu {
            Iommu::None => "edu",
            // Without the mask, it would use only the lower 28 bits of an address.
            _ => "edu,dma_mask=0xffffffffffffffff",
        };
        [
            self.iommu.arguments(),
            &["-device", TEST_EXIT, "-device", edu],
        ]
        .concat()
    }
}

/// The device with which the kernel ends QEMU.
const TEST_EXIT: &str = "isa-debug-exit,iobase=0xf4,iosize=0x04";

/// What a line of the root program starts with that says how `init` has ended.
const INIT_ENDED: &str = "root: init ended";

/// The line that the root program prints if `init` has ended with 0.
const INIT_PASSED: &str = "root: init ended with code 0";

/// The number of `init` as a program.
const INIT: u64 = 1;

/// What programs other than `init` must print in the whole system, in this order, and nothing
/// else. The log server puts the number of the program in front of each line. Lines with the
/// same letter here come from one program, and all others from different ones.
///
/// The programs cannot see the serial port, so only this shows whether lines mix, and whether
/// the log server ends those that nobody ends.
const LINES: [(char, &str); 5] = [
    // Printed between the two parts of the next line.
    ('a', "lines: hello"),
    ('b', "lines: one, two"),
    // Its program has ended without ending the line.
    ('c', "lines: bye"),
    // The log server is started again between these two.
    ('d', "restart: before"),
    ('d', "restart: after"),
];

/// What a line of `init` starts with that says what it has checked.
const CHECKED: &str = "init: ok: ";

/// What a line of `init` starts with that says what this computer cannot test.
const NOT_TESTED: &str = "init: NOT TESTED: ";

/// The start of the last line of `init`. The number of lines with [`CHECKED`] follows.
const ALL_CHECKED: &str = "init: all checks passed: ";

/// How often `init` starts the log server again. Each time, there is an empty line, because a
/// new server first ends the line in which the old one may have ended.
const RESTARTS: usize = 2;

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
    /// Whether programs print through the log server, so that [`check_lines`] applies.
    has_log_server: bool,
}

/// The program that imitates a computer.
const QEMU: &str = "qemu-system-x86_64";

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
            let computer = Computer {
                firmware,
                ..pc(Image::KTEST, Cpu::Max)
            };
            boot(1, Image::KTEST, build, computer)
                .map_err(|reason| format!("{} build, {name}: {reason}", build.name()))?;
        }
        for iommu in [Iommu::Amd, Iommu::Intel, Iommu::IntelWithoutSnoop] {
            let computer = Computer {
                iommu,
                ..pc(Image::KTEST, Cpu::Max)
            };
            boot(1, Image::KTEST, build, computer).map_err(|reason| {
                let end = iommu.end_of_ktest();
                format!("{} build, should have {end}: {reason}", build.name())
            })?;
        }
        boot_system(build).map_err(|reason| {
            format!("{} build, test of the root program: {reason}", build.name())
        })?;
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
    let host = boot_on_host()?;

    let stopped = |program, start, end, cpu: Cpu, registers| {
        let expected = Expected {
            code: Some(FAILED),
            start,
            end,
            registers,
            has_log_server: false,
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
         IOMMUs of AMD and Intel, and one that refuses all devices, in both builds; without AVX and without XSAVE; {host}; {count} forbidden programs stopped; \
         the test of the root program in both builds"
    ))
}

/// Boots `ktest` in both builds on this computer's processor. Only there can untrusted programs
/// be tested, and AVX-512 and a steady clock, as far as this processor has them. Returns what was
/// tested and what was not.
fn boot_on_host() -> Result<String> {
    if !has_kvm() {
        return Ok(
            "this computer's processor NOT TESTED (/dev/kvm cannot be used), so neither AVX-512, \
             nor a steady clock, nor the forgetting for untrusted programs"
                .to_owned(),
        );
    }
    let ktest = Image::KTEST;
    let missing = missing_for_avx_512();
    let registers = missing.is_none().then_some(AVX_512);
    let mut protection = String::new();
    for build in [Build::Debug, Build::Release] {
        let iso = build_iso(ktest, build)?;
        boot_once(&iso, pc(ktest, Cpu::Host), &ktest.passes(registers)).map_err(|reason| {
            let name = build.name();
            format!("{name} build, on this computer's processor: {reason}")
        })?;
        protection = match reason_against(&read_serial(&serial_log()?)) {
            None => "with untrusted programs".to_owned(),
            Some(reason) => format!("the forgetting for untrusted programs NOT TESTED ({reason})"),
        };
    }
    let avx_512 = missing.map_or_else(
        || "with AVX-512".to_owned(),
        |reason| format!("AVX-512 NOT TESTED ({reason})"),
    );
    Ok(format!(
        "on this computer's processor in both builds: {avx_512}, {protection}"
    ))
}

/// Returns why the kernel cannot protect others from untrusted programs, if it says so. `text`
/// is all that it has printed.
fn reason_against(text: &str) -> Option<&str> {
    text.lines()
        .find_map(|line| line.trim_end().strip_prefix(NOT_PROTECTED))
}

/// Checks that `ktest` has tested untrusted programs if the kernel allows them, and that both say
/// the same about the buffers. The kernel alone knows whether this processor needs that.
/// `last` is the last line of `ktest`.
fn check_forgetting(text: &str, last: &str) -> Result {
    let of_kernel = text.lines().find_map(|line| line.strip_prefix(PROTECTED));
    let of_ktest = text.lines().find_map(|line| line.strip_prefix(TESTED));
    let was_tested = !last.ends_with(NOT_FORGETTING);
    match (of_kernel, reason_against(text)) {
        (Some(kernel), None) if was_tested && of_ktest == Some(kernel) => Ok(()),
        (None, Some(_)) if !was_tested && of_ktest.is_none() => Ok(()),
        (kernel, reason) => Err(format!(
            "the kernel says {:?} about untrusted programs, and `ktest` says {of_ktest:?}, \
             and at the end {last:?}",
            kernel.or(reason)
        )),
    }
}

/// Boots the test of the root program, and once more on this computer's processor if we may use it.
/// Only there can it try AVX-512 and untrusted programs.
fn boot_system(build: Build) -> Result {
    boot(1, Image::SystemTest, build, pc(Image::SystemTest, Cpu::Max))?;
    if has_kvm() {
        let _lock = lock()?;
        let iso = build_iso(Image::SystemTest, build)?;
        let registers = missing_for_avx_512().is_none().then_some(AVX_512);
        boot_once(
            &iso,
            pc(Image::SystemTest, Cpu::Host),
            &Image::SystemTest.passes(registers),
        )
        .map_err(|reason| format!("on this computer's processor: {reason}"))?;
    }
    Ok(())
}

/// Returns an ordinary PC with this processor, for this image.
pub const fn pc(image: Image, cpu: Cpu) -> Computer {
    Computer {
        firmware: Firmware::Bios,
        machine: PC,
        cpu,
        ram: image.ram(cpu),
        iommu: Iommu::None,
    }
}

/// Returns what this computer lacks to test AVX-512, or `None` if it can. QEMU cannot
/// imitate these registers, so the processor must have them.
fn missing_for_avx_512() -> Option<&'static str> {
    if !has_kvm() {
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
/// folder of its own. It keeps the old name of the system, because worktrees from
/// before the change of the name use it too.
fn lock() -> Result<File> {
    let folder = env::var_os("XDG_RUNTIME_DIR").map_or_else(env::temp_dir, PathBuf::from);
    let path = folder.join("locos-qemu.lock");
    let lock = File::create(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    lock.try_lock()
        .map_err(|_| "another Hyle VM is running; only one may run at a time".to_owned())?;
    Ok(lock)
}

/// Builds the image and boots it `times` times, one after another.
///
/// # Errors
/// Fails on the first boot that does not report success, or if another VM of
/// ours is running.
pub fn boot(times: u32, image: Image, build: Build, computer: Computer) -> Result<String> {
    if times == 0 {
        return Err("asked for 0 boots, which would prove nothing".to_owned());
    }
    let _lock = lock()?;
    let iso = build_iso(image, build)?;
    let mut expected = image.passes(computer.cpu.report());
    if image == Image::KTEST {
        computer.iommu.end_of_ktest().clone_into(&mut expected.end);
    }
    let start = Instant::now();
    for run in 1..=times {
        boot_once(&iso, computer, &expected)
            .map_err(|reason| format!("boot {run} of {times}: {reason}"))?;
    }
    let average =
        start.elapsed().as_secs_f32() / f32::from(u16::try_from(times).unwrap_or(u16::MAX));
    Ok(format!("boots passed: {times}, {average:.1}s each"))
}

/// Builds the image with this program of `ktest`, boots it once on this computer's own processor,
/// and returns what the serial port has printed.
///
/// # Errors
/// Fails if the program does not report success, or if another VM of ours is running.
pub fn output_of(program: &'static str) -> Result<String> {
    let _lock = lock()?;
    let image = Image::Ktest(program);
    let iso = build_iso(image, Build::Release)?;
    boot_once(&iso, pc(image, Cpu::Host), &image.passes(None))?;
    serial_log().map(|log| read_serial(&log))
}

/// Returns the names and the files of all programs in the whole system, as they were built last.
///
/// # Errors
/// Fails if one cannot be read.
pub fn programs(build: Build) -> Result<Vec<(&'static str, Vec<u8>)>> {
    let folder = root()
        .join("target")
        .join(PROGRAM_TARGET)
        .join(build.name());
    let tools = TOOLS.iter().map(|tool| (*tool, *tool));
    [(ROOT, ROOT)]
        .into_iter()
        .chain(FILES)
        .chain(tools)
        .map(|(name, program)| {
            let path = folder.join(program);
            let file = fs::read(&path);
            let file = file.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            Ok((name, file))
        })
        .collect()
}

/// A virtual computer with the whole system that goes on until it is dropped.
pub struct Machine {
    /// QEMU.
    vm: Child,
    /// Keeps other VMs of ours from running.
    _lock: File,
}

impl Machine {
    /// Builds the image, and turns on a computer without a window. QEMU opens a control socket at
    /// each of `sockets`.
    ///
    /// # Errors
    /// Fails if something cannot be built or started, or if another VM of ours is running.
    pub fn start(
        image: Image,
        build: Build,
        sockets: &[&Path],
        iommu: Iommu,
        disks: &[Disk],
    ) -> Result<Self> {
        let lock = lock()?;
        let iso = build_iso(image, build)?;
        let mut boot = vec!["-cdrom".to_owned(), iso.display().to_string()];
        boot.extend(disk_arguments(disks, iommu));
        // Otherwise the firmware first looks for a system on these disks.
        boot.extend(["-boot", "d"].map(str::to_owned));
        Self::turn_on(lock, sockets, iommu, image.ram(Cpu::Host), true, &boot)
    }

    /// Turns on a computer that starts from this disc. `devices` are more arguments for QEMU.
    ///
    /// # Errors
    /// Fails if QEMU does not start.
    pub fn start_from_disc(
        iso: &Path,
        socket: &Path,
        iommu: Iommu,
        disks: &[Disk],
        devices: &[&str],
    ) -> Result<Self> {
        let lock = lock()?;
        let mut boot = vec!["-cdrom".to_owned(), iso.display().to_string()];
        boot.extend(disk_arguments(disks, iommu));
        boot.extend(devices.iter().map(|&argument| argument.to_owned()));
        boot.extend(["-boot", "d"].map(str::to_owned));
        Self::turn_on(lock, &[socket], iommu, "2G", true, &boot)
    }

    /// Turns on a computer with UEFI and without a disc, so it starts from the first of these
    /// disks on which the firmware finds a bootloader.
    ///
    /// # Errors
    /// Fails if QEMU does not start.
    pub fn start_from_disk(socket: &Path, iommu: Iommu, disks: &[Disk]) -> Result<Self> {
        let lock = lock()?;
        let mut boot = disk_arguments(disks, iommu);
        // Otherwise the firmware first looks for a system in the network.
        boot.extend(["-nic", "none"].map(str::to_owned));
        boot.extend(firmware_arguments(Firmware::Uefi)?);
        // A memory for its settings, as in every real computer. Without it, this firmware puts a
        // file `NvVars` into the EFI partition, and nobody could tell that from a mistake of Hyle.
        let settings = work_dir()?.join("firmware-settings.fd");
        copy(&fetch_ovmf()?.join("x64/vars.fd"), &settings)?;
        let file = settings.display().to_string().replace(',', ",,");
        boot.extend([
            "-drive".to_owned(),
            format!("if=pflash,format=raw,file={file}"),
        ]);
        Self::turn_on(lock, &[socket], iommu, "2G", true, &boot)
    }

    /// Turns on a computer with UEFI and without a window, which starts from a folder. The folder
    /// looks to it like a disk with one partition. Nothing in it changes.
    ///
    /// # Errors
    /// Fails if QEMU does not start, or if another VM of ours is running.
    pub fn start_from_folder(folder: &Path, socket: &Path) -> Result<Self> {
        let lock = lock()?;
        let file = folder.display().to_string().replace(',', ",,");
        let mut boot = vec![
            "-drive".to_owned(),
            format!("if=none,id=folder,format=raw,snapshot=on,file=fat:{file}"),
            "-device".to_owned(),
            "ide-hd,drive=folder".to_owned(),
            // Otherwise the firmware first looks for a system in the network.
            "-nic".to_owned(),
            "none".to_owned(),
        ];
        boot.extend(firmware_arguments(Firmware::Uefi)?);
        Self::turn_on(lock, &[socket], Iommu::Amd, "2G", true, &boot)
    }

    /// Turns on a computer whose kernel stops at a place of the boot, which `kernel/src/places.rs`
    /// lists. When the kernel ends QEMU, the computer stands still, so its screen can still be
    /// looked at. Only a kernel with the feature `testing` looks at `place`, as the one of
    /// [`Image::KTEST`].
    ///
    /// # Errors
    /// Fails if QEMU does not start, or if another VM of ours is running.
    pub fn start_to_stop(
        files: &Built,
        place: &str,
        firmware: Firmware,
        look: Look,
        socket: &Path,
    ) -> Result<Self> {
        let lock = lock()?;
        let iso = make_iso("hyle-stop", files, &format!("    cmdline: stop={place}\n"))?;
        let mut boot: Vec<String> = ["-no-shutdown", "-device", TEST_EXIT, "-cdrom"]
            .map(str::to_owned)
            .into();
        boot.push(iso.display().to_string());
        boot.extend(firmware_arguments(firmware)?);
        if look == Look::Laptop {
            let screen = "VGA,edid=on,xres=1920,yres=1200";
            boot.extend(["-vga", "none", "-device", screen].map(str::to_owned));
        }
        let has_serial = look == Look::Usual;
        Self::turn_on(lock, &[socket], Iommu::Amd, "512M", has_serial, &boot)
    }

    /// Starts QEMU with the arguments that say from what it boots.
    fn turn_on(
        lock: File,
        sockets: &[&Path],
        iommu: Iommu,
        ram: &str,
        has_serial: bool,
        boot: &[String],
    ) -> Result<Self> {
        let cpu = if has_kvm() { Cpu::Host } else { Cpu::Max };
        let mut qemu = memory_limited(QEMU);
        // An old log would be mistaken for a new one.
        let _ = fs::remove_file(serial_log()?);
        for socket in sockets {
            // An old one would let nobody in.
            let _ = fs::remove_file(socket);
            qemu.arg("-qmp")
                .arg(format!("unix:{},server=on,wait=off", socket.display()));
        }
        qemu.args(["-M", &iommu.machine(PC, cpu)])
            .args(cpu.arguments())
            .args(iommu.arguments())
            .args(["-m", ram])
            .args(["-display", "none"])
            .arg("-serial")
            .arg(if has_serial {
                format!("file:{}", serial_log()?.display())
            } else {
                "none".to_owned()
            })
            .args(boot);
        let vm = qemu
            .spawn()
            .map_err(|e| format!("cannot start QEMU: {e}"))?;
        Ok(Self { vm, _lock: lock })
    }

    /// Returns whether the computer has switched itself off.
    ///
    /// # Errors
    /// Fails if the system does not say it, or if QEMU has ended with an error.
    pub fn is_off(&mut self) -> Result<bool> {
        match self.vm.try_wait() {
            Ok(None) => Ok(false),
            Ok(Some(status)) if status.success() => Ok(true),
            Ok(Some(status)) => Err(format!("QEMU {status}")),
            Err(e) => Err(format!("cannot ask for QEMU: {e}")),
        }
    }

    /// Returns what the serial port has printed until now.
    ///
    /// # Errors
    /// Fails if there is no folder for logs.
    pub fn serial(&self) -> Result<String> {
        serial_log().map(|log| read_serial(&log))
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        // Both can fail only if QEMU has already gone.
        let _ = self.vm.kill();
        let _ = self.vm.wait();
    }
}

/// Returns where the output of the serial port goes.
fn serial_log() -> Result<PathBuf> {
    Ok(work_dir()?.join("serial.log"))
}

/// Builds the whole system and opens it in a window, until somebody closes that. What the log
/// server prints appears here.
///
/// # Errors
/// Fails if something cannot be built or started, or if another VM of ours is running.
pub fn open_window(
    image: Image,
    firmware: Firmware,
    build: Build,
    iommu: Iommu,
    devices: Devices,
) -> Result {
    let _lock = lock()?;
    let iso = if devices.is_nvme {
        let line = format!("disk.partition = {PARTITION}\n");
        let files = build_files_with(image, build, &line)?;
        make_iso(
            &format!("{}-nvme-{}", image.name(), build.name()),
            &files,
            "",
        )?
    } else {
        build_iso(image, build)?
    };
    let cpu = if has_kvm() { Cpu::Host } else { Cpu::Max };
    let mut qemu = memory_limited(QEMU);
    qemu.args(["-M", &iommu.machine(PC, cpu)])
        .args(cpu.arguments())
        .args(iommu.arguments())
        .args(["-m", image.ram(cpu)])
        .args(["-name", "Hyle"])
        .args(["-serial", "stdio"])
        .arg("-cdrom")
        .arg(&iso);
    if let Some(path) = devices.disk {
        let disk = Disk {
            path,
            slot: Slot::FirstBus,
            kind: if devices.is_nvme {
                Kind::Nvme { sector: 512 }
            } else {
                Kind::Virtio
            },
        };
        qemu.args(disk_arguments(&[disk], iommu))
            .args(["-boot", "d"]);
    }
    qemu.args(devices.on_usb());
    if devices.has_network {
        qemu.args(card_arguments("user", iommu));
    } else {
        qemu.args(cable_arguments(None, iommu));
    }
    qemu.args(firmware_arguments(firmware)?);
    let status = qemu
        .status()
        .map_err(|e| format!("cannot start QEMU: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("QEMU {status}"))
    }
}

/// What the user's computer has.
#[derive(Clone, Copy, Debug)]
pub struct Devices<'a> {
    /// The file with the contents of the disk.
    pub disk: Option<&'a Path>,
    /// The disk is one for NVMe, and has partitions.
    pub is_nvme: bool,
    /// The keyboard is on USB, and there is no other.
    pub usb_keyboard: bool,
    /// The file with the contents of a USB stick.
    pub stick: Option<&'a Path>,
    /// There is a network card, and QEMU connects it with the network of this computer.
    pub has_network: bool,
}

impl Devices<'_> {
    /// Returns the arguments for QEMU that add everything on USB.
    fn on_usb(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if self.usb_keyboard || self.stick.is_some() {
            arguments.extend(["-device", "qemu-xhci,id=usb"]);
        }
        if self.usb_keyboard {
            arguments.extend(["-machine", "i8042=off", "-device", "usb-kbd,bus=usb.0"]);
        }
        let mut arguments: Vec<String> = arguments.into_iter().map(str::to_owned).collect();
        if let Some(path) = self.stick {
            // A comma would end the name of the file.
            let file = path.display().to_string().replace(',', ",,");
            arguments.extend([
                "-drive".to_owned(),
                format!("if=none,id=stick,format=raw,file={file}"),
                "-device".to_owned(),
                "usb-storage,bus=usb.0,drive=stick".to_owned(),
            ]);
        }
        arguments
    }
}

/// What a computer that is about to stop shows, and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// QEMU's usual screen, and a serial port.
    Usual,
    /// 1,920 × 1,200 pixels and no serial port, as in the laptop that Hyle shall start on.
    Laptop,
}

/// A disk of the virtual computer.
#[derive(Clone, Copy, Debug)]
pub struct Disk<'a> {
    /// The file with its contents.
    pub path: &'a Path,
    /// Where it is.
    pub slot: Slot,
    /// How the computer speaks with it.
    pub kind: Kind,
}

/// How a computer speaks with a disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// As with most disks of virtual computers.
    Virtio,
    /// As with the disks of today's laptops.
    Nvme {
        /// How many bytes a sector has: 512 or 4,096.
        sector: u64,
    },
    /// As a stick on USB. The first one makes the controller `usb` too.
    Usb {
        /// How many bytes a sector has.
        sector: u64,
    },
}

/// The cable between the network card of the virtual computer and a part of the test. Each packet
/// is one message between two sockets.
#[derive(Clone, Copy, Debug)]
pub struct Cable<'a> {
    /// The socket of the other end.
    pub far: &'a Path,
    /// The socket that QEMU makes.
    pub hyle: &'a Path,
}

/// Returns the arguments for QEMU that add a network card at this cable, or that leave out every card.
pub fn cable_arguments(cable: Option<Cable>, iommu: Iommu) -> Vec<String> {
    let Some(Cable { far, hyle }) = cable else {
        return ["-nic", "none"].map(str::to_owned).into();
    };
    // A comma would end the name of the file.
    let name = |path: &Path| path.display().to_string().replace(',', ",,");
    let (hyle, far) = (name(hyle), name(far));
    let local = format!("local.type=unix,local.path={hyle}");
    let remote = format!("remote.type=unix,remote.path={far}");
    card_arguments(&format!("dgram,{local},{remote}"), iommu)
}

/// Returns the arguments for QEMU that add a network card, and this at the other end of its cable.
pub fn card_arguments(other_end: &str, iommu: Iommu) -> Vec<String> {
    // Without a file for the firmware, nobody else uses the card first.
    let card =
        "virtio-net-pci,id=card,netdev=cable,disable-legacy=on,mac=52:54:00:12:34:56,romfile=";
    vec![
        "-netdev".to_owned(),
        format!("{other_end},id=cable"),
        "-device".to_owned(),
        format!("{card}{}", iommu.of_disk()),
    ]
}

/// Where the disk is in the virtual computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Directly on the first bus.
    FirstBus,
    /// Behind a bridge, on a bus of its own, as in most real computers.
    BehindBridge,
}

/// Returns the arguments for QEMU that put a disk into the computer.
fn disk_arguments(disks: &[Disk], iommu: Iommu) -> Vec<String> {
    let mut arguments = Vec::new();
    for (index, disk) in disks.iter().enumerate() {
        // A comma would end the name of the file.
        let file = disk.path.display().to_string().replace(',', ",,");
        if let Kind::Usb { sector } = disk.kind {
            if !disks[..index]
                .iter()
                .any(|disk| matches!(disk.kind, Kind::Usb { .. }))
            {
                arguments.extend(["-device", "qemu-xhci,id=usb"].map(str::to_owned));
            }
            // A node stays when the stick is pulled out, so that it can come back.
            arguments.extend([
                "-blockdev".to_owned(),
                format!("driver=raw,node-name=disk{index},file.driver=file,file.filename={file}"),
                "-device".to_owned(),
                format!(
                    "usb-storage,id=disk{index}-stick,bus=usb.0,port={},drive=disk{index},\
                     logical_block_size={sector},physical_block_size={sector}",
                    index + 1
                ),
            ]);
            continue;
        }
        arguments.push("-drive".to_owned());
        arguments.push(format!("if=none,id=disk{index},format=raw,file={file}"));
        let bus = match disk.slot {
            Slot::FirstBus => String::new(),
            Slot::BehindBridge => {
                arguments.push("-device".to_owned());
                // Each bridge needs a number of its own.
                arguments.push(format!("pcie-root-port,id=bridge{index},chassis={index}"));
                format!(",bus=bridge{index}")
            }
        };
        let device = match disk.kind {
            Kind::Virtio => format!("virtio-blk-pci,disable-legacy=on{}", iommu.of_disk()),
            Kind::Nvme { sector } => format!(
                "nvme,serial=disk{index},logical_block_size={sector},physical_block_size={sector}"
            ),
            // That is above.
            Kind::Usb { .. } => continue,
        };
        arguments.push("-device".to_owned());
        arguments.push(format!("{device},drive=disk{index}{bus}"));
    }
    arguments
}

/// Reports whether this computer lets us use hardware virtualisation.
pub fn has_kvm() -> bool {
    let kvm = File::options().read(true).write(true).open("/dev/kvm");
    kvm.is_ok()
}

/// Returns the arguments for QEMU that choose the firmware.
fn firmware_arguments(firmware: Firmware) -> Result<Vec<String>> {
    if firmware == Firmware::Bios {
        return Ok(Vec::new());
    }
    let code = fetch_ovmf()?.join("x64/code.fd");
    Ok(vec![
        "-drive".to_owned(),
        format!("if=pflash,format=raw,readonly=on,file={}", code.display()),
    ])
}

/// Boots the image once. Only [`Cpu::Host`] uses hardware virtualisation.
fn boot_once(iso: &Path, computer: Computer, expected: &Expected) -> Result {
    let serial = serial_log()?;
    // An old log must not be mistaken for output of this boot.
    let _ = fs::remove_file(&serial);
    let mut qemu = memory_limited(QEMU);
    qemu.args([
        "-M",
        &computer.iommu.machine(computer.machine, computer.cpu),
    ])
    .args(computer.cpu.arguments())
    .args(["-m", computer.ram])
    .args(["-display", "none", "-no-reboot"])
    .args(computer.devices())
    .arg("-serial")
    .arg(format!("file:{}", serial.display()))
    .arg("-cdrom")
    .arg(iso);
    qemu.args(firmware_arguments(computer.firmware)?);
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
    let is_expected = |line: &&str| {
        let end = line.strip_suffix(NOT_FORGETTING).unwrap_or(line);
        line.starts_with(expected.start) && end.ends_with(&expected.end)
    };
    let code = status.and_then(|status| status.code());
    let is_code_right = expected.code.is_none() || code == expected.code;
    if is_code_right && let Some(last) = text.lines().find(is_expected) {
        if expected.has_log_server {
            check_lines(&text)
                .map_err(|reason| format!("{reason} (serial log: {})", serial.display()))?;
        }
        if expected.end == computer.iommu.end_of_ktest() {
            check_blocked(&text, computer.iommu)
                .and_then(|()| check_forgetting(&text, last))
                .map_err(|reason| format!("{reason} (serial log: {})", serial.display()))?;
        }
        let clock = computer.cpu.clock();
        let mut clocks = text.lines().filter(|line| line.starts_with(CLOCK));
        if !clocks.any(|line| line.ends_with(clock)) {
            return Err(format!(
                "the clock should have been {clock} (serial log: {})",
                serial.display()
            ));
        }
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

/// Checks what the kernel has printed about an IOMMU and about what it has blocked. `ktest`
/// cannot see that.
///
/// The kernel prints whole lines, but perhaps in the middle of one of `ktest`. So only the
/// end of a line counts. `ktest` prints the lines of [`FLOOD`] when the kernel is silent.
fn check_blocked(text: &str, iommu: Iommu) -> Result {
    let Some(report) = iommu.report() else {
        return Ok(());
    };
    if !text.lines().any(|line| line == report) {
        return Err(format!("missing: {report}"));
    }
    let mut lines = text.lines();
    let mut announced = 0;
    while let Some(line) = lines.next() {
        if let Some(expected) = line.strip_prefix(ANNOUNCED) {
            announced += 1;
            if !lines.clone().any(|line| line.ends_with(expected)) {
                return Err(format!("missing: {expected}"));
            }
        }
    }
    if announced == 0 {
        return Err(format!("missing: {ANNOUNCED}"));
    }
    let [start, end] = FLOOD;
    let flood: Vec<_> = text
        .lines()
        .skip_while(|line| *line != start)
        .skip(1)
        .take_while(|line| *line != end)
        .collect();
    let is_count = |line: &str| line.starts_with("blocked: at least ");
    let is_blocked = |line: &&str| line.starts_with("blocked: device ");
    if iommu != Iommu::Amd {
        return if (1..=FLOOD_LINES).contains(&flood.len()) && flood.iter().all(is_blocked) {
            Ok(())
        } else {
            Err(format!(
                "after many blocked accesses, there should be 1 to {FLOOD_LINES} lines: {flood:?}"
            ))
        };
    }
    match flood.split_last() {
        Some((last, others))
            if is_count(last) && others.len() == FLOOD_LINES && others.iter().all(is_blocked) =>
        {
            Ok(())
        }
        _ => Err(format!(
            "after many blocked accesses, there should be {FLOOD_LINES} lines and a count: \
             {flood:?}"
        )),
    }
}

/// Checks everything that the serial port has printed in the whole system.
///
/// From the first line of a program on, each line must be a whole one: of `init`, one of
/// [`LINES`], of the kernel or of the root program.
///
/// **The kernel and the root program write without the log server,** so they could write into
/// the middle of a line. In this run, they do so only after a mistake, and then the check may
/// fail. The root program prints once more when `init` has ended. By then, the last line of
/// `init` is complete, because the log server answers only after that. The kernel prints
/// nothing after the boot but errors, and that an interrupt has come which nobody expects. All
/// of those are turned off here.
fn check_lines(text: &str) -> Result {
    // No check in `init` causes one on purpose.
    if let Some(error) = text.lines().find(|line| line.contains("ERROR")) {
        return Err(error.to_owned());
    }
    if text.contains(LOST) {
        return Err(format!("printed without a log server: {LOST}"));
    }
    let mut printed = Vec::new();
    let mut empty = 0;
    // What the bootloader prints before does not matter.
    let lines = text.lines().skip_while(|line| numbered(line).is_none());
    for line in lines {
        match numbered(line) {
            Some((_, text)) if has_number(text) => return Err(format!("mixed lines: {line}")),
            Some(line) => printed.push(line),
            None if line.is_empty() => empty += 1,
            None if line.starts_with("hyle: ") || line.starts_with("root: ") => {}
            None => return Err(format!("not a whole line of anybody: {line}")),
        }
    }
    if empty != RESTARTS {
        return Err(format!("{empty} empty lines instead of {RESTARTS}"));
    }
    let (init, others): (Vec<_>, Vec<_>) =
        printed.into_iter().partition(|(number, _)| *number == INIT);
    check_init(&init)?;
    check_others(&others)
}

/// Checks the lines of `init`: the last one says how many checks there were.
fn check_init(lines: &[(u64, &str)]) -> Result {
    let mut seen = BTreeSet::new();
    let mut checked = 0;
    let mut end = None;
    for (_, line) in lines {
        if let Some(line) = end {
            return Err(format!("init has printed more after: {line}"));
        }
        if !seen.insert(line) {
            return Err(format!("init has printed twice: {line}"));
        }
        if line.starts_with(CHECKED) {
            checked += 1;
        } else if line.starts_with(ALL_CHECKED) {
            end = Some(line);
        } else if !line.starts_with(NOT_TESTED) {
            return Err(format!("not a whole line of init: {line}"));
        }
    }
    match end {
        Some(line) if **line == format!("{ALL_CHECKED}{checked}") => Ok(()),
        Some(line) => Err(format!("{checked} lines with \"{CHECKED}\", but: {line}")),
        None => Err(format!("missing: {ALL_CHECKED}")),
    }
}

/// Checks that all other programs have printed [`LINES`].
fn check_others(lines: &[(u64, &str)]) -> Result {
    let found = lines.iter().map(|(_, text)| *text);
    if !found.eq(LINES.map(|(_, text)| text)) {
        return Err(format!("programs have printed something else: {lines:?}"));
    }
    let programs: Vec<_> = LINES.iter().map(|(letter, _)| letter).zip(lines).collect();
    for (letter, (number, _)) in &programs {
        for (other_letter, (other_number, _)) in &programs {
            if (letter == other_letter) != (number == other_number) {
                return Err(format!("lines of the wrong programs: {lines:?}"));
            }
        }
    }
    Ok(())
}

/// Returns the number of the program in a line of the log server, and what stands behind it.
fn numbered(line: &str) -> Option<(u64, &str)> {
    let (number, text) = line.strip_prefix('[')?.split_once("] ")?;
    let is_number = number.bytes().all(|byte| byte.is_ascii_digit());
    Some((number.parse().ok().filter(|_| is_number)?, text))
}

/// Returns whether the start of another line is within this text.
fn has_number(text: &str) -> bool {
    let mut places = text.match_indices('[');
    places.any(|(place, _)| text.get(place..).and_then(numbered).is_some())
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

/// Describes a call to `program` that the system stops if it uses over 4 GB of
/// memory, and that comes before other work of the user, such as builds. QEMU needs only one
/// processor, and some tests measure time. Without a systemd user session, as in CI, there is
/// neither.
fn memory_limited(program: &str) -> Command {
    let limits = [
        "--user",
        "--scope",
        "--quiet",
        "-p",
        "MemoryMax=4G",
        // The usual weight is 100.
        "-p",
        "CPUWeight=5000",
    ];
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
    let hello: &[u8] = b"Hello, Hyle!";
    write_archive(&[("hello", hello), ("numbers", &numbers)])
}

/// The files in the archive of the system test: their names there, and those of the programs.
const TEST_FILES: [(&str, &str); 5] = [
    // The test takes the place of `init`.
    ("init", "system-test"),
    ("helper", "helper"),
    ("log-server", "log-server"),
    ("example-server", "example-server"),
    ("example-client", "example-client"),
];

/// The programs that `init` starts, and `init` itself.
const FILES: [(&str, &str); 19] = [
    ("init", "init"),
    ("log", "log-server"),
    ("clock", "clock-server"),
    ("pci", "pci-server"),
    ("disk", "disk-server"),
    ("nvme", "nvme-server"),
    ("stick", "stick-server"),
    ("stick-disk", "stick-disk-server"),
    ("usb", "usb-server"),
    ("virtio-net", "virtio-net-driver"),
    ("files", "files-server"),
    ("pipes", "pipes-server"),
    ("power", "power-server"),
    ("random", "random-server"),
    ("net", "net-server"),
    ("keyboard", "keyboard-server"),
    ("screen", "screen-server"),
    ("terminal", "terminal-server"),
    ("shell", "shell"),
];

/// The programs that `init` puts into `/bin`.
const TOOLS: [&str; 29] = [
    "cat", "clear", "cp", "crash", "date", "df", "echo", "edit", "fetch", "find", "free", "grep",
    "head", "host", "log", "ls", "mkdir", "mv", "net", "ping", "ps", "reboot", "rm", "shutdown",
    "sleep", "sort", "spin", "tail", "wc",
];

/// The file with the settings of the system, which goes into the archive.
pub const SETTINGS: &str = "user/init/system.conf";

/// A tool that tries what it may not do. Only the test of the whole system has it.
const PROBE: &str = "probe";

/// Returns the archive for an image with the root program. `built` is the folder with the
/// programs. `more_settings` goes to the end of `system.conf`.
fn files_for_system(image: Image, built: &Path, more_settings: &str) -> Result<Vec<u8>> {
    let mut names: Vec<(String, &str)> = Vec::new();
    let own = |(name, program): &(&str, &'static str)| ((*name).to_owned(), *program);
    if image == Image::SystemTest {
        names.extend(TEST_FILES.iter().map(own));
    } else {
        names.extend(FILES.iter().map(own));
        names.extend(TOOLS.map(|tool| (format!("bin/{tool}"), tool)));
    }
    if image == Image::SystemWithProbe {
        names.push((format!("bin/{PROBE}"), PROBE));
    }
    let mut files = Vec::new();
    for (name, program) in &names {
        let path = built.join(program);
        let file = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        files.push((name.as_str(), file));
    }
    if image != Image::SystemTest {
        let path = root().join(SETTINGS);
        let mut file =
            fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        file.extend_from_slice(more_settings.as_bytes());
        files.push(("system.conf", file));
    }
    let unix = match image {
        Image::SystemWithUnix => crate::unix::files(false)?,
        Image::SystemWithUnixTests => crate::unix::files(true)?,
        _ => Vec::new(),
    };
    let unix = unix
        .iter()
        .map(|(name, one)| (name.as_str(), one.contents()));
    let files = files
        .iter()
        .map(|(name, file)| (*name, Contents::File(file)));
    let files: Vec<(&str, Contents<'_>)> = files.chain(unix).collect();
    write_archive(&files)
}

/// Puts files into an archive.
fn write_archive<'a, C: Copy + Into<Contents<'a>>>(files: &[(&'a str, C)]) -> Result<Vec<u8>> {
    let fail = |e| format!("cannot write the archive: {e:?}");
    let mut archive = vec![0; archive::size(files).map_err(fail)?];
    archive::write(files, &mut archive).map_err(fail)?;
    Ok(archive)
}

/// What the bootloader loads.
pub struct Built {
    /// The file of the kernel.
    pub kernel: PathBuf,
    /// The file of the first program.
    pub first_program: PathBuf,
    /// The contents of the archive with all others.
    pub archive: Vec<u8>,
}

/// Builds the kernel and the programs.
///
/// # Errors
/// Fails if something cannot be built.
pub fn build_files(image: Image, build: Build) -> Result<Built> {
    build_files_with(image, build, "")
}

/// Does the same with these lines at the end of `system.conf`.
///
/// # Errors
/// Fails if something cannot be built.
pub fn build_files_with(image: Image, build: Build, more_settings: &str) -> Result<Built> {
    let mut kernel = command("cargo", &["build", "-p", "kernel"]);
    kernel.args(["--target", KERNEL_TARGET]).env(
        "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS",
        "-C relocation-model=static",
    );
    if image.tests_kernel() {
        kernel.args(["--features", "testing"]);
    }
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
        _ => build_programs(&["-p", package, "--features", "program"]),
    };
    let mut compile = vec![("kernel-build", kernel), ("first-program-build", first)];
    if !matches!(image, Image::Ktest(_)) {
        let mut others = build_programs(&PROGRAM_PACKAGES);
        if image == Image::SystemWithProbe {
            others.args([
                "--features",
                "terminal/testing,disk/testing,nvme/testing,usb/testing,net/testing,virtio-net/testing",
            ]);
        }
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

    let built = |triple| root().join("target").join(triple).join(build.name());
    let programs = built(PROGRAM_TARGET);
    Ok(Built {
        kernel: built(KERNEL_TARGET).join("kernel"),
        first_program: programs.join(first_program),
        archive: match image {
            Image::Ktest(_) => files_for_ktest()?,
            _ => files_for_system(image, &programs, more_settings)?,
        },
    })
}

impl Built {
    /// Replaces the archive by one without files, so that the root program finds no `init`.
    ///
    /// # Errors
    /// Fails if the archive cannot be written.
    pub fn without_init(mut self) -> Result<Self> {
        self.archive = write_archive::<Contents<'_>>(&[])?;
        Ok(self)
    }

    /// Copies the files into a folder, with the names from `kernel/limine.conf`.
    ///
    /// # Errors
    /// Fails if a file cannot be written.
    pub fn copy_to(&self, folder: &Path) -> Result {
        copy(&self.kernel, &folder.join("kernel.elf"))?;
        copy(&self.first_program, &folder.join("program.elf"))?;
        write(&folder.join("programs.archive"), &self.archive)
    }
}

/// Makes an empty folder. Leftovers from an earlier image would end up in the new one.
///
/// # Errors
/// Fails if it cannot be created.
pub fn empty_folder(path: &Path) -> Result {
    let _ = fs::remove_dir_all(path);
    fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

/// Builds the disc image of the whole system for real use, and returns where it is.
///
/// # Errors
/// Fails if something cannot be built.
pub fn system_iso() -> Result<PathBuf> {
    build_iso(Image::System, Build::Release)
}

/// Builds the kernel, the programs, and a disc image that boots through BIOS or UEFI.
///
/// # Errors
/// Fails if something cannot be built.
pub fn build_iso(image: Image, build: Build) -> Result<PathBuf> {
    let files = build_files(image, build)?;
    make_iso(&format!("{}-{}", image.name(), build.name()), &files, "")
}

/// Makes a disc image with these files that boots through BIOS or UEFI. `more` is added to the
/// settings of the bootloader for the kernel.
pub fn make_iso(name: &str, files: &Built, more: &str) -> Result<PathBuf> {
    let limine = fetch_limine()?;
    let disc = work_dir()?.join(format!("disc-{name}"));
    let boot = disc.join("boot/limine");
    empty_folder(&disc)?;
    empty_folder(&boot)?;
    files.copy_to(&disc.join("boot"))?;
    let path = root().join("kernel/limine.conf");
    let settings =
        fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let settings = format!("{}\n{more}", settings.trim_end());
    write(&boot.join("limine.conf"), settings.as_bytes())?;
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
///
/// # Errors
/// Fails if it cannot be downloaded.
pub fn fetch_limine() -> Result<PathBuf> {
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
///
/// # Errors
/// Fails if it cannot be downloaded, or is not the expected file.
pub fn fetch_ovmf() -> Result<PathBuf> {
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

/// Writes one file.
///
/// # Errors
/// Fails if the system does not allow it.
pub fn write(path: &Path, contents: &[u8]) -> Result {
    fs::write(path, contents).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Copies one file.
///
/// # Errors
/// Fails if the system does not allow it.
pub fn copy(from: &Path, to: &Path) -> Result {
    fs::copy(from, to)
        .map(drop)
        .map_err(|e| format!("cannot copy {}: {e}", from.display()))
}

#[cfg(test)]
mod tests {
    use archive::Archive;

    use super::{
        Computer, Cpu, Image, Iommu, NOT_FORGETTING, NOT_PROTECTED, PROTECTED, TESTED,
        check_blocked, check_forgetting, check_lines, files_for_ktest, has_steady_counter,
        init_has_ended, pc, reason_against,
    };

    #[test]
    fn a_steady_counter_needs_both_words() {
        let flags = |words| format!("model name : x\nflags\t\t: fpu {words} sse\n");
        assert!(has_steady_counter(&flags("constant_tsc nopl nonstop_tsc")));
        for words in [
            "",
            "constant_tsc",
            "nonstop_tsc",
            "constant_tsc nonstop_tsc_s3",
        ] {
            assert!(!has_steady_counter(&flags(words)), "{words}");
        }
    }

    #[test]
    fn the_iommu_comes_before_all_other_devices() {
        let kinds = [
            (Iommu::Amd, "amd-iommu,"),
            (Iommu::Intel, "intel-iommu,"),
            (Iommu::IntelWithoutSnoop, "intel-iommu,"),
        ];
        let kinds = kinds.map(|kind| [(Cpu::Max, kind), (Cpu::Host, kind)]);
        for (cpu, (iommu, start)) in kinds.into_iter().flatten() {
            let without = pc(Image::KTEST, cpu);
            let with = Computer { iommu, ..without };
            assert_eq!(without.iommu.machine("q35", cpu), "q35");
            assert!(!without.devices().iter().any(|word| word.contains("iommu")));
            assert!(with.devices()[1].starts_with(start));
            assert_eq!(with.devices().len(), without.devices().len() + 2);
            // Only with hardware virtualisation, interrupts could go around it.
            let is_split = with.iommu.machine("q35", cpu) == "q35,kernel-irqchip=split";
            assert_eq!(is_split, cpu == Cpu::Host);
        }
    }

    /// What the serial port prints if a computer has an IOMMU, and all is well.
    fn printed_with_iommu() -> String {
        let device = "blocked: device 00:04.0 access 0x";
        let flood: String = (0..10).map(|n| format!("{device}1000000{n}\n")).collect();
        format!(
            "bootloader\nhyle: 1 IOMMU of AMD limits devices\nktest: started\n\
             ktest: expect {device}1f37000\nktest: edu{device}1f37000\r\n reaches\n\
             ktest: many blocked accesses\n{flood}blocked: at least 190 more\n\
             ktest: end of the blocked accesses\nktest: passed with an IOMMU of AMD\n"
        )
    }

    /// There, each line says what the device wanted, and one report about many can be enough.
    #[test]
    fn what_an_iommu_of_intel_blocks_is_checked() {
        let device = "blocked: device 00:04.0 write 0x10000000\n";
        let printed = |flood: &str| {
            format!(
                "hyle: 1 IOMMU of Intel limits devices\nktest: expect {device}{device}\
                 ktest: many blocked accesses\n{flood}ktest: end of the blocked accesses\n"
            )
        };
        let both = [Iommu::Intel, Iommu::IntelWithoutSnoop];
        for iommu in both {
            for count in 1..=10 {
                assert_eq!(
                    check_blocked(&printed(&device.repeat(count)), iommu),
                    Ok(())
                );
            }
            for wrong in [
                "",
                "blocked: at least 3 more\n",
                "something\n",
                &device.repeat(11),
            ] {
                assert!(check_blocked(&printed(wrong), iommu).is_err(), "{wrong}");
            }
        }
        // The kernel must have used the kind that the computer has.
        assert!(check_blocked(&printed(device), Iommu::Amd).is_err());
        assert!(check_blocked(&printed_with_iommu(), Iommu::Intel).is_err());
    }

    /// A boot counts only if `ktest` has tested all that the kernel allows.
    #[test]
    fn what_ktest_says_about_untrusted_programs_is_checked() {
        let last = "ktest: passed without an IOMMU";
        let not_tested = format!("{last}{NOT_FORGETTING}");
        let refused = format!("{NOT_PROTECTED}unknown processor\n");
        assert_eq!(reason_against(&refused), Some("unknown processor"));
        assert!(check_forgetting(&refused, &not_tested).is_ok());
        assert!(check_forgetting(&refused, last).is_err());
        for buffers in ["buffers are cleared", "buffers need no clearing"] {
            let kernel = format!("{PROTECTED}{buffers}\n");
            assert_eq!(reason_against(&kernel), None);
            assert!(check_forgetting(&kernel, last).is_err());
            let both = format!("{kernel}{TESTED}{buffers}\n");
            assert!(check_forgetting(&both, last).is_ok());
            assert!(check_forgetting(&both, &not_tested).is_err());
            let other = format!("{kernel}{TESTED}buffers\n");
            assert!(check_forgetting(&other, last).is_err());
        }
        // The kernel must say something.
        assert!(check_forgetting("", last).is_err());
        assert!(check_forgetting("", &not_tested).is_err());
    }

    /// These lines are those of the specification.
    #[test]
    fn the_kernel_uses_the_lines_of_the_specification() {
        let page = include_str!("../../docs/spec/untrusted-programs.md");
        for line in [PROTECTED, NOT_PROTECTED] {
            assert!(page.contains(line), "{line}");
        }
    }

    /// `ktest` says what kind of computer it was, and one kind must not pass for another.
    #[test]
    fn each_kind_of_computer_ends_in_its_own_way() {
        let kinds = [
            Iommu::None,
            Iommu::Amd,
            Iommu::Intel,
            Iommu::IntelWithoutSnoop,
        ];
        for (index, one) in kinds.iter().enumerate() {
            for (other_index, other) in kinds.iter().enumerate() {
                let line = format!("ktest: {}", one.end_of_ktest());
                let is_accepted = line.ends_with(other.end_of_ktest());
                assert_eq!(is_accepted, index == other_index);
            }
        }
    }

    #[test]
    fn what_the_iommu_blocks_is_checked() {
        let printed = printed_with_iommu();
        assert_eq!(check_blocked(&printed, Iommu::Amd), Ok(()));
        for (from, to) in [
            // The kernel does not use the IOMMU.
            (
                "1 IOMMU of AMD limits devices",
                "devices are not limited: x",
            ),
            // Another address, and no line of the kernel at all.
            (
                "edublocked: device 00:04.0 access 0x1f37000",
                "edublocked: device 00:04.0 access 0x1f38000",
            ),
            ("edublocked: device 00:04.0 access 0x1f37000", "edu"),
            ("ktest: expect ", "ktest: "),
            // One line too few or too many, no count, and two.
            ("blocked: device 00:04.0 access 0x10000003\n", ""),
            (
                "blocked: at",
                "blocked: device 00:04.0 access 0x0\nblocked: at",
            ),
            ("blocked: at least 190 more\n", ""),
            ("blocked: at", "blocked: at least 3 more\nblocked: at"),
            // Something after the count.
            (
                "190 more\n",
                "190 more\nblocked: device 00:04.0 access 0x0\n",
            ),
            ("many blocked", "blocked"),
        ] {
            assert!(printed.contains(from), "{from}");
            let changed = printed.replace(from, to);
            assert!(check_blocked(&changed, Iommu::Amd).is_err(), "{to}");
        }
    }

    /// The test in `ktest` relies on these files.
    #[test]
    fn the_archive_holds_the_files_for_ktest() {
        let bytes = files_for_ktest().unwrap();
        let files: Vec<_> = Archive::new(&bytes).unwrap().files().collect();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0], ("hello", &b"Hello, Hyle!"[..]));
        let (name, numbers) = files[1];
        assert_eq!((name, numbers.len()), ("numbers", 10_000));
        assert!((0..10_000).all(|i| usize::from(numbers[i]) == i % 251));
    }

    /// What the serial port prints if all is well.
    const PRINTED: &str = "bootloader\nhyle: booted\nroot: 9 Pages of RAM are free\n\n\
        [1] init: ok: a\n[9] lines: hello\n[8] lines: one, two\n[10] lines: bye\n\
        [1] init: ok: b\n[20] restart: before\n\n[20] restart: after\r\n\
        [1] init: NOT TESTED: c\n[1] init: ok: d\n\n[1] init: ok: e\n\
        [1] init: all checks passed: 4\nroot: init ended with code 0\n";

    #[test]
    fn a_boot_without_mistakes_is_accepted() {
        assert_eq!(check_lines(PRINTED), Ok(()));
        // With AVX-512, everything can be tested. A whole line of the kernel does no harm.
        for (from, to) in [
            ("[1] init: NOT TESTED: c\n", ""),
            ("[9] lines", "hyle: something\n[9] lines"),
        ] {
            assert!(PRINTED.contains(from), "{from}");
            assert_eq!(check_lines(&PRINTED.replace(from, to)), Ok(()), "{to}");
        }
    }

    #[test]
    fn every_line_is_checked() {
        for (from, to) in [
            // Mixed, with and without the number of the second line.
            ("[8] lines: one, two", "[8] lines: one, [9] lines: hello"),
            ("[1] init: ok: a", "[1] init: o[9] k: a"),
            ("[1] init: ok: a", "[1] init: ok: a[9] b"),
            (
                "[1] init: ok: a\n[9] lines: hello",
                "[1] init: ok: a[9] lines: hello\n",
            ),
            ("[1] init: ok: b", "[1] init: ohyle: something\nk: b"),
            // In the wrong order.
            (
                "[9] lines: hello\n[8] lines: one, two",
                "[8] lines: one, two\n[9] lines: hello",
            ),
            (
                "[1] init: all checks passed: 4\n",
                "[1] init: all checks passed: 4\n[1] init: NOT TESTED: f\n",
            ),
            // The number of the program is missing, or is no number.
            ("[1] init: ok: b", "init: ok: b"),
            ("[1] init: all", "[] init: all"),
            ("[1] init: all", "[a] init: all"),
            ("[1] init: all", "[+1] init: all"),
            // It is that of another program.
            ("[1] init: ok: a", "[2] init: ok: a"),
            ("[1] init: ok: b", "[4] init: ok: b"),
            ("[1] init: all", "[4] init: all"),
            ("[9] lines: hello", "[1] lines: hello"),
            ("[9] lines: hello", "[8] lines: hello"),
            ("[10] lines: bye", "[9] lines: bye"),
            ("[10] lines: bye", "[20] lines: bye"),
            ("[20] restart: after", "[21] restart: after"),
            // A line is missing.
            ("[1] init: ok: a\n", ""),
            ("[1] init: ok: b\n", ""),
            ("[1] init: all checks passed: 4\n", ""),
            ("[10] lines: bye\n", ""),
            // There is one too many.
            ("[1] init: ok: b\n", "[1] init: ok: b\n[1] init: ok: b\n"),
            ("[10] lines: bye\n", "[10] lines: bye\n[10] lines: bye\n"),
            ("[10] lines: bye\n", "[10] lines: bye\n[5] hello\n"),
            ("[10] lines: bye\n", "[10] lines: bye\n[5] \n"),
            ("[1] init: ok: a\n", "[5] hello\n[1] init: ok: a\n"),
            ("[10] lines: bye\n", "[10] lines: bye\nhello\n"),
            ("[1] init: ok: b\n", "[1] init: ok: b\n[1] init: hello\n"),
            // One line instead of another.
            ("[1] init: ok: b\n", "[1] init: ok: a\n"),
            // Not a whole line.
            ("bye\n", "bye[1] \n"),
            ("[1] init: ok: b", "[1] init"),
            ("passed: 4", "passed: "),
            ("passed: 4", "passed: 5"),
            // The log server does not end the line of the one before it, or was not started
            // again.
            ("before\n\n", "before\n"),
            ("[10]", "\n[10]"),
            // Errors of a program, of the kernel and of the root program.
            ("[10] lines: bye\n", "[10] lines: bye\n[5] ERROR x\n"),
            ("[1] init: ok: a\n", "ERROR x\n[1] init: ok: a\n"),
            ("[10] lines: bye\n", "[10] lines: bye\nERROR root: x\n"),
            // Printed without a log server.
            (
                "[20] restart: after",
                "[20] restart: lost\n[20] restart: after",
            ),
            ("[1] init: ok: d", "[1] init: ok: drestart: lost"),
        ] {
            assert!(PRINTED.contains(from), "{from}");
            let changed = PRINTED.replace(from, to);
            assert!(check_lines(&changed).is_err(), "{from} -> {to}");
        }
        assert!(check_lines("").is_err());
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
            "[1] init: all checks passed: 4\nroot: init ended with code 0\n",
            "root: init ended with code 357\r\n",
        ] {
            assert!(init_has_ended(text), "{text}");
        }
    }
}
