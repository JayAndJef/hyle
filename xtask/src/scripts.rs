//! The gate `unix`: scripts for `bash` that must print the same on Linux and in Hyle.
//!
//! Linux runs them first. What they print there goes into the image, so that Hyle can show a
//! difference. Whether there is one, only the checksums say, which are compared here.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::Result;
use crate::qemu::{Build, Image, Iommu, copy, write};
use crate::run::root;
use crate::system::Person;
use crate::unix::{box_with_tools, build, empty, inside, name_of, out_of};

/// The name of the scripts among the finished programs.
pub const SCRIPTS: &str = "scripts";
/// Where they are in Hyle.
const PLACE: &str = "/usr/scripts";
/// Runs one script, and prints its exit code and the checksum of its output in one row.
const COMPARE: &[u8] = include_bytes!("compare.sh");
/// How long one script may take in Hyle.
const LIMIT: Duration = Duration::from_secs(120);

/// Builds the Unix programs, runs all scripts on Linux and in Hyle, and compares.
///
/// # Errors
/// Fails if a script does not end, prints something else in Hyle, or has another exit code.
pub fn test() -> Result<String> {
    build(&[])?;
    let expected = run_on_linux()?;
    let mut person = sit_down()?;
    let mut failed = Vec::new();
    for (name, expected) in &expected {
        let line = format!("bash {PLACE}/compare {name} {PLACE} /tmp");
        let rows = match person.run_within(&line, LIMIT) {
            Ok(rows) => rows,
            Err(error) => {
                failed.push(format!("{name}: {error}"));
                // Nobody knows what this one still does, so the others get a new computer.
                drop(person);
                person = sit_down()?;
                continue;
            }
        };
        if rows.first() != Some(expected) {
            let rows = rows.join("\n  ");
            failed.push(format!("{name}, on Linux: {expected}\n  {rows}"));
        }
    }
    let screens = crate::screens::test(&mut person).unwrap_or_else(|error| {
        failed.push(error);
        0
    });
    if !failed.is_empty() {
        return Err(format!(
            "{} of {} scripts and {} other parts are wrong\n{}",
            failed.len(),
            expected.len(),
            crate::screens::PARTS,
            failed.join("\n")
        ));
    }
    Ok(format!(
        "{} scripts print the same, and {screens} other parts work",
        expected.len()
    ))
}

/// Starts Hyle with the Unix programs and the scripts.
fn sit_down() -> Result<Person> {
    let mut person = Person::new(
        Image::SystemWithUnixTests,
        Build::Release,
        None,
        Iommu::None,
        &[],
    )?;
    person.wait_for_start()?;
    Ok(person)
}

/// Runs all scripts on this computer, in a box without your files, and puts them and their output
/// where the image takes them from. Returns their names and results.
fn run_on_linux() -> Result<Vec<(String, String)>> {
    let place = out_of(SCRIPTS).join(PLACE.trim_start_matches('/'));
    empty(&place)?;
    write(&place.join("compare"), COMPARE)?;
    let mut results = Vec::new();
    for path in inside(&root().join("user/unix/scripts"))? {
        let file = name_of(&path);
        let Some(name) = file.strip_suffix(".sh") else {
            continue;
        };
        copy(&path, &place.join(&file))?;
        results.push((name.to_owned(), run_one(name, &place)?));
    }
    if results.is_empty() {
        return Err("there are no scripts".to_owned());
    }
    Ok(results)
}

/// Runs one script on this computer, and leaves its output in `place`.
fn run_one(name: &str, place: &Path) -> Result<String> {
    let inside = PathBuf::from("/scripts");
    let mut command = box_with_tools();
    command.arg("--bind").arg(place).arg(&inside);
    // Signals that are ignored here would stay ignored in the script.
    command.args(["env", "--default-signal", "bash", "/scripts/compare", name]);
    let output = command.arg(&inside).arg(&inside).output();
    let output = output.map_err(|e| format!("cannot start `bwrap`: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    match text.lines().next() {
        Some(row) if output.status.success() => Ok(row.to_owned()),
        _ => Err(format!(
            "{name} does not run on Linux: {}",
            String::from_utf8_lossy(&output.stderr)
        )),
    }
}
