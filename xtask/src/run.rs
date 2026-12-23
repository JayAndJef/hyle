//! Runs other programs and keeps their output in a log file.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;

/// Returns the top folder of the repository.
pub fn root() -> PathBuf {
    let xtask = Path::new(env!("CARGO_MANIFEST_DIR"));
    xtask.parent().unwrap_or(xtask).to_path_buf()
}

/// Returns `target/xtask`, creating it if needed.
///
/// # Errors
/// Fails if the folder cannot be created.
pub fn work_dir() -> Result<PathBuf> {
    let dir = root().join("target/xtask");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Starts describing a call to `program` from the top folder.
pub fn command(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(args).current_dir(root());
    command
}

/// Runs `command` and saves everything it prints in `target/xtask/<log>.log`.
///
/// # Errors
/// Fails if the program cannot start or reports failure. The reason includes the
/// line of the log that says most about the cause.
pub fn logged(log: &str, command: &mut Command) -> Result {
    let path = work_dir()?.join(format!("{log}.log"));
    let file = File::create(&path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let copy = file
        .try_clone()
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let program = command.get_program().to_string_lossy().into_owned();
    let status = command
        .stdout(file)
        .stderr(copy)
        .status()
        .map_err(|e| format!("cannot start `{program}`: {e}"))?;
    if status.success() {
        return Ok(());
    }
    let text = fs::read(&path).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    // In order of how much each kind of line says about the cause.
    let clue = [
        "error",
        "panicked at",
        "assertion failed",
        "FAILED",
        "Diff in",
    ]
    .iter()
    .find_map(|sign| {
        text.lines()
            .find(|line| line.trim_start().starts_with(sign) || line.contains(&format!(" {sign}")))
    })
    .unwrap_or("no error line found")
    .trim();
    Err(format!("{clue} (full log: {})", path.display()))
}

/// Reads back the log that [`logged`] saved under this name.
///
/// # Errors
/// Fails if the log cannot be read.
pub fn read_log(log: &str) -> Result<String> {
    let path = work_dir()?.join(format!("{log}.log"));
    let bytes = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
