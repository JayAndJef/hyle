//! Tests the whole system as a person uses it: by pressing keys and reading the screen.
//!
//! Hyle has no special code for this, apart from four things in the image
//! [`SystemWithProbe`](crate::qemu::Image::SystemWithProbe): the tool `probe`, ways to make a
//! terminal and the driver of the disk crash, one to let a terminal compute without end, and one to
//! let the driver send the disk to a wrong address.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::Result;
use crate::control::Control;
use crate::disk;
use crate::picture::Font;
use crate::qemu::{self, Build, Disk, Image, Iommu, Kind, Machine, Slot};
use crate::run::work_dir;

pub mod home_stick;
pub mod network;
pub mod nvme;
pub mod stick;
pub mod usb;

/// How long the system may take to start.
const START: Duration = Duration::from_secs(60);

/// How long a usual command may take.
const COMMAND: Duration = Duration::from_secs(15);

/// How long the shell may take to react to a key that stops a program, and how long a small tool
/// may take while others compute.
const REACTION: Duration = Duration::from_secs(1);

/// The time between two pictures.
const PAUSE: Duration = Duration::from_millis(40);

/// What the shell prints in `/home` when it waits for a line, without the space at its end.
pub const PROMPT: &str = "/home$";

/// Somebody at the keyboard, who looks at the screen.
pub struct Person {
    /// The computer.
    machine: Machine,
    /// What limits its devices.
    iommu: Iommu,
    /// The name of the program for its disk.
    driver: &'static str,
    /// Its keyboard and its screen.
    pub control: Control,
    /// To read the screen.
    font: Arc<Font>,
    /// The last picture.
    picture: PathBuf,
}

/// Returns the rows in a picture of the screen, without the empty ones at the end.
///
/// # Errors
/// Fails if it shows something other than text.
pub fn read(font: &Font, picture: &[u8]) -> Result<Vec<String>> {
    let mut rows = font.read_picture(picture)?;
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    Ok(rows)
}

impl Person {
    /// Turns on a computer with these disks, which starts from a disc. QEMU can open one more control socket, for
    /// somebody else.
    ///
    /// # Errors
    /// Fails if the image cannot be built or QEMU does not start.
    pub fn new(
        image: Image,
        build: Build,
        other_socket: Option<&Path>,
        iommu: Iommu,
        disks: &[Disk],
    ) -> Result<Self> {
        let socket = work_dir()?.join("qemu.sock");
        let sockets: Vec<_> = [&*socket].into_iter().chain(other_socket).collect();
        let machine = Machine::start(image, build, &sockets, iommu, disks)?;
        Self::sit_down(machine, iommu, disks, &socket)
    }

    /// Turns on a computer with UEFI that starts from this folder.
    ///
    /// # Errors
    /// Fails if QEMU does not start.
    pub fn from_folder(folder: &Path) -> Result<Self> {
        let socket = work_dir()?.join("qemu.sock");
        let machine = Machine::start_from_folder(folder, &socket)?;
        Self::sit_down(machine, Iommu::Amd, &[], &socket)
    }

    /// Takes the keyboard and the screen of a computer that is on. QEMU listens at `socket`.
    ///
    /// # Errors
    /// Fails if QEMU does not answer.
    pub fn sit_down(machine: Machine, iommu: Iommu, disks: &[Disk], socket: &Path) -> Result<Self> {
        let has = |fits: fn(Kind) -> bool| disks.iter().any(|disk| fits(disk.kind));
        Ok(Self {
            machine,
            iommu,
            driver: if has(|kind| matches!(kind, Kind::Nvme { .. })) {
                "nvme"
            } else if has(|kind| matches!(kind, Kind::Usb { .. })) {
                "stick-disk"
            } else {
                "disk"
            },
            control: Control::connect(socket)?,
            font: Arc::new(Font::new()?),
            picture: work_dir()?.join("screen.ppm"),
        })
    }

    /// Returns the rows on the screen, without the empty ones at the end.
    ///
    /// # Errors
    /// Fails if QEMU takes no picture, or if it shows something other than text.
    pub fn look(&mut self) -> Result<Vec<String>> {
        let picture = self.glance()?;
        self.read(&picture)
    }

    /// Takes a picture of the screen. That is much quicker than reading it.
    ///
    /// # Errors
    /// Fails if QEMU takes no picture.
    pub fn glance(&mut self) -> Result<Vec<u8>> {
        self.control.take_picture(&self.picture)?;
        fs::read(&self.picture).map_err(|e| format!("cannot read {}: {e}", self.picture.display()))
    }

    /// Returns the rows in such a picture, without the empty ones at the end.
    ///
    /// # Errors
    /// Fails if it shows something other than text.
    pub fn read(&self, picture: &[u8]) -> Result<Vec<String>> {
        read(&self.font, picture)
    }

    /// Returns what is needed to [`read`] a picture in another Thread.
    pub fn font(&self) -> Arc<Font> {
        Arc::clone(&self.font)
    }

