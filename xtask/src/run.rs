//! Runs other programs and keeps their output in a log file.

use std::env;
use std::fs::{self, File};
use std::path::PathBuf;
use std::process::Command;

use crate::Result;

/// What the kernel is compiled for: no system, and no vector registers.
pub const KERNEL_TARGET: &str = "x86_64-unknown-none";

/// What programs are compiled for. They take only the use of vector registers from it,
/// and nothing of Linux.
pub const PROGRAM_TARGET: &str = "x86_64-unknown-linux-gnu";

/// The arguments for cargo that name all programs which the root program can start: the test of
/// the system with its helper, all servers, and the client of the example server. They cannot be
/// built in one call with `ktest` or `root`: each of those has a panic handler of its own, and
/// cargo would give all of them that of the runtime.
pub const PROGRAM_PACKAGES: [&str; 48] = [
    "-p",
    "system-test",
    "-p",
    "example",
    "-p",
    // `stick` needs a crate from outside that has the same name.
    "log@0.1",
    "-p",
    "clock",
    "-p",
    "pci",
    "-p",
    "disk",
    "-p",
    "nvme",
    "-p",
    "stick",
    "-p",
    "stick-disk",
    "-p",
    "usb",
    "-p",
    "virtio-net",
    "-p",
    "files",
    "-p",
    "pipes",
    "-p",
    "keyboard",
    "-p",
    "power",
    "-p",
    "random",
    "-p",
    "net",
    "-p",
    "screen",
    "-p",
    "terminal",
    "-p",
    "init",
    "-p",
    "shell",
    "-p",
    "tools",
    "-p",
    "edit",
    "--features",
    "init/program,shell/program,tools/program,edit/program,example/program,log/program,clock/program,pci/program,disk/program,nvme/program,stick/program,stick-disk/program,usb/program,virtio-net/program,files/program,pipes/program,keyboard/program,power/program,random/program,net/program,screen/program,terminal/program",
];

/// Returns the top folder of the repository.
pub fn root() -> PathBuf {
    // Cargo sets this when it starts the tool. The value from when it was built
    // can name another git worktree, if both share a build folder.
    let xtask = env::var_os("CARGO_MANIFEST_DIR")
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from);
    xtask.parent().unwrap_or(&xtask).to_path_buf()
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
    Err(format!("{} (full log: {})", clue(&text), path.display()))
}

/// Returns the line of a log that says most about why a program has failed.
fn clue(text: &str) -> &str {
    // In order of how much each kind of line says about the cause.
    [
        "panicked at",
        "error",
        "assertion failed",
        "FAILED",
        "Diff in",
        "curl:",
    ]
    .iter()
    .find_map(|sign| {
        // The names of tests can contain these words too.
        { text.lines() }
            .filter(|line| !line.ends_with("... ok"))
            .find(|line| line.trim_start().starts_with(sign) || line.contains(&format!(" {sign}")))
    })
    .unwrap_or("no error line found")
    .trim()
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

#[cfg(test)]
mod tests {
    use super::clue;

    #[test]
    fn a_test_that_has_passed_is_no_clue() {
        let log = "test errors_come_in_order ... ok\ntest it_adds ... FAILED\n\
                   thread 'it_adds' (7) panicked at src/lib.rs:3:5:\n\
                   error: test failed, to rerun pass `--lib`\n";
        // This line names the test, and the last one does not.
        let panic = "thread 'it_adds' (7) panicked at src/lib.rs:3:5:";
        assert_eq!(clue(log), panic);
        assert_eq!(
            clue("test errors_come_in_order ... ok"),
            "no error line found"
        );
    }
}
