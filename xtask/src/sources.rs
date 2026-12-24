//! Finds the files the text checks read.

use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::run::root;

/// The folders that hold our own code. `legacy/` is exempt from every rule.
const CODE: [&str; 4] = ["crates", "kernel", "user", "xtask"];

/// A text file, with its path relative to the top folder.
pub struct Source {
    /// Path from the top folder, for messages.
    pub path: PathBuf,
    /// The whole contents.
    pub text: String,
}

/// Reads every Rust file of the new code.
///
/// # Errors
/// Fails if a file or folder cannot be read.
pub fn rust() -> Result<Vec<Source>> {
    let mut found = Vec::new();
    for folder in CODE {
        collect(&root().join(folder), "rs", &mut found)?;
    }
    Ok(found)
}

/// Reads the workspace's `Cargo.toml` files.
///
/// # Errors
/// Fails if a file or folder cannot be read.
pub fn manifests() -> Result<Vec<Source>> {
    let mut found = Vec::new();
    collect(&root().join("Cargo.toml"), "toml", &mut found)?;
    for folder in CODE {
        collect(&root().join(folder), "toml", &mut found)?;
    }
    Ok(found)
}

/// Reads every documentation page, `CLAUDE.md` and `README.md`.
///
/// # Errors
/// Fails if a file or folder cannot be read.
pub fn markdown() -> Result<Vec<Source>> {
    let mut found = Vec::new();
    collect(&root().join("docs"), "md", &mut found)?;
    for name in ["CLAUDE.md", "README.md"] {
        collect(&root().join(name), "md", &mut found)?;
    }
    Ok(found)
}

/// Adds the files under `path` whose extension is `extension`, in name order.
fn collect(path: &Path, extension: &str, found: &mut Vec<Source>) -> Result {
    let fail = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
    if path.is_dir() {
        let mut entries = fs::read_dir(path)
            .map_err(fail)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(fail)?;
        entries.sort();
        for entry in entries {
            collect(&entry, extension, found)?;
        }
    } else if path.extension().is_some_and(|e| e == extension) {
        found.push(Source {
            path: path.strip_prefix(root()).unwrap_or(path).to_path_buf(),
            text: fs::read_to_string(path).map_err(fail)?,
        });
    }
    Ok(())
}