    /// Looks again and again until `is_right`, and returns the rows on the screen.
    ///
    /// # Errors
    /// Fails after `limit`, with `what` and the last rows as the reason.
    pub fn wait_for(
        &mut self,
        what: &str,
        limit: Duration,
        is_right: impl Fn(&[String]) -> bool,
    ) -> Result<Vec<String>> {
        let start = Instant::now();
        loop {
            let rows = self.look()?;
            if is_right(&rows) {
                return Ok(rows);
            }
            if start.elapsed() > limit {
                let serial = self.machine.serial()?;
                let last: Vec<_> = serial.lines().rev().take(10).collect();
                let log: Vec<_> = last.into_iter().rev().collect();
                return Err(format!(
                    "not within {limit:?}: {what}. On the screen:\n{}\nIn the log:\n{}",
                    rows.join("\n"),
                    log.join("\n"),
                ));
            }
            thread::sleep(PAUSE);
        }
    }

    /// Types text and waits until it is behind the prompt in the last row.
    ///
    /// # Errors
    /// Fails if it does not appear in time.
    pub fn type_line(&mut self, text: &str) -> Result {
        self.control.type_text(text)?;
        let line = format!("{PROMPT} {text}");
        self.wait_for(&format!("the line {text:?}"), COMMAND, |rows| {
            // A long line goes on in the next row.
            let end = rows.iter().rposition(|row| row.starts_with(PROMPT));
            end.is_some_and(|end| rows[end..].concat() == line.trim_end())
        })?;
        Ok(())
    }

    /// Waits until the system has started, and terminal 1 shows the first prompt.
    ///
    /// # Errors
    /// Fails if that does not happen in time.
    pub fn wait_for_start(&mut self) -> Result {
        self.wait_for("the first prompt", START, |rows| rows == [PROMPT])
            .map(drop)
    }

    /// Clears the screen, runs a line in `/home`, and returns what it prints. It must be less
    /// than a full screen.
    fn run(&mut self, line: &str) -> Result<Vec<String>> {
        self.run_within(line, COMMAND)
    }

    /// Does the same with another limit.
    ///
    /// # Errors
    /// Fails if the line does not end in time.
    pub fn run_within(&mut self, line: &str, limit: Duration) -> Result<Vec<String>> {
        self.control.press(&["ctrl", "l"])?;
        self.wait_for("an empty screen", COMMAND, |rows| rows == [PROMPT])?;
        self.type_line(line)?;
        let typed = self.look()?.len();
        self.control.press(&["ret"])?;
        let is_done = |rows: &[String]| rows.len() > typed && is_waiting(rows);
        let mut rows = self.wait_for(&format!("the end of {line:?}"), limit, is_done)?;
        // The prompt can be there while the rows above it are still being drawn. If two pictures
        // are the same, nothing is being drawn any more.
        let start = Instant::now();
        loop {
            thread::sleep(PAUSE);
            let next = self.look()?;
            if next == rows {
                return Ok(rows[typed..rows.len() - 1].to_vec());
            }
            if start.elapsed() > COMMAND {
                return Err(format!(
                    "the screen changes all the time after {line:?}: {next:?}"
                ));
            }
            rows = next;
        }
    }

    /// Types `shutdown`, and waits until the computer is off.
    ///
    /// # Errors
    /// Fails if it stays on.
    pub fn shut_down(&mut self) -> Result {
        self.type_line("shutdown")?;
        // QEMU can end before the key is let go, and then the connection breaks. If it breaks for
        // another reason, the computer stays on, or QEMU ends with an error.
        let _ = self.control.press(&["ret"]);
        let start = Instant::now();
        while !self.machine.is_off()? {
            if start.elapsed() > COMMAND {
                let rows = self.look()?.join("\n");
                return Err(format!("the computer has not switched off:\n{rows}"));
            }
            thread::sleep(PAUSE);
        }
        Ok(())
    }

    /// Runs a line that must print exactly these rows.
    ///
    /// # Errors
    /// Fails if it prints anything else, or takes too long.
    pub fn expect(&mut self, line: &str, rows: &[&str]) -> Result {
        let printed = self.run(line)?;
        if printed == rows {
            Ok(())
        } else {
            Err(format!(
                "{line:?} has printed {printed:?} instead of {rows:?}"
            ))
        }
    }

    /// Switches to another terminal.
    ///
    /// # Errors
    /// Fails if the keys cannot be pressed.
    pub fn switch(&mut self, number: &str) -> Result {
        self.control.press(&["alt", number])
    }
}

/// Reports whether the shell waits for a line: the last row is the prompt, and nothing else.
pub fn is_waiting(rows: &[String]) -> bool {
    rows.last().is_some_and(|row| row == PROMPT)
}

/// Returns a reason to fail, unless `is_right`.
fn check(is_right: bool, what: &str, printed: &[String]) -> Result {
    if is_right {
        Ok(())
    } else {
        Err(format!("{what}: {printed:?}"))
    }
}

/// A part of the test, which begins and ends in terminal 1 with an empty line.
type Part = fn(&mut Person) -> Result;

/// The address to which the driver of the disk sends it, if somebody writes a certain text.
const WRONG_ADDRESS: u64 = 0x0060_0000;

/// What the user writes into a file that must stay on the disk.
const KEPT: &str = "this stays";

