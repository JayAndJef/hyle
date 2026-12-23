//! Builds the documentation site: the pages in `docs/` plus the API reference.

use std::fs;
use std::path::Path;

use crate::Result;
use crate::run::{command, logged, root};
use crate::sources;

/// Builds everything into `target/site`.
///
/// # Errors
/// Fails if a link is broken, a public item lacks documentation, or a tool
/// reports a problem.
pub fn build() -> Result<String> {
    check_links()?;
    logged("docs-book", &mut command("mdbook", &["build", "docs"]))?;
    let flags = ["--no-deps", "--document-private-items"];
    let mut host = command("cargo", &["doc", "--workspace", "--exclude", "kernel"]);
    logged(
        "docs-api",
        host.args(flags).env("RUSTDOCFLAGS", "-D warnings"),
    )?;
    let mut kernel = command(
        "cargo",
        &["doc", "-p", "kernel", "--target", "x86_64-unknown-none"],
    );
    logged(
        "docs-kernel",
        kernel.args(flags).env("RUSTDOCFLAGS", "-D warnings"),
    )?;
    let target = root().join("target");
    copy_dir(&target.join("doc"), &target.join("site/api"))?;
    copy_dir(
        &target.join("x86_64-unknown-none/doc"),
        &target.join("site/api-kernel"),
    )?;
    Ok(format!("open {}", target.join("site/index.html").display()))
}

/// Checks that every relative link in the pages names a file that exists. Links
/// into the generated API reference are checked by crate name.
///
/// # Errors
/// Lists each broken link with its file and line.
fn check_links() -> Result {
    let mut broken = Vec::new();
    for page in sources::markdown()? {
        let folder = page.path.parent().unwrap_or(Path::new(""));
        for (index, line) in page.text.lines().enumerate() {
            for link in line.split("](").skip(1).filter_map(|s| s.split(')').next()) {
                let file = link.split('#').next().unwrap_or_default();
                if file.is_empty() || file.contains("://") {
                    continue;
                }
                let from_top = file.trim_start_matches("../");
                let generated = from_top
                    .strip_prefix("api/")
                    .or_else(|| from_top.strip_prefix("api-kernel/"))
                    .and_then(|rest| rest.split('/').next());
                let exists = match generated {
                    Some(krate) => {
                        root().join("crates").join(krate).is_dir() || root().join(krate).is_dir()
                    }
                    None => root().join(folder).join(file).exists(),
                };
                if !exists {
                    broken.push(format!(
                        "{}:{}: broken link `{link}`",
                        page.path.display(),
                        index + 1
                    ));
                }
            }
        }
    }
    if broken.is_empty() {
        Ok(())
    } else {
        Err(broken.join("\n  "))
    }
}

/// Copies a folder and everything in it.
fn copy_dir(from: &Path, to: &Path) -> Result {
    let fail = |e: std::io::Error| format!("cannot copy {}: {e}", from.display());
    fs::create_dir_all(to).map_err(fail)?;
    for entry in fs::read_dir(from).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target).map_err(fail)?;
        }
    }
    Ok(())
}
