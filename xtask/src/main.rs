//! One entry point for building, checking and running Hyle:
//! `cargo xtask <command>`.
//!
//! Output is short, because agents read it too. A passing gate prints one line.
//! A failing one prints `ERROR`, the reason and the path of its full log.

mod control;
mod disk;
mod docs;
mod far_end;
mod fat_stick;
mod gates;
mod laptop;
mod lexer;
mod measure;
mod mermaid;
mod picture;
mod prose;
mod qemu;
mod real_disk;
mod run;
mod samples;
mod screens;
mod scripts;
mod sources;
mod stick_image;
mod stops;
mod system;
mod trust;
mod unix;
mod web;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use qemu::{Build, Cpu, Firmware, Image, Iommu};

/// The result of a step. The error is the reason, written for the reader.
type Result<T = ()> = std::result::Result<T, String>;

// The comments on the commands are also their help texts.
/// Builds, checks and runs Hyle.
#[derive(Parser)]
#[command(bin_name = "cargo xtask")]
enum Command {
    /// Runs the quick gates
    Check,
    /// Runs every gate, about half an hour
    Ci,
    /// Runs one gate
    Gate {
        /// Its name, for example miri
        name: String,
    },
    /// Builds the documentation site
    Docs,
    /// Builds the page on which Hyle runs in a browser, as a part of the documentation site.
    /// `docs` deletes it, so run that first
    Web,
    /// Lists everything the checks take on trust
    Trust,
    /// Boots the kernel in QEMU with the test program
    Qemu {
        /// How many times, one after another
        #[arg(default_value_t = 1)]
        times: u32,
        /// Boot the test of the root program instead
        #[arg(long)]
        os: bool,
        /// Boot through UEFI instead of BIOS
        #[arg(long)]
        uefi: bool,
        /// Compile the kernel and the test program with optimisations
        #[arg(long)]
        release: bool,
        /// Imitate a processor without AVX
        #[arg(long, conflicts_with_all = ["no_xsave", "kvm"])]
        no_avx: bool,
        /// Imitate a processor without XSAVE
        #[arg(long, conflicts_with = "kvm")]
        no_xsave: bool,
        /// Use this computer's own processor. Only this can test AVX-512
        #[arg(long)]
        kvm: bool,
        /// Add an IOMMU, and test what it keeps a device from
        #[arg(long, value_enum, default_value_t = Iommu::None)]
        iommu: Iommu,
    },
    /// Measures how long system calls take, on this computer's own processor
    Measure {
        /// Measure how much of the processor's time each program of the system uses instead
        #[arg(long, group = "whole_system")]
        programs: bool,
        /// Measure how long somebody at the screen waits for usual things instead
        #[arg(long, group = "whole_system")]
        waiting: bool,
        /// What limits the devices, such as the disk
        #[arg(long, value_enum, default_value_t = Iommu::None, requires = "whole_system")]
        iommu: Iommu,
    },
    /// Opens Hyle in a window. What the log server prints appears in this terminal. Files are
    /// kept in disk.img
    Run {
        /// Compile without optimisations and with all debug checks
        #[arg(long)]
        debug: bool,
        /// Boot through UEFI instead of BIOS
        #[arg(long)]
        uefi: bool,
        /// Make a new disk.img. If there is one, this asks before it deletes all files on it
        #[arg(long)]
        new_disk: bool,
        /// Run without a disk, so that all files are lost at the end
        #[arg(long, conflicts_with = "new_disk")]
        no_disk: bool,
        /// Use an NVMe disk with partitions, as in a laptop. Its files are kept in disk-nvme.img
        #[arg(long, conflicts_with = "no_disk")]
        nvme: bool,
        /// Connect the keyboard by USB, and leave out the usual one
        #[arg(long)]
        usb: bool,
        /// Plug in a USB stick with the contents of this file. What Hyle writes goes into it
        #[arg(long, value_name = "FILE")]
        stick: Option<PathBuf>,
        /// Add a network card. QEMU connects it with the network of this computer, and also with the
        /// internet. Nobody can connect to Hyle from outside
        #[arg(long)]
        network: bool,
        /// Add the Unix programs that `cargo xtask unix` has built
        #[arg(long)]
        unix: bool,
        /// What limits the devices, such as the disk
        #[arg(long, value_enum, default_value_t = Iommu::Amd)]
        iommu: Iommu,
    },
    /// Builds the C library and the foreign programs in ports/, or only some of them
    Unix {
        /// Their names
        names: Vec<String>,
    },
    /// Starts Hyle with the Unix programs, and runs lines in its shell. Without a line, it runs the
    /// tests of vim and others that use the whole screen
    TryUnix {
        /// The lines
        lines: Vec<String>,
    },
    /// Makes a folder with which a real computer starts Hyle, and prints how to use it. Installs
    /// nothing
    Laptop,
    /// Makes an image for a USB stick that holds Hyle and an empty /home, and prints how to use it.
    /// Writes to no stick
    Stick {
        /// How many MiB the image has. The stick must be at least as large
        #[arg(long, default_value_t = 512, value_parser = clap::value_parser!(u64).range(stick_image::SMALLEST..=65_536))]
        size: u64,
    },
}