/// Uses the system once in every way that the plans for M9 to M11 name.
///
/// # Errors
/// Says what was different from what a person expects.
pub fn test(build: Build) -> Result<String> {
    let path = work_dir()?.join("test-disk.img");
    disk::make(&path, disk::TEST_SIZE, &[])?;
    let first_bus = [virtio(&path, Slot::FirstBus)];
    let behind_bridge = [virtio(&path, Slot::BehindBridge)];
    // Each way once in each build. The user's system is a release build with an IOMMU.
    let (often, seldom) = match build {
        Build::Debug => (Iommu::None, Iommu::Amd),
        Build::Release => (Iommu::Amd, Iommu::None),
    };
    let first: [(&str, Part); 17] = [
        ("four terminals", four_terminals),
        ("typing", typing),
        ("files", files),
        ("stopping a program", stopping),
        ("a crash", a_crash),
        ("the crash of a terminal", crash_of_a_terminal),
        ("permissions", permissions),
        ("untrusted programs", untrusted),
        ("tools", tools),
        ("pipelines", pipelines),
        ("programs that compute", busy_terminals),
        ("what the disk reaches", limits_of_the_disk),
        ("a wrong address for the disk", wrong_address),
        ("the crash of the disk's driver", crash_of_the_driver),
        // From here on, terminal 2 is of no use. The restart brings it back.
        ("a server that hangs", hanging_server),
        ("restart", restart),
        ("editing", editing),
    ];
    let serial = use_computer(build, often, &first_bus, &first)?;
    let untested = if serial.contains(qemu::PROTECTED) {
        ""
    } else {
        ", but no untrusted program could run (no protection)"
    };
    // The computer was turned off without a warning. Now the disk is in another place.
    let second: [(&str, Part); 2] = [
        ("after the power was cut", after_a_cut),
        ("what this disk reaches", limits_of_the_disk),
    ];
    use_computer(build, seldom, &behind_bridge, &second)?;
    check_from_outside(&path)?;
    // Nothing above the kernel knows which kind of IOMMU there is.
    let third: [(&str, Part); 3] = [
        ("the start with an IOMMU of Intel", four_terminals),
        ("what the disk reaches there", limits_of_the_disk),
        ("a wrong address for the disk there", wrong_address),
    ];
    use_computer(build, Iommu::Intel, &first_bus, &third)?;
    // Here, the firmware's table names only the bridge.
    let fourth: [(&str, Part); 2] = [
        (
            "a disk behind a bridge and an IOMMU of Intel",
            four_terminals,
        ),
        ("what that disk reaches", limits_of_the_disk),
    ];
    use_computer(build, Iommu::Intel, &behind_bridge, &fourth)?;

    let others = other_disks(build, seldom)?;
    let parts = first.len() + second.len() + third.len() + fourth.len() + others;
    Ok(format!("{} build, {parts} parts{untested}", build.name()))
}

/// Turns on a computer, goes through parts of the test, and turns it off without a warning. Returns
/// what the computer has written to its serial port.
fn use_computer(
    build: Build,
    iommu: Iommu,
    disks: &[Disk],
    parts: &[(&str, Part)],
) -> Result<String> {
    let person = Person::new(Image::SystemWithProbe, build, None, iommu, disks)?;
    go_through(person, parts)
}

/// Returns a virtio disk in this file.
pub const fn virtio(path: &Path, slot: Slot) -> Disk<'_> {
    Disk {
        path,
        slot,
        kind: Kind::Virtio,
    }
}

/// Goes through parts of the test with a computer that is on, and turns it off without a warning.
/// Returns what the computer has written to its serial port.
fn go_through(mut person: Person, parts: &[(&str, Part)]) -> Result<String> {
    for (name, part) in parts {
        part(&mut person).map_err(|reason| format!("{name}: {reason}"))?;
    }
    person.machine.serial()
}

/// Starts the system with no disk, and with disks that are not as they should be. There must be
/// a shell each time, and the log must say what is wrong. Returns how many there were.
fn other_disks(build: Build, iommu: Iommu) -> Result<usize> {
    let path = work_dir()?.join("other-disk.img");
    let write = |bytes: &[u8]| {
        fs::write(&path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
    };
    let read = || fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()));
    let disk = &[virtio(&path, Slot::FirstBus)];
    let size = usize::try_from(disk::TEST_SIZE).map_err(|e| e.to_string())?;

    use_computer(build, iommu, &[], &[("without a disk", without_a_disk)])?;

    let empty = vec![0; size];
    write(&empty)?;
    use_computer(build, iommu, disk, &[("an empty disk", foreign_disk)])?;
    check(read()? == empty, "an empty disk was changed", &[])?;

    // The headers are right, but what they lead to is gone.
    disk::make(&path, disk::TEST_SIZE, &[("lost", b"1")])?;
    let mut bytes = read()?;
    if let Some(rest) = bytes.get_mut(disk::HEADERS_SIZE..) {
        rest.fill(0xff);
    }
    write(&bytes)?;
    use_computer(build, iommu, disk, &[("a damaged disk", foreign_disk)])?;
    check(read()? == bytes, "a damaged disk was changed", &[])?;

    let settings = b"font = huge\ntime-zone = +01:00\n";
    let filler = disk::noise(size - (2 << 20));
    let files: [(&str, &[u8]); 2] = [("settings.conf", settings), ("filler", &filler)];
    disk::make(&path, disk::TEST_SIZE, &files)?;
    use_computer(build, iommu, disk, &[("a full disk", full_disk)])?;
    Ok(4)
}

