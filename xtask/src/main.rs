//! One entry point for building, checking and running locOS:
//! `cargo xtask <command>`.
//!
//! Output is short, because agents read it too. A passing gate prints one line.
//! A failing one prints `ERROR`, the reason and the path of its full log.

mod docs;
mod gates;
mod lexer;
mod prose;
mod qemu;
mod run;
mod sources;
mod trust;

use std::process::ExitCode;

use qemu::Firmware;

/// The result of a step. The error is the reason, written for the reader.
type Result<T = ()> = std::result::Result<T, String>;

const USAGE: &str = "usage: cargo xtask <command>
  check        every gate except Kani, QEMU and the legacy build
  ci           every gate
  gate <name>  one gate, for example: cargo xtask gate miri
  docs         build the documentation site
  trust        list everything the checks take on trust
  qemu [n]     boot the kernel n times, one after another (default 1)
  qemu uefi    boot it once through UEFI instead of BIOS";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["check"] => gates::run_all(false),
        ["ci"] => gates::run_all(true),
        ["gate", name] => gates::run_one(name),
        ["docs"] => docs::build().map(|summary| println!("{summary}")),
        ["trust"] => trust::print_report(),
        ["qemu"] => qemu::boot(1, Firmware::Bios).map(|summary| println!("{summary}")),
        ["qemu", "uefi"] => qemu::boot(1, Firmware::Uefi).map(|summary| println!("{summary}")),
        ["qemu", times] => times
            .parse()
            .map_err(|_| format!("`{times}` is not a number"))
            .and_then(|times| qemu::boot(times, Firmware::Bios))
            .map(|summary| println!("{summary}")),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("ERROR {reason}");
            ExitCode::FAILURE
        }
    }
}