fn main() -> ExitCode {
    // Prints the help or what is wrong with the arguments, and exits, unless there
    // is a command.
    match run(&Command::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("ERROR {reason}");
            ExitCode::FAILURE
        }
    }
}

/// Runs a command.
fn run(command: &Command) -> Result {
    match command {
        Command::Check => gates::run_all(false),
        Command::Ci => gates::run_all(true),
        Command::Gate { name } => gates::run_one(name),
        Command::Docs => docs::build().map(|summary| println!("{summary}")),
        Command::Web => web::build().map(|summary| println!("{summary}")),
        Command::Trust => trust::print_report(),
        Command::Qemu {
            times,
            os,
            uefi,
            release,
            no_avx,
            no_xsave,
            kvm,
            iommu,
        } => {
            let image = if *os { Image::SystemTest } else { Image::KTEST };
            let firmware = if *uefi {
                Firmware::Uefi
            } else {
                Firmware::Bios
            };
            let build = if *release {
                Build::Release
            } else {
                Build::Debug
            };
            let cpu = match (no_avx, no_xsave, kvm) {
                (true, ..) => Cpu::NoAvx,
                (_, true, _) => Cpu::NoXsave,
                (.., true) => Cpu::Host,
                _ => Cpu::Max,
            };
            let mut computer = qemu::pc(image, cpu);
            computer.firmware = firmware;
            computer.iommu = *iommu;
            qemu::boot(*times, image, build, computer).map(|summary| println!("{summary}"))
        }
        Command::Laptop => laptop::prepare(),
        Command::Unix { names } => unix::build(names).map(|summary| println!("{summary}")),
        Command::TryUnix { lines } => unix::try_out(lines),
        Command::Stick { size } => stick_image::prepare(*size),
        Command::Measure {
            programs: true,
            iommu,
            ..
        } => measure::programs(*iommu),
        Command::Measure {
            waiting: true,
            iommu,
            ..
        } => measure::waiting(*iommu),
        Command::Measure { .. } => measure::calls(),
        Command::Run {
            debug,
            uefi,
            new_disk,
            no_disk,
            nvme,
            usb,
            stick,
            network,
            unix,
            iommu,
        } => {
            let image = if *unix {
                Image::SystemWithUnix
            } else {
                Image::System
            };
            let firmware = if *uefi {
                Firmware::Uefi
            } else {
                Firmware::Bios
            };
            let build = if *debug { Build::Debug } else { Build::Release };
            if let Some(stick) = stick
                && !stick.is_file()
            {
                return Err(format!("there is no file {}", stick.display()));
            }
            // Before the build, which takes long, and nobody waits for a question then.
            let disk = match (no_disk, nvme) {
                (true, _) => None,
                (_, true) => Some(real_disk::user_disk(*new_disk)?),
                _ => Some(disk::user_disk(*new_disk)?),
            };
            let devices = qemu::Devices {
                disk: disk.as_deref(),
                is_nvme: *nvme,
                usb_keyboard: *usb,
                stick: stick.as_deref(),
                has_network: *network,
            };
            qemu::open_window(image, firmware, build, *iommu, devices)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_are_defined_without_conflicts() {
        <Command as clap::CommandFactory>::command().debug_assert();
    }
}
