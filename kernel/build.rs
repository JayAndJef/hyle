//! Passes the linker script to the linker.

fn main() {
    // Asked for when the script runs. The value from when it was built can name
    // another git worktree, if both share a build folder.
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rustc-link-arg-bins=-T{dir}/linker.ld");
}
