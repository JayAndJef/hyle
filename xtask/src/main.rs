//! One entry point for building, checking and running locOS:
//! `cargo xtask <command>`.
//!
//! Output is short, because agents read it too. A passing gate prints one line.
//! A failing one prints `ERROR`, the reason and the path of its full log.

mod control;
mod docs;
mod gates;
mod lexer;
mod picture;
mod prose;
mod qemu;
mod run;
mod sources;
mod system;
mod trust;

use std::process::ExitCode;

use clap::Parser;
use qemu::{Build, Cpu, Firmware, Image};

/// The result of a step. The error is the reason, written for the reader.
type Result<T = ()> = std::result::Result<T, String>;

// The comments on the commands are also their help texts.
/// Builds, checks and runs locOS.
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
    },
    /// Opens locOS in a window. What the log server prints appears in this terminal
    Run {
        /// Compile without optimisations and with all debug checks
        #[arg(long)]
        debug: bool,
        /// Boot through UEFI instead of BIOS
        #[arg(long)]
        uefi: bool,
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
        Command::Trust => trust::print_report(),
        Command::Qemu {
            times,
            os,
            uefi,
            release,
            no_avx,
            no_xsave,
            kvm,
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
            qemu::boot(*times, image, firmware, build, cpu).map(|summary| println!("{summary}"))
        }
        Command::Run { debug, uefi } => {
            let firmware = if *uefi {
                Firmware::Uefi
            } else {
                Firmware::Bios
            };
            let build = if *debug { Build::Debug } else { Build::Release };
            qemu::open_window(firmware, build)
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
