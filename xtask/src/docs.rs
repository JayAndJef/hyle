//! Builds the documentation site: the pages in `docs/` plus the API reference.
//!
//! What it cannot notice is a picture that is wrong, too small or not drawn at all:
//! see [`mermaid`].

use std::fs;
use std::path::{Path, PathBuf};

use crate::gates::JOBS;
use crate::run::{KERNEL_TARGET, PROGRAM_TARGET, command, logged, root};
use crate::sources;
use crate::{Result, mermaid};

/// Builds everything into `target/site`.
///
/// # Errors
/// Fails if a link or a picture is broken, a public item lacks documentation, or a
/// tool reports a problem.
pub fn build() -> Result<String> {
    check_all_pages_listed()?;
    let pictures = mermaid::check()?;
    logged("docs-book", &mut command("mdbook", &["build", "docs"]))?;
    let flags = ["--no-deps", "--document-private-items"];
    let mut host = command(
        "cargo",
        &[
            "doc",
            "--workspace",
            "--exclude",
            "kernel",
            "--exclude",
            "ktest",
            "--exclude",
            "system-test",
            // Nothing here uses them, but whoever writes a server needs their pages.
            "--features",
            "runtime/stand-in,runtime/heap",
        ],
    );
    logged(
        "docs-api",
        host.args(flags)
            .env("RUSTDOCFLAGS", "-D warnings")
            .env("CARGO_BUILD_JOBS", JOBS),
    )?;
    let target = root().join("target");
    copy_dir(&target.join("doc"), &target.join("site/api"))?;
    for (package, triple) in [
        ("kernel", KERNEL_TARGET),
        ("ktest", PROGRAM_TARGET),
        ("system-test", PROGRAM_TARGET),
    ] {
        let mut bare = command("cargo", &["doc", "-p", package, "--target", triple]);
        logged(
            &format!("docs-{package}"),
            bare.args(flags)
                .env("RUSTDOCFLAGS", "-D warnings")
                .env("CARGO_BUILD_JOBS", JOBS),
        )?;
        copy_dir(
            &target.join(triple).join("doc"),
            &target.join("site").join(format!("api-{package}")),
        )?;
    }
    let site = target.join("site");
    check_links(&site)?;
    let index = site.join("index.html");
    Ok(format!("{pictures} pictures, open {}", index.display()))
}

/// Checks that `SUMMARY.md` lists every page. mdBook leaves out the others.
fn check_all_pages_listed() -> Result {
    let summary = root().join("docs/SUMMARY.md");
    let summary = fs::read_to_string(&summary)
        .map_err(|e| format!("cannot read {}: {e}", summary.display()))?;
    let missing: Vec<String> = sources::markdown()?
        .iter()
        .filter_map(|page| page.path.strip_prefix("docs").ok())
        .map(|page| page.display().to_string())
        .filter(|page| page != "SUMMARY.md" && !summary.contains(&format!("({page})")))
        .map(|page| format!("docs/{page}: not listed in docs/SUMMARY.md"))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(missing.join("\n  "))
    }
}

/// Checks every link in the built pages, including the part after `#`, and that each
/// image and script is there. Links to other websites are not checked.
fn check_links(site: &Path) -> Result {
    let mut pages = Vec::new();
    html_files(site, &mut pages)?;
    let mut broken = Vec::new();
    for page in pages {
        let name = page.strip_prefix(site).unwrap_or(&page).to_path_buf();
        // rustdoc checks the links of its own pages. The other two repeat or
        // move the contents of the real pages.
        let references = ["api", "api-kernel", "api-ktest", "api-system-test"];
        if references.iter().any(|folder| name.starts_with(folder)) {
            continue;
        }
        if name == Path::new("print.html") || name == Path::new("404.html") {
            continue;
        }
        let text = read(&page)?;
        for link in ["href=\"", "src=\""]
            .iter()
            .flat_map(|name| text.split(name).skip(1))
            .filter_map(|s| s.split('"').next())
        {
            if link.contains("://") || link.starts_with("mailto:") {
                continue;
            }
            let (file, anchor) = link.split_once('#').unwrap_or((link, ""));
            let target = if file.is_empty() {
                page.clone()
            } else {
                page.parent().unwrap_or(site).join(file)
            };
            let good = target.is_file()
                && (anchor.is_empty() || read(&target)?.contains(&format!("id=\"{anchor}\"")));
            if !good {
                broken.push(format!("{}: broken link `{link}`", name.display()));
            }
        }
    }
    if broken.is_empty() {
        Ok(())
    } else {
        Err(broken.join("\n  "))
    }
}

/// Reads a file that may contain any bytes.
fn read(path: &Path) -> Result<String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Collects the HTML files under `folder`.
fn html_files(folder: &Path, found: &mut Vec<PathBuf>) -> Result {
    let fail = |e: std::io::Error| format!("cannot read {}: {e}", folder.display());
    for entry in fs::read_dir(folder).map_err(fail)? {
        let path = entry.map_err(fail)?.path();
        if path.is_dir() {
            html_files(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "html") {
            found.push(path);
        }
    }
    Ok(())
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
