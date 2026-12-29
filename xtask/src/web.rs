//! Builds the page on which Hyle runs in a browser, in QEMU compiled to WebAssembly.
//!
//! No gate covers this. `web/test.mjs` tries the page in Chrome.

use std::fs;
use std::path::Path;

use crate::Result;
use crate::qemu::{Build, Image, build_iso, system_iso};
use crate::run::{command, logged, root};
use crate::unix;

/// What decides how QEMU is built, in `web/qemu`.
const QEMU_INPUTS: [&str; 3] = ["build.sh", "x2apic.patch", "screen.patch"];

/// Our own part of the page, and the pictures that it shares with the documentation.
const PAGE: [&str; 6] = [
    "web/index.html",
    "web/page.js",
    "web/headers.js",
    "docs/pictures/logo-light.svg",
    "docs/pictures/logo-dark.svg",
    "docs/theme/favicon.svg",
];

/// Builds everything into `target/site/try`, which is a part of the documentation site.
/// `cargo xtask docs` deletes the folder, so it has to come first. `cargo xtask unix` must have built
/// the Unix programs.
///
/// # Errors
/// Fails if something cannot be built, downloaded or written.
pub fn build() -> Result<String> {
    let qemu = root().join("target/web/qemu");
    build_qemu(&qemu)?;
    let page = root().join("target/site/try");
    // Leftovers would be published.
    let _ = fs::remove_dir_all(&page);
    copy_files(&qemu.join("out"), &page.join("qemu"))?;
    for file in PAGE {
        let file = root().join(file);
        copy(&file, &page.join(file.file_name().unwrap_or_default()))?;
    }
    let with_unix = build_iso(Image::SystemWithUnix, Build::Release)?;
    for (from, name) in [(system_iso()?, "hyle.iso"), (with_unix, "hyle-unix.iso")] {
        let image = page.join(name);
        copy(&from, &image)?;
        // Without the name and the time, equal images give equal files.
        let mut gzip = command("gzip", &["--best", "--no-name"]);
        logged("web-image", gzip.arg(&image))?;
    }
    unix::pack_sources(&page.join("unix-source.tar.xz"))?;
    Ok(format!(
        "built {}. To open it: python3 -m http.server --bind 127.0.0.1 --directory target/site, \
         then http://127.0.0.1:8000/try/",
        page.display()
    ))
}

/// Builds QEMU into `folder/out`, unless it was already built from the same files.
fn build_qemu(folder: &Path) -> Result {
    let mut inputs = String::new();
    for name in QEMU_INPUTS {
        let path = root().join("web/qemu").join(name);
        inputs += &fs::read_to_string(&path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    }
    let stamp = folder.join("built-from");
    if fs::read_to_string(&stamp).is_ok_and(|built| built == inputs) {
        return Ok(());
    }
    println!("building QEMU for the browser, which takes some minutes");
    // It stays away if the build stops in the middle.
    let _ = fs::remove_file(&stamp);
    logged("web-qemu", command("web/qemu/build.sh", &[]).arg(folder))?;
    fs::write(&stamp, inputs).map_err(|e| format!("cannot write {}: {e}", stamp.display()))
}

/// Copies the files of a folder that has no folders within.
fn copy_files(from: &Path, to: &Path) -> Result {
    let fail = |e: std::io::Error| format!("cannot copy {}: {e}", from.display());
    fs::create_dir_all(to).map_err(fail)?;
    for entry in fs::read_dir(from).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        copy(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

/// Copies one file.
fn copy(from: &Path, to: &Path) -> Result {
    fs::copy(from, to)
        .map(drop)
        .map_err(|e| format!("cannot copy {}: {e}", from.display()))
}
