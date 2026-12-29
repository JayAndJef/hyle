//! Unix programs: building the C library and foreign programs, and trying them out.
//!
//! Each folder in `ports/` holds how to get and build one of them. `ports/README.md` describes what
//! is in there.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use archive::Contents;

use crate::Result;
use crate::qemu::{Build, Image, Iommu, copy, write};
use crate::run::{PROGRAM_TARGET, command, logged, root, work_dir};
use crate::scripts::SCRIPTS;
use crate::system::Person;

/// The C library. All others need it.
const LIBRARY: &str = "musl";
/// The folder of a port with its source, if that is a submodule.
const MODULE: &str = "src";
/// A file in a folder of `ports/` with the names of others, whose libraries it uses.
const NEEDS: &str = "needs";
/// The folder in which a finished program puts what is only for others that need it.
const FOR_OTHERS: &str = "for-others";
/// The name of our own tests of it, which are in `user/unix/posix`.
const TESTS: &str = "posix-tests";
/// How many programs are built at the same time. `configure` uses only one processor.
const AT_ONCE: usize = 4;
/// How long a line may take.
const LINE: Duration = Duration::from_secs(120);
/// Where the archives of GNU programs are.
const GNU: &str = "https://ftp.gnu.org/gnu/";
/// An address of GNU with the same folders, which leads to a server nearby.
const GNU_MIRROR: &str = "https://ftpmirror.gnu.org/";
/// When `curl` gives up: if no server answers for 10 seconds, or if less than 1,000 bytes come in
/// each second for 20 seconds. Without this, it can wait for ever.
const PATIENCE: [&str; 6] = [
    "--connect-timeout",
    "10",
    "--speed-limit",
    "1000",
    "--speed-time",
    "20",
];
/// Byte 7 of a file, by which Hyle knows a Unix program.
const MARK: u8 = 72;
/// What `configure` gets from us, in most programs.
const CONFIGURE: &str =
    "--host=x86_64-pc-linux-musl --build=x86_64-pc-linux-gnu --prefix=/usr CC=hyle-cc";
/// The two functions by which the C library and the layer below know each other.
const DOORS: [&str; 2] = ["_start", "__hyle_syscall"];

/// A file or link for `/usr`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Owned {
    /// The bytes of a file.
    File(Vec<u8>),
    /// Where a link leads.
    Link(String),
}

impl Owned {
    /// Returns it in the form for the archive.
    #[must_use]
    pub fn contents(&self) -> Contents<'_> {
        match self {
            Self::File(bytes) => Contents::File(bytes),
            Self::Link(target) => Contents::Link(target),
        }
    }
}

/// Where everything is that this file builds.
fn folder() -> PathBuf {
    root().join("target/unix")
}

/// Where the finished files of one port are.
pub fn out_of(port: &str) -> PathBuf {
    folder().join("out").join(port)
}

/// Returns the names of all foreign programs, in the order of the alphabet, without the library.
///
/// # Errors
/// Fails if `ports/` cannot be read.
fn programs() -> Result<Vec<String>> {
    let mut names = Vec::new();
    for path in inside(&root().join("ports"))? {
        if path.join("build.sh").exists() && !path.ends_with(LIBRARY) {
            names.push(name_of(&path));
        }
    }
    Ok(names)
}

