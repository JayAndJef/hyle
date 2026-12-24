//! Tells the linker how to build a program for locOS.
//!
//! This is the build script of every program, and not of the runtime itself: only the
//! package of a program can say how its files are linked. So each program lies in a folder
//! next to this one, and its `Cargo.toml` has `build = "../runtime/link.rs"`.

fn main() {
    // Asked for when the script runs. The value from when it was built can name
    // another git worktree, if both share a build folder.
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    println!("cargo:rerun-if-changed=../runtime/linker.ld");
    println!("cargo:rustc-link-arg-bins=-T{dir}/../runtime/linker.ld");
    // The compiler believes that it builds a program for Linux. Nothing of Linux may
    // get in: not its start code, not its C library, and no need for a program that
    // loads others.
    for option in ["-nostartfiles", "-nostdlib", "-static", "-no-pie"] {
        println!("cargo:rustc-link-arg-bins={option}");
    }
}