/// The system starts into a shell, and each terminal keeps what is on it.
fn four_terminals(person: &mut Person) -> Result {
    person.wait_for_start()?;
    for number in ["2", "3", "4"] {
        person.switch(number)?;
        person.wait_for("another prompt", COMMAND, |rows| rows == [PROMPT])?;
        person.expect(
            &format!("echo this is {number}"),
            &[&format!("this is {number}")],
        )?;
    }
    person.switch("1")?;
    person.wait_for("terminal 1", COMMAND, |rows| rows == [PROMPT])?;
    for number in ["2", "3", "4"] {
        person.switch(number)?;
        let text = format!("this is {number}");
        person.wait_for(&text, COMMAND, |rows| rows.contains(&text))?;
    }
    person.switch("1")?;
    person
        .wait_for("terminal 1", COMMAND, |rows| rows == [PROMPT])
        .map(drop)
}

/// Text to type, keys to press after it, and what stands behind the prompt then.
type Step = (
    &'static str,
    &'static [&'static [&'static str]],
    &'static str,
);

/// Correcting, repeating and completing a line.
fn typing(person: &mut Person) -> Result {
    let line = |text: &str| format!("{PROMPT} {text}");
    let steps: [Step; 14] = [
        ("echo onw", &[&["backspace"]], "echo on"),
        ("e", &[&["home"], &["delete"]], "cho one"),
        ("e", &[&["end"]], "echo one"),
        ("two", &[&["ctrl", "a"]], "echo onetwo"),
        ("x", &[], "xecho onetwo"),
        (
            "",
            &[&["backspace"], &["ctrl", "e"], &["ctrl", "w"]],
            "echo",
        ),
        ("three", &[&["left"], &["left"]], "echo three"),
        ("", &[&["ctrl", "u"]], "ee"),
        ("", &[&["right"]], "ee"),
        ("x", &[], "exe"),
        ("", &[&["ctrl", "d"]], "ex"),
        ("", &[&["ctrl", "c"]], ""),
        // The only command that starts like this.
        ("mkd", &[&["tab"]], "mkdir"),
        ("/bin/spi", &[&["tab"]], "mkdir /bin/spin"),
    ];
    for (text, keys, expected) in steps {
        person.control.type_text(text)?;
        for keys in keys {
            person.control.press(keys)?;
        }
        let expected = line(expected);
        person.wait_for(&expected, COMMAND, |rows| {
            rows.last().is_some_and(|row| *row == expected.trim_end())
        })?;
    }
    person.control.press(&["ctrl", "c"])?;
    person.expect("echo again", &["again"])?;
    person.control.press(&["up"])?;
    let again = line("echo again");
    person.wait_for("the line before", COMMAND, |rows| {
        rows.last() == Some(&again)
    })?;
    person.control.press(&["down"])?;
    person.wait_for("an empty line again", COMMAND, is_waiting)?;
    // The first Tab finds nothing to add, and the second one lists what fits.
    person.control.type_text("cat /bin/c")?;
    person.control.press(&["tab"])?;
    person.control.press(&["tab"])?;
    let same = line("cat /bin/c");
    person.wait_for("the list of names", COMMAND, |rows| {
        let is_list = |row: &String| {
            let names: Vec<_> = row.split_whitespace().collect();
            names == ["cat", "clear", "cp", "crash"]
        };
        rows.iter().any(is_list) && rows.last() == Some(&same)
    })?;
    person.control.press(&["ctrl", "c"])
}

/// Making, copying, moving, removing and reading files.
fn files(person: &mut Person) -> Result {
    for (line, rows) in [
        ("mkdir -p a/b && cd a && echo one > b/x; cd ..", &[][..]),
        ("cat a/b/x", &["one"]),
        ("echo two >> a/b/x; cat < a/b/x", &["one", "two"]),
        ("cp -r a c; mv c/b/x c/y; rm -r a; ls", &["c"]),
        ("ls c; ls c/b", &["b  y"]),
        (
            "cat c/y none; echo $?",
            &["one", "two", "cat: none: not found", "1"],
        ),
        ("rm -r c; ls; echo done", &["done"]),
    ] {
        person.expect(line, rows)?;
    }
    Ok(())
}

/// Ctrl+C ends a program that never ends by itself.
fn stopping(person: &mut Person) -> Result {
    stop(person, "spin")
}

/// Runs a line that never ends by itself, and stops it with Ctrl+C.
fn stop(person: &mut Person, line: &str) -> Result {
    person.type_line(line)?;
    person.control.press(&["ret"])?;
    thread::sleep(Duration::from_millis(500));
    let rows = person.look()?;
    check(!is_waiting(&rows), "the line has ended by itself", &rows)?;
    person.control.press(&["ctrl", "c"])?;
    person.wait_for("the prompt after Ctrl+C", REACTION, is_waiting)?;
    person.expect("echo $?", &["130"])
}

/// The shell says why a program has crashed, and everything goes on.
fn a_crash(person: &mut Person) -> Result {
    let printed = person.run("crash")?;
    // It is longer than a row.
    let text = printed.concat();
    let is_right = text.starts_with("crash: crashed: a forbidden access to memory")
        && text.matches("0x").count() == 2;
    check(is_right, "the reason of the crash is missing", &printed)?;
    person.expect("echo $?", &["139"])
}

/// A terminal that crashes takes only its own shell along, and both come back.
fn crash_of_a_terminal(person: &mut Person) -> Result {
    // Only a shell that goes on knows the first half of a line.
    for number in ["3", "4", "1"] {
        person.switch(number)?;
        person.wait_for("another terminal", COMMAND, is_waiting)?;
        person.type_line(&format!("echo {number} goes"))?;
    }
    person.switch("2")?;
    person.wait_for("terminal 2", COMMAND, is_waiting)?;
    person.type_line("probe crash-terminal")?;
    person.control.press(&["ret"])?;
    person.wait_for("a new terminal 2", COMMAND, |rows| rows == [PROMPT])?;
    person.expect("echo new", &["new"])?;
    for number in ["3", "4", "1"] {
        person.switch(number)?;
        let half = format!("{PROMPT} echo {number} goes");
        person.wait_for("the first half", COMMAND, |rows| rows.last() == Some(&half))?;
        person.control.type_text(" on")?;
        person.control.press(&["ret"])?;
        let whole = format!("{number} goes on");
        person.wait_for(&whole, COMMAND, |rows| {
            rows.contains(&whole) && is_waiting(rows)
        })?;
    }
    let serial = person.machine.serial()?;
    let is_logged = serial.contains("init: terminal/2 has ")
        && serial.contains("init: shell/2 was stopped, because it needs terminal/2")
        && serial.matches("was stopped, because").count() == 1;
    check(
        is_logged,
        "the log does not say it, or says more",
        &[serial],
    )
}

/// Tools get only what the shell allows, and pass on only what they have.
fn permissions(person: &mut Person) -> Result {
    person.expect("probe power", &["power: NotAllowed"])?;
    person.expect("probe files", &["everything outside was refused"])
}

/// A program that does not come from `/bin` is untrusted. It runs only if the kernel can protect
/// others from it.
fn untrusted(person: &mut Person) -> Result {
    person.expect("mkdir u; cp /bin/ls /bin/ps /bin/spin u", &[])?;
    let serial = person.machine.serial()?;
    if serial.contains(qemu::PROTECTED) {
        person.expect("u/ls u; echo $?", &["ls  ps  spin", "0"])?;
        person.expect("u/ls u | wc -l", &["3"])?;
        // The copy may not see other programs, although `ps` in `/bin` may.
        let printed = person.run("u/ps")?;
        let is_refused = matches!(&printed[..], [row] if row.starts_with("ps: "));
        check(is_refused, "a copy of `ps` was not refused", &printed)?;

        person.switch("2")?;
        person.wait_for("terminal 2", COMMAND, is_waiting)?;
        person.type_line("u/spin")?;
        person.control.press(&["ret"])?;
        person.switch("1")?;
        person.wait_for("terminal 1", COMMAND, is_waiting)?;
        let printed = person.run("ps")?;
        let marked: Vec<&String> = printed.iter().filter(|row| row.contains('!')).collect();
        let is_right = matches!(marked[..], [row] if row.ends_with(" spin"));
        check(is_right, "`ps` does not mark `spin` alone", &printed)?;
        person.switch("2")?;
        person.control.press(&["ctrl", "c"])?;
        person.wait_for("the prompt after Ctrl+C", REACTION, is_waiting)?;
        person.switch("1")?;
        person.wait_for("terminal 1 again", COMMAND, is_waiting)?;
    } else {
        check(
            serial.contains(qemu::NOT_PROTECTED),
            "the kernel says nothing about untrusted programs",
            &[serial],
        )?;
        let why = "u/ls: untrusted, and this processor offers no protection";
        person.expect("u/ls; echo $?", &[why, "126"])?;
    }
    // The path does not matter, only the file.
    person.expect("/bin/../bin/ls u", &["ls  ps  spin"])?;
    person.expect("rm -r u", &[])
}

/// `ps`, `free`, `date` and `sleep`, and no memory is lost by 200 programs.
fn tools(person: &mut Person) -> Result {
    let printed = person.run("ps")?;
    let has = |name: &str| {
        printed
            .iter()
            .any(|row| row.split_whitespace().last() == Some(name))
    };
    let names = ["init", "log", "files", "terminal/4", "shell/1", "ps"];
    check(
        names.into_iter().all(has),
        "`ps` leaves out somebody",
        &printed,
    )?;
    let printed = person.run("date")?;
    let is_date = matches!(&printed[..], [row] if row.contains(" UTC 20"));
    check(is_date, "no date", &printed)?;
    person.type_line("sleep 2")?;
    let start = Instant::now();
    person.control.press(&["ret"])?;
    person.wait_for("the end of `sleep 2`", COMMAND, is_waiting)?;
    let slept = start.elapsed();
    check(
        (Duration::from_secs(2)..Duration::from_secs(3)).contains(&slept),
        &format!("`sleep 2` took {slept:?}"),
        &[],
    )?;

    let line = ["ls > /home/x"; 10].join("; ");
    // The first time, servers may keep memory that they need from then on.
    person.run(&line)?;
    let before = person.run("free")?;
    let numbers = before
        .last()
        .map_or("", |row| row.trim_start_matches("RAM:"));
    let numbers: Vec<u64> = numbers
        .split_whitespace()
        .filter_map(|number| number.parse().ok())
        .collect();
    let is_right =
        matches!(numbers[..], [all, used, free] if used > 0 && free > 0 && used + free == all);
    check(is_right, "`free` does not say how much is free", &before)?;
    for _ in 0..20 {
        person.run(&line)?;
    }
    let after = person.run("free")?;
    check(
        before == after,
        "after 200 programs, less RAM is free",
        &[before, after].concat(),
    )
}

/// Several programs at once, with more text than all pipes can hold.
fn pipelines(person: &mut Person) -> Result {
    // 1,536 lines with 10 bytes, and one with 7.
    person.expect("echo 012345678 > big; echo needle > one", &[])?;
    for _ in 0..3 {
        let line = "cat big big big big big big big big > more; mv more big";
        person.expect(line, &[])?;
    }
    person.expect(
        "cat big one big big > more; mv more big; wc -c < big",
        &["15367"],
    )?;
    let line = "cat big big big big big big big big big big | cat | wc -l";
    person.expect(line, &["15370"])?;
    person.expect("cat big big | grep needle | wc -l", &["2"])?;
    // `cat` would go on for ever if nobody told it that nobody reads.
    person.expect(
        "cat big big big big big big big big | head -n 1",
        &["012345678"],
    )?;
    person.expect("cat none 2> why || cat why", &["cat: none: not found"])?;
    person.expect("ls | grep zzz; echo $?", &["1"])?;
    stop(person, "spin | cat | spin")?;
    person.expect("rm big one why; ls", &["x"])?;

    // No memory is lost by 200 pipelines.
    // They fit into one row, because nobody can see a space at the end of a row.
    let line = ["ls | cat | wc -l > n"; 4].join("; ");
    person.run(&line)?;
    let before = person.run("free")?;
    for _ in 0..50 {
        person.run(&line)?;
    }
    let after = person.run("free")?;
    check(
        before == after,
        "after 200 pipelines, less RAM is free",
        &[before, after].concat(),
    )?;
    person.expect("rm n", &[])
}

/// As many programs that never wait as one line of the shell can have.
const SPINS: usize = 7;

/// The terminals in which these run.
const BUSY: [&str; 3] = ["1", "3", "4"];

/// In three terminals, as many programs compute as the shells can start. The fourth one still
/// answers at once, and `ps` says who uses whose share.
fn busy_terminals(person: &mut Person) -> Result {
    let line = ["spin"; SPINS].join(" | ");
    for number in BUSY {
        person.switch(number)?;
        person.wait_for("another terminal", COMMAND, is_waiting)?;
        person.type_line(&line)?;
        person.control.press(&["ret"])?;
    }
    person.switch("2")?;
    person.wait_for("terminal 2", COMMAND, is_waiting)?;
    // All of them have started and used some time by then.
    thread::sleep(Duration::from_secs(1));
    for _ in 0..5 {
        let printed = person.run_within("ls", REACTION)?;
        check(printed == ["x"], "`ls` prints something else", &printed)?;
    }
    let shells = person.run("ps | grep shell")?;
    let spins = person.run("ps | grep spin")?;
    check_shares(&shells, &spins)?;
    for number in BUSY {
        person.switch(number)?;
        person.wait_for("the line that computes", COMMAND, |rows| {
            rows.last().is_some_and(|row| row.contains(&line))
        })?;
        person.control.press(&["ctrl", "c"])?;
        person.wait_for("the prompt after Ctrl+C", REACTION, is_waiting)?;
    }
    person.switch("1")?;
    person.wait_for("terminal 1", COMMAND, is_waiting)?;
    person.expect("echo $?", &["130"])
}

/// Checks the rows of `ps` for the four shells, and for the programs that compute in three of
/// them. Each shell has a share of its own, which its programs use too.
fn check_shares(shells: &[String], spins: &[String]) -> Result {
    let split = |rows: &[String]| -> Vec<Vec<String>> {
        let words = |row: &String| row.split_whitespace().map(String::from).collect();
        rows.iter().map(words).collect()
    };
    let mut busy = Vec::new();
    let split_shells = split(shells);
    for row in &split_shells {
        let [number, _, _, _, share, seconds, _] = &row[..] else {
            return check(false, "a shell has no share of its own", shells);
        };
        check(share == "12.5", "a shell has another share", shells)?;
        // The programs have computed for a second at least, and an eighth of that is theirs.
        if seconds.parse().is_ok_and(|seconds: f64| seconds >= 0.1) {
            busy.push(number);
        }
    }
    check(split_shells.len() == 4, "there are not four shells", shells)?;
    let mut counts = vec![0; busy.len()];
    for row in split(spins) {
        let [_, creator, _, _, of, owner, _] = &row[..] else {
            return check(false, "a program has a share of its own", spins);
        };
        let place = busy.iter().position(|shell| *shell == owner);
        let count = place.and_then(|place| counts.get_mut(place));
        let is_right = of == "of" && owner == creator;
        check(
            is_right && count.is_some(),
            "a program uses a wrong share",
            spins,
        )?;
        if let Some(count) = count {
            *count += 1;
        }
    }
    let used = counts.iter().filter(|count| **count == SPINS).count();
    let all: usize = counts.iter().sum();
    let is_right = used == BUSY.len() && all == BUSY.len() * SPINS;
    check(is_right, "not every program that computes is there", spins)
}

/// A server with a higher priority than all shells and tools computes without end. The others go
/// on, although nobody stops it.
fn hanging_server(person: &mut Person) -> Result {
    person.switch("2")?;
    person.wait_for("terminal 2", COMMAND, is_waiting)?;
    person.type_line("probe hang-terminal")?;
    person.control.press(&["ret"])?;
    thread::sleep(Duration::from_millis(500));
    person.switch("1")?;
    person.wait_for("terminal 1", COMMAND, is_waiting)?;
    // Nobody but the shell and its tools has to wait for the time of terminal 1.
    for number in ["one", "two", "three"] {
        let printed = person.run_within(&format!("echo {number} | cat"), REACTION)?;
        check(printed == [number], "`cat` prints something else", &printed)?;
    }
    let printed = person.run("ps | grep terminal/2")?;
    let is_running = matches!(&printed[..], [row] if row.contains("running"));
    check(is_running, "terminal 2 does not run", &printed)
}

/// The log says whether the disk can write to all RAM. With an IOMMU, it has not even tried until
/// now.
fn limits_of_the_disk(person: &mut Person) -> Result {
    let serial = person.machine.serial()?;
    let is_warned = serial.contains("init: WARN the disk can write to all RAM");
    let is_right = match person.iommu.report() {
        None => serial.contains("hyle: devices are not limited: ") && is_warned,
        Some(report) => serial.contains(report) && !is_warned && !serial.contains("blocked: "),
    };
    check(
        is_right,
        "the log says something else about what devices reach",
        &[serial],
    )
}

/// Returns whether the log says that the driver of the disk has ended after it was in use. While
/// `init` looks for the right disk, a driver ends for each of them, and that line names the disk.
fn has_ended(person: &Person, serial: &str) -> bool {
    let start = format!("init: {} has ", person.driver);
    let mut lines = serial.lines();
    lines.any(|line| line.contains(&start) && !line.contains(" at the disk "))
}

/// With an IOMMU, a disk cannot write to an address that does not belong to its driver, and the log
/// names both. Then everything goes on. Without one, the disk would reach it, so this does nothing.
fn wrong_address(person: &mut Person) -> Result {
    if person.iommu == Iommu::None {
        return Ok(());
    }
    // The driver sends one more request for that, of which nobody else hears.
    let text = "send the disk to a wrong address";
    person.expect(&format!("echo {text} > bad; cat bad; rm bad"), &[text])?;
    let serial = person.machine.serial()?;
    let is_named = |line: &str| {
        line.starts_with("blocked: device 00:") && line.ends_with(&format!(" {WRONG_ADDRESS:#x}"))
    };
    check(
        serial.lines().any(is_named) && !has_ended(person, &serial),
        "the log does not name the device and the address, or the driver has ended",
        &[serial],
    )
}

/// After a crash of the driver, files work again without a restart, and the shell goes on.
fn crash_of_the_driver(person: &mut Person) -> Result {
    person.expect(&format!("echo {KEPT} > kept"), &[])?;
    let text = "crash the driver of the disk";
    let printed = person.run(&format!("echo {text} > bad"))?;
    let has_failed = printed.concat().contains("the disk does not work");
    check(
        has_failed,
        "nobody has said that the disk has failed",
        &printed,
    )?;
    person.expect("cat kept", &[KEPT])?;
    person.expect("echo more > new; cat new; rm new", &["more"])?;
    let serial = person.machine.serial()?;
    let is_logged = has_ended(person, &serial) && !serial.contains("cannot be reset");
    check(
        is_logged,
        "the log does not say it, or says more",
        &[serial],
    )?;
    person.run("rm bad").map(drop)
}

/// `reboot` starts the computer again, and the files are still there.
fn restart(person: &mut Person) -> Result {
    person.expect("ls", &["kept  x"])?;
    let count = |serial: String| serial.matches("hyle: booted").count();
    let before = count(person.machine.serial()?);
    person.type_line("reboot")?;
    person.control.press(&["ret"])?;
    // The screen alone does not tell a restart from a new shell.
    let start = Instant::now();
    while count(person.machine.serial()?) == before {
        check(
            start.elapsed() < START,
            "the computer has not restarted",
            &[],
        )?;
        thread::sleep(PAUSE);
    }
    person.wait_for("the first prompt again", START, |rows| rows == [PROMPT])?;
    person.expect("ls", &["kept  x"])?;
    person.expect("cat kept", &[KEPT])
}

/// Writes a text with the editor.
fn editing(person: &mut Person) -> Result {
    person.type_line("edit text")?;
    person.control.press(&["ret"])?;
    person.wait_for("the editor", COMMAND, |rows| {
        rows.last().is_some_and(|row| row.contains("text")) && !is_waiting(rows)
    })?;
    person.control.type_text("one")?;
    person.control.press(&["ret"])?;
    person.control.type_text("two")?;
    person.control.press(&["ret"])?;
    person.wait_for("two rows of text", COMMAND, |rows| {
        rows.starts_with(&["one".to_owned(), "two".to_owned()])
    })?;
    person.control.press(&["ctrl", "s"])?;
    person.control.press(&["ctrl", "q"])?;
    person.wait_for("the prompt after the editor", COMMAND, is_waiting)?;
    person.expect("cat text", &["one", "two"])
}

/// What was finished before is there after the power was cut.
fn after_a_cut(person: &mut Person) -> Result {
    person.wait_for_start()?;
    person.expect("ls", &["kept  text  x"])?;
    person.expect("cat kept text", &[KEPT, "one", "two"])
}

/// Another program that knows RedoxFS finds the same files.
fn check_from_outside(path: &Path) -> Result {
    let files = disk::read(path)?;
    let texts: Vec<_> = files
        .iter()
        .filter(|(name, _)| name != "x")
        .map(|(name, contents)| (name.as_str(), contents.as_deref()))
        .collect();
    let kept = format!("{KEPT}\n");
    let expected = [
        ("kept", Some(kept.as_bytes())),
        ("text", Some(&b"one\ntwo\n"[..])),
    ];
    if texts == expected {
        Ok(())
    } else {
        Err(format!("the disk has other files: {texts:?}"))
    }
}

/// Files work in RAM, and the log says that they will be lost.
fn without_a_disk(person: &mut Person) -> Result {
    in_ram(person, "init: there is no virtio disk")
}

/// The same with a disk that is not used.
fn foreign_disk(person: &mut Person) -> Result {
    in_ram(person, "files: the disk is not used, because ")
}

/// Checks that files are in RAM, and that the log says why.
fn in_ram(person: &mut Person, reason: &str) -> Result {
    person.wait_for_start()?;
    person.expect("echo a > b; cat b; ls", &["a", "b"])?;
    let serial = person.machine.serial()?;
    let is_logged = serial.contains(reason) && serial.contains("will be lost");
    check(is_logged, "the log does not say why", &[serial])
}

/// Nothing can be written until something is removed. The settings are on this disk too.
fn full_disk(person: &mut Person) -> Result {
    person.wait_for_start()?;
    let printed = person.run("echo a > b")?;
    let has_failed = printed.concat().contains("no room");
    check(has_failed, "a full disk has taken a file", &printed)?;
    person.expect("rm filler; echo a > b; cat b", &["a"])?;

    let printed = person.run("date")?;
    let is_date = matches!(&printed[..], [row] if row.contains(" +01:00 20"));
    check(is_date, "`date` does not know the time zone", &printed)?;
    let serial = person.machine.serial()?;
    let line = "init: /home/settings.conf, line 1: wrong value";
    check(
        serial.contains(line),
        "the log does not name the mistake",
        &[serial],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str) -> Vec<String> {
        text.lines().map(String::from).collect()
    }

    /// What `ps` prints for the shells and the programs that compute in three of them.
    fn example() -> (String, String) {
        let shells = "\
            15  1  running  3000  12.5  1.250  shell/1\n\
            16  1  running   700  12.5  0.050  shell/2\n\
            17  1  running  3000  12.5  1.150  shell/3\n\
            18  1  running  3000  12.5  1.050  shell/4\n";
        let mut spins = String::new();
        for (index, shell) in [15, 17, 18].into_iter().enumerate() {
            for number in 0..SPINS {
                let number = 30 + index * SPINS + number;
                spins += &format!("{number}  {shell}  running  320  of {shell}    spin\n");
            }
        }
        (shells.into(), spins)
    }

    #[test]
    fn the_shares_of_the_example_are_right() {
        let (shells, spins) = example();
        assert_eq!(check_shares(&rows(&shells), &rows(&spins)), Ok(()));
    }

    #[test]
    fn wrong_shares_are_noticed() {
        let (shells, spins) = example();
        for (old, new) in [
            ("12.5  1.150", "of 1"),
            ("12.5  1.150", "12.0  1.150"),
            ("1.150", "0.010"),
            ("18  1  running  3000  12.5  1.050  shell/4\n", ""),
        ] {
            assert!(shells.contains(old));
            let shells = shells.replace(old, new);
            assert!(
                check_shares(&rows(&shells), &rows(&spins)).is_err(),
                "{new}"
            );
        }
        for (old, new) in [
            ("30  15  running  320  of 15    spin\n", ""),
            ("30  15  running  320  of 15", "30  15  running  320  of 1"),
            ("30  15  running  320  of 15", "30  15  running  320  of 16"),
            (
                "30  15  running  320  of 15",
                "30  15  running  320  2.0  0.1",
            ),
            ("30  15  running  320  of 15", "30  17  running  320  of 17"),
        ] {
            assert!(spins.contains(old));
            let spins = spins.replace(old, new);
            assert!(
                check_shares(&rows(&shells), &rows(&spins)).is_err(),
                "{new}"
            );
        }
    }
}