/// Builds the library and these foreign programs, or all if none is named. What has not changed
/// is not built again.
///
/// # Errors
/// Fails if something cannot be fetched or built.
pub fn build(names: &[String]) -> Result<String> {
    let all = programs()?;
    if let Some(name) = names.iter().find(|name| !all.contains(name)) {
        return Err(format!("there is no ports/{name}/build.sh"));
    }
    build_port(LIBRARY, 0)?;
    let tools = join_with_layer()?;
    build_tests(tools)?;
    let names = if names.is_empty() { &all } else { names };
    // Those that others need come first, so that no two of the threads below build the same one.
    for name in names {
        for need in needs_of(&root().join("ports").join(name))? {
            build_port(&need, tools)?;
        }
    }
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(|| {
                while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(error) = build_port(name, tools) {
                        println!("ERROR {name}: {error}");
                        let mut failed = failed.lock().unwrap_or_else(PoisonError::into_inner);
                        failed.push(name.as_str());
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap_or_else(PoisonError::into_inner);
    if !failed.is_empty() {
        return Err(format!("not built: {}", failed.join(", ")));
    }
    let ready = all.iter().filter(|name| out_of(name).exists());
    let ready: Vec<&str> = ready.map(String::as_str).collect();
    Ok(format!("ready for /usr: {}", ready.join(", ")))
}

/// Builds the layer below the library, and puts everything that a compiler for Hyle needs into
/// `target/unix/tools`. Returns a number that changes with the contents.
fn join_with_layer() -> Result<u64> {
    let mut cargo = command("cargo", &["rustc", "--release", "-p", "unix"]);
    cargo.args(["--features", "program", "--crate-type", "staticlib"]);
    cargo.args(["--target", PROGRAM_TARGET]);
    cargo.env(
        "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
        "-C relocation-model=static",
    );
    logged("unix-layer", &mut cargo)?;
    let layer = root().join(format!("target/{PROGRAM_TARGET}/release/libunix.a"));

    // The layer becomes one file without names, so that none of it can collide with names in a
    // program.
    let whole = work_dir()?.join("unix-layer.o");
    let mut link = command("ld", &["-r", "--gc-sections"]);
    link.args(DOORS.map(|name| format!("--undefined={name}")));
    logged("unix-layer", link.arg("-o").arg(&whole).arg(&layer))?;

    let tools = folder().join("tools");
    new_folder(&tools.join("bin"))?;
    let library = out_of(LIBRARY);
    for part in ["include", "lib"] {
        let _ = fs::remove_dir_all(tools.join(part));
        copy_all(&library.join(part), &tools.join(part))?;
    }
    let start = tools.join("lib/crt1.o");
    let mut trim = command("objcopy", &["--strip-unneeded"]);
    trim.args(
        [
            ".eh_frame*",
            ".gcc_except_table*",
            ".comment",
            ".note*",
            // Code in a form for the compiler, which nobody needs any more. It is 1.8 MB.
            ".llvmbc",
            ".llvmcmd",
        ]
        .map(|section| format!("--remove-section={section}")),
    );
    trim.args(DOORS.map(|name| format!("--keep-global-symbol={name}")));
    logged("unix-layer", trim.arg(&whole).arg(&start))?;
    let script = tools.join("lib/hyle.ld");
    copy(&root().join("user/unix/linker.ld"), &script)?;
    let compiler = tools.join("bin/hyle-cc");
    copy(&root().join("ports/hyle-cc"), &compiler)?;

    let mut hash = DefaultHasher::new();
    stamp_of(LIBRARY).hash(&mut hash);
    for file in [start, script, compiler] {
        read(&file)?.hash(&mut hash);
    }
    Ok(hash.finish())
}

/// Where the number is that says from what a port was built.
fn stamp_of(port: &str) -> Option<String> {
    fs::read_to_string(folder().join("stamps").join(port)).ok()
}

/// Builds one port, unless nothing has changed. `tools` stands for the compiler and the library.
/// Returns whether it was built.
fn build_port(port: &str, tools: u64) -> Result {
    let recipe = root().join("ports").join(port);
    let needs = needs_of(&recipe)?;
    let mut hash = DefaultHasher::new();
    tools.hash(&mut hash);
    for need in &needs {
        build_port(need, tools).map_err(|error| format!("{port} needs {need}: {error}"))?;
        stamp_of(need).hash(&mut hash);
    }
    for path in inside(&recipe)?.iter().filter(|path| path.is_file()) {
        (name_of(path), read(path)?).hash(&mut hash);
    }
    if recipe.join(MODULE).exists() {
        commit_of(port)?.hash(&mut hash);
    }
    let stamp = hash.finish().to_string();
    if stamp_of(port).as_ref() == Some(&stamp) {
        return Ok(());
    }
    let (stamps, source, out) = (
        folder().join("stamps"),
        folder().join("source").join(port),
        out_of(port),
    );
    new_folder(&stamps)?;
    let _ = fs::remove_file(stamps.join(port));
    empty(&source)?;
    empty(&out)?;
    unpack(port, &recipe, &source)?;
    for patch in inside(&recipe)? {
        if patch.extension().is_some_and(|end| end == "patch") {
            let mut apply = Command::new("patch");
            apply.args(["--strip=1", "--input"]).arg(&patch);
            logged(&format!("unix-{port}"), apply.current_dir(&source))?;
        }
    }
    logged(
        &format!("unix-{port}"),
        &mut in_a_box(&recipe, &source, &out, &needs),
    )?;
    // Later steps follow these names outside of the box, where a link could lead anywhere.
    for name in [FOR_OTHERS, "usr", "bin"] {
        if out.join(name).is_symlink() {
            return Err(format!(
                "{port} has made a link instead of the folder {name}"
            ));
        }
    }
    if port != LIBRARY {
        finish_all(&out)?;
    }
    write(&stamps.join(port), stamp.as_bytes())?;
    println!("built {port}");
    Ok(())
}

/// Returns the names of the programs whose libraries this one uses.
fn needs_of(recipe: &Path) -> Result<Vec<String>> {
    let path = recipe.join(NEEDS);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = String::from_utf8(read(&path)?).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text.split_whitespace().map(str::to_owned).collect())
}

/// Describes a call to a program that sees the programs of this computer in `/usr`, but neither the
/// network nor your files. The caller adds what else it sees, and which program that is.
pub fn box_with_tools() -> Command {
    let mut bwrap = command("bwrap", &["--unshare-all", "--die-with-parent"]);
    bwrap.args(["--clearenv", "--ro-bind", "/usr", "/usr"]);
    for name in ["bin", "lib", "lib64"] {
        bwrap.args([
            "--symlink".to_owned(),
            format!("usr/{name}"),
            format!("/{name}"),
        ]);
    }
    // On Debian and Ubuntu, `awk` and others are links that lead through this folder.
    let links = "/etc/alternatives";
    bwrap.args(["--ro-bind-try", links, links]);
    bwrap.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    bwrap.args(["--setenv", "PATH", "/usr/bin"]);
    bwrap
}

/// Describes a call to `build.sh` of a port. It sees the programs of this computer, but neither the
/// network nor the files of the user, and can only write to its own two folders.
fn in_a_box(recipe: &Path, source: &Path, out: &Path, needs: &[String]) -> Command {
    let jobs = thread::available_parallelism().map_or(1, usize::from);
    let tools = folder().join("tools");
    // For the library, this is still empty.
    let _ = fs::create_dir_all(&tools);
    let mut bwrap = box_with_tools();
    for (kind, from, to) in [
        ("--ro-bind", tools.as_path(), "/hyle"),
        ("--ro-bind", recipe, "/port"),
        ("--bind", source, "/src"),
        ("--bind", out, "/out"),
    ] {
        bwrap.arg(kind).arg(from).arg(to);
    }
    for need in needs {
        bwrap.arg("--ro-bind").arg(out_of(need).join(FOR_OTHERS));
        bwrap.arg(format!("/needs/{need}"));
    }
    for (name, value) in [
        ("PATH", "/hyle/bin:/usr/bin"),
        ("HOME", "/tmp"),
        ("LC_ALL", "C"),
        // The libraries of this computer are not for Hyle, so `pkg-config` must not find them.
        ("PKG_CONFIG_LIBDIR", "/needs"),
        // Some programs contain the time when they were built.
        ("SOURCE_DATE_EPOCH", "0"),
        ("CONFIGURE", CONFIGURE),
        ("JOBS", &jobs.to_string()),
        ("OUT", "/out"),
    ] {
        bwrap.args(["--setenv", name, value]);
    }
    bwrap.args(["--chdir", "/src", "sh", "-e", "/port/build.sh"]);
    bwrap
}

/// Puts the source of a port into an empty folder.
///
/// A port with neither of the following has all it needs in its own folder. Otherwise, the source
/// comes from a submodule in `src`, or from the address in the file `source`, whose second line
/// is the SHA-256 of the archive there.
fn unpack(port: &str, recipe: &Path, folder: &Path) -> Result {
    let log = format!("unix-{port}");
    let Some(archive) = archive_of(port, recipe)? else {
        return Ok(());
    };
    let mut tar = command("tar", &["--extract", "--strip-components=1", "--file"]);
    logged(&log, tar.arg(&archive).arg("--directory").arg(folder))
}

/// Returns the archive with the source of a port, and gets it first if it is missing. A port with
/// nothing but our own files has none.
fn archive_of(port: &str, recipe: &Path) -> Result<Option<PathBuf>> {
    let log = format!("unix-{port}");
    let archive = if recipe.join("source").exists() {
        fetch(port, &recipe.join("source"))?
    } else if !recipe.join(MODULE).exists() {
        return Ok(None);
    } else {
        let module = format!("ports/{port}/{MODULE}");
        let commit = commit_of(port)?;
        if !recipe.join(MODULE).join(".git").exists() {
            let mut update = command("git", &["submodule", "update", "--init", "--depth", "1"]);
            logged(&log, update.arg("--").arg(&module))?;
        }
        // After an update of this repository, the submodule can still have the last version. What
        // is checked out there stays as it is.
        let object = format!("{commit}^{{commit}}");
        let mut look = command("git", &["-C", &module, "cat-file", "-e", &object]);
        if logged(&log, &mut look).is_err() {
            let fetch = ["-C", &module, "fetch", "--depth", "1", "origin", &commit];
            logged(&log, &mut command("git", &fetch))?;
        }
        // Only what belongs to the version, and nothing that somebody has left there.
        let archive = work_dir()?.join(format!("{port}.tar"));
        let mut pack = command("git", &["-C", &module, "archive", "--prefix=src/"]);
        logged(&log, pack.arg("--output").arg(&archive).arg(&commit))?;
        archive
    };
    Ok(Some(archive))
}

/// Packs what the Unix programs are made of into one file: the archives with their sources, and the
/// folder `ports` with our changes and the scripts that build them. Whoever publishes an image with
/// these programs must offer that.
///
/// # Errors
/// Fails if a source cannot be fetched, or the file cannot be written.
pub fn pack_sources(file: &Path) -> Result {
    let folder = work_dir()?.join("unix-source");
    empty(&folder)?;
    let ports = folder.join("ports");
    new_folder(&ports)?;
    let archives = folder.join("archives");
    new_folder(&archives)?;
    for entry in inside(&root().join("ports"))? {
        if !entry.is_dir() {
            copy(&entry, &ports.join(name_of(&entry)))?;
            continue;
        }
        let port = name_of(&entry);
        if let Some(archive) = archive_of(&port, &entry)? {
            copy(&archive, &archives.join(name_of(&archive)))?;
        }
        let to = ports.join(&port);
        new_folder(&to)?;
        for part in inside(&entry)? {
            // The source in a submodule is in its archive already.
            if part.is_file() {
                copy(&part, &to.join(name_of(&part)))?;
            }
        }
    }
    let mut tar = command("tar", &["--create", "--xz", "--file"]);
    tar.arg(file).arg("--directory").arg(&folder);
    logged("unix-source", tar.args(["ports", "archives"]))
}

/// Returns the commit of the submodule of a port, as this repository names it.
fn commit_of(port: &str) -> Result<String> {
    let module = format!("ports/{port}/{MODULE}");
    let list = ["ls-files", "--stage", "--", &module];
    let output = command("git", &list).output();
    let output = output.map_err(|error| format!("cannot start git: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    // The kind for a submodule, the commit, 0 and the path.
    let mut words = text.split_whitespace();
    match (words.next(), words.next()) {
        (Some("160000"), Some(commit)) => Ok(commit.to_owned()),
        _ => Err(format!("{module} is no submodule")),
    }
}

/// Downloads an archive into `vendor/`, unless it is there, and checks its SHA-256.
fn fetch(port: &str, source: &Path) -> Result<PathBuf> {
    let text = String::from_utf8_lossy(&read(source)?).into_owned();
    let mut lines = text.lines();
    let (Some(address), Some(sum)) = (lines.next(), lines.next()) else {
        return Err(format!(
            "{} needs an address and a SHA-256",
            source.display()
        ));
    };
    let name = address.rsplit('/').next().unwrap_or(port);
    let vendor = root().join("vendor");
    new_folder(&vendor)?;
    let archive = vendor.join(name);
    let log = format!("unix-{port}");
    let sums = work_dir()?.join(format!("{port}.sha256"));
    let check = |file: &Path| -> Result {
        write(&sums, format!("{sum}  {}\n", file.display()).as_bytes())?;
        logged(&log, command("sha256sum", &["--check"]).arg(&sums))
    };
    if !archive.exists() {
        let part = vendor.join(format!("{name}.part"));
        download(&log, &addresses(address), &part, check)?;
        fs::rename(&part, &archive)
            .map_err(|e| format!("cannot rename {}: {e}", part.display()))?;
    }
    check(&archive)?;
    Ok(archive)
}

/// Returns all addresses of an archive, in the order in which to try them.
fn addresses(address: &str) -> Vec<String> {
    let mirror = address.strip_prefix(GNU);
    let mirror = mirror.map(|path| format!("{GNU_MIRROR}{path}"));
    [address.to_owned()].into_iter().chain(mirror).collect()
}

/// Downloads a file from the first of these addresses that has the right one, as `check` says.
///
/// # Errors
/// Fails if none has it, and says for each one why.
fn download(
    log: &str,
    addresses: &[String],
    file: &Path,
    check: impl Fn(&Path) -> Result,
) -> Result {
    let mut reasons = Vec::new();
    for address in addresses {
        let mut curl = command(
            "curl",
            &["--fail", "--silent", "--show-error", "--location"],
        );
        curl.args(PATIENCE).arg("--output").arg(file).arg(address);
        match logged(log, &mut curl).and_then(|()| check(file)) {
            Ok(()) => return Ok(()),
            Err(reason) => reasons.push(format!("{address}: {reason}")),
        }
    }
    Err(reasons.join("; "))
}

/// Counts the instructions in a file that call a kernel.
fn calls_in(file: &Path) -> Result<usize> {
    let mut list = Command::new("objdump");
    list.args(["--disassemble", "--no-show-raw-insn"]).arg(file);
    let output = list
        .output()
        .map_err(|e| format!("cannot start objdump: {e}"))?;
    if !output.status.success() {
        return Err(format!("objdump cannot read {}", file.display()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.lines().filter(|line| is_call(line)).count())
}

/// Returns whether a line of `objdump` is an instruction that calls a kernel, on Linux or here.
fn is_call(line: &str) -> bool {
    let Some((_, instruction)) = line.split_once(":\t") else {
        return false;
    };
    let mut words = instruction.split_whitespace();
    match words.next() {
        Some("syscall" | "sysenter") => true,
        Some("int") => words.next() == Some("$0x80"),
        _ => false,
    }
}

/// Makes all programs in a folder ready for Hyle: without names for a debugger, and with the mark.
///
/// # Errors
/// Fails if a program calls a kernel outside of the layer. What it means there would be a request
/// to Linux, and Hyle's kernel would take it for another one.
fn finish_all(folder: &Path) -> Result {
    finish_with(folder, calls_in(&self::folder().join("tools/lib/crt1.o"))?)
}

/// Does that, if the layer has this many calls.
fn finish_with(folder: &Path, calls: usize) -> Result {
    for path in inside(folder)? {
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            finish_with(&path, calls)?;
            continue;
        }
        let file = read(&path)?;
        // `tcc` brings parts of programs, which are of type 1. They cannot run by themselves.
        if !file.starts_with(b"\x7fELF") || file.get(16) == Some(&1) {
            continue;
        }
        let found = calls_in(&path)?;
        if found != calls {
            return Err(format!(
                "{} calls a kernel in {found} places, and the layer in {calls}",
                path.display()
            ));
        }
        logged("unix-strip", command("strip", &[]).arg(&path))?;
        let mut file = read(&path)?;
        // `strip` has written a new header.
        *file.get_mut(7).ok_or("a program is too short")? = MARK;
        write(&path, &file)?;
    }
    Ok(())
}

/// Compiles the tests of the C library, if something has changed.
fn build_tests(tools: u64) -> Result {
    let folder = root().join("user/unix/posix");
    let mut hash = DefaultHasher::new();
    tools.hash(&mut hash);
    let sources = inside(&folder)?;
    for path in &sources {
        (name_of(path), read(path)?).hash(&mut hash);
    }
    let stamp = hash.finish().to_string();
    if stamp_of(TESTS).as_ref() == Some(&stamp) {
        return Ok(());
    }
    // Without it, what a failed attempt has left would count as finished.
    let _ = fs::remove_file(self::folder().join("stamps").join(TESTS));
    let out = out_of(TESTS);
    empty(&out)?;
    let programs = out.join("usr/bin");
    new_folder(&programs)?;
    let compiler = self::folder().join("tools/bin/hyle-cc");
    for path in sources {
        let name = name_of(&path);
        let Some(name) = name.strip_suffix(".c") else {
            continue;
        };
        let mut compile = Command::new(&compiler);
        compile.args(["-std=gnu17", "-Wall", "-Wextra", "-O2", "-o"]);
        compile.arg(programs.join(format!("posix-{name}")));
        logged("unix-tests", compile.arg(&path))?;
    }
    finish_all(&out)?;
    write(&self::folder().join("stamps").join(TESTS), stamp.as_bytes())
}

/// Returns everything for `/usr` that has been built, with the names in the archive. That can be with
/// the tests of the C library.
///
/// # Errors
/// Fails if nothing has been built, or if a file cannot be read.
pub fn files(with_tests: bool) -> Result<Vec<(String, Owned)>> {
    let mut files = Vec::new();
    let tests = [TESTS, SCRIPTS].map(str::to_owned);
    let tests = tests.into_iter().filter(|_| with_tests);
    for name in programs()?.into_iter().chain(tests) {
        // `init` fills `/bin` and `/usr` with what has these names in the archive.
        for (part, prefix) in [("usr", "usr/"), ("bin", "bin/")] {
            let folder = out_of(&name).join(part);
            if folder.exists() {
                collect(&folder, prefix, &mut files)?;
            }
        }
    }
    if files.is_empty() {
        return Err("there are no Unix programs yet, run `cargo xtask unix`".to_owned());
    }
    files.sort();
    if let Some([(name, _), _]) = files.array_windows().find(|[one, two]| one.0 == two.0) {
        return Err(format!("two ports have the file {name}"));
    }
    Ok(files)
}

/// Adds all files and links in a folder. `prefix` comes before their names.
fn collect(folder: &Path, prefix: &str, files: &mut Vec<(String, Owned)>) -> Result {
    for path in inside(folder)? {
        let name = format!("{prefix}{}", name_of(&path));
        if path.is_symlink() {
            let target =
                fs::read_link(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            files.push((name, Owned::Link(target.display().to_string())));
        } else if path.is_dir() {
            collect(&path, &format!("{name}/"), files)?;
        } else {
            files.push((name, Owned::File(read(&path)?)));
        }
    }
    Ok(())
}

/// Starts Hyle with the Unix programs, runs these lines in the shell, and prints what they print.
/// Without a line, it runs the tests of programs that use the whole screen.
///
/// # Errors
/// Fails if Hyle does not start, or if a line does not end.
pub fn try_out(lines: &[String]) -> Result {
    let mut person = Person::new(
        Image::SystemWithUnixTests,
        Build::Release,
        None,
        Iommu::None,
        &[],
    )?;
    person.wait_for_start()?;
    if lines.is_empty() {
        let parts = crate::screens::test(&mut person)?;
        println!("{parts} parts work");
    }
    for line in lines {
        println!("$ {line}");
        for row in person.run_within(line, LINE)? {
            println!("{row}");
        }
    }
    Ok(())
}

/// Builds everything, and runs the tests of the C library in Hyle.
///
/// # Errors
/// Fails if one of them does not end with `ok`, or leaves out something for which there is no
/// reason in Hyle.
pub fn test() -> Result<String> {
    build(&[])?;
    let mut person = Person::new(
        Image::SystemWithUnixTests,
        Build::Release,
        None,
        Iommu::None,
        &[],
    )?;
    person.wait_for_start()?;
    let (mut programs, mut checks) = (0, 0);
    let mut failed = Vec::new();
    for path in inside(&out_of(TESTS).join("usr/bin"))? {
        let name = name_of(&path);
        let rows = person.run_within(&name, LINE)?;
        // `/bin/sh` and the terminal are there, so nothing is skipped.
        if let [row] = rows.as_slice()
            && let Some(count) = passed(&name, row)
        {
            programs += 1;
            checks += count;
        } else {
            failed.push(format!("{name}:\n  {}", rows.join("\n  ")));
        }
    }
    if !failed.is_empty() {
        return Err(failed.join("\n"));
    }
    if programs == 0 {
        return Err("there are no tests".to_owned());
    }
    Ok(format!("{programs} programs with {checks} checks"))
}

/// Returns how many checks a test has made, if its last row says that all is well.
fn passed(name: &str, row: &str) -> Option<u32> {
    let short = name.strip_prefix("posix-")?;
    let count = row.strip_prefix("ok ")?.strip_prefix(short)?;
    let count = count.strip_prefix(' ')?.parse().ok()?;
    (count > 0).then_some(count)
}

/// Returns the paths of everything in a folder, in the order of the alphabet.
pub fn inside(folder: &Path) -> Result<Vec<PathBuf>> {
    let failed = |e| format!("cannot read {}: {e}", folder.display());
    let entries = fs::read_dir(folder).map_err(failed)?;
    let paths = entries.map(|entry| entry.map(|entry| entry.path()).map_err(failed));
    let mut paths: Vec<PathBuf> = paths.collect::<Result<_>>()?;
    paths.sort();
    Ok(paths)
}

/// Returns the last part of a path.
pub fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Reads a file.
fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Makes a folder, with those on the way.
fn new_folder(path: &Path) -> Result {
    fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

/// Makes a folder that is empty, whatever was there.
pub fn empty(path: &Path) -> Result {
    let _ = fs::remove_dir_all(path);
    new_folder(path)
}

/// Copies a folder with all that is in it.
fn copy_all(from: &Path, to: &Path) -> Result {
    logged(
        "unix-copy",
        command("cp", &["--recursive", "--no-target-directory"])
            .arg(from)
            .arg(to),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_instructions_that_call_a_kernel_count() {
        assert!(is_call("  401234:\tsyscall"));
        assert!(is_call("  401234:\tsysenter"));
        assert!(is_call("  401234:\tint    $0x80"));
        assert!(!is_call("  401234:\tint    $0x3"));
        assert!(!is_call("  401234:\tcall   401000 <syscall>"));
        assert!(!is_call("0000000000401000 <syscall>:"));
    }

    #[test]
    fn a_test_passes_only_with_its_own_row() {
        assert_eq!(passed("posix-files", "ok files 748"), Some(748));
        assert_eq!(passed("posix-files", "ok files 0"), None);
        assert_eq!(passed("posix-files", "ok folders 562"), None);
        assert_eq!(passed("posix-files", "FAILED files 1 of 748"), None);
        assert_eq!(passed("posix-files", "files: not found"), None);
    }

    #[test]
    fn only_archives_of_gnu_have_a_second_address() {
        let sed = "https://ftp.gnu.org/gnu/sed/sed-4.9.tar.xz";
        let mirror = "https://ftpmirror.gnu.org/sed/sed-4.9.tar.xz";
        assert_eq!(addresses(sed), [sed, mirror]);
        let other = "https://example.org/gnu/sed-4.9.tar.xz";
        assert_eq!(addresses(other), [other]);
    }

    #[test]
    fn a_download_goes_on_until_a_file_is_right() {
        let folder = work_dir().unwrap().join("download-test");
        new_folder(&folder).unwrap();
        let [wrong, right, file] = ["wrong", "right", "file"].map(|name| folder.join(name));
        write(&wrong, b"wrong").unwrap();
        write(&right, b"right").unwrap();
        let missing = format!("file://{}", folder.join("missing").display());
        let [wrong, right] = [wrong, right].map(|path| format!("file://{}", path.display()));
        let check = |file: &Path| {
            let is_right = read(file)? == b"right";
            is_right.then_some(()).ok_or("it is wrong".to_owned())
        };
        let log = "unix-download-test";

        let all = [missing.clone(), wrong.clone(), right];
        download(log, &all, &file, check).unwrap();
        assert_eq!(read(&file).unwrap(), b"right");

        let error = download(log, &[missing.clone(), wrong.clone()], &file, check).unwrap_err();
        assert!(error.starts_with(&format!("{missing}: curl: ")), "{error}");
        assert!(
            error.ends_with(&format!("; {wrong}: it is wrong")),
            "{error}"
        );
    }
}
