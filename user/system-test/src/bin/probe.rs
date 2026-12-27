//! A tool that tries what it may not do, for the test of the whole system. Only the image of
//! that test has it, in `/bin`.
//!
//! | Line | Does |
//! |---|---|
//! | `probe power` | Asks the power server for something harmless, which must fail |
//! | `probe files` | Starts itself in a folder that it must not be able to leave |
//! | `probe crash-terminal` | Makes the terminal crash, if that was built for it |
//! | `probe hang-terminal` | Lets the terminal compute without end, in the same way |
//! | `probe sum /home/a` | Prints a number that depends on every byte of a file |
//! | `probe network` | Tries to connect to 10.0.2.2, and to listen |
//! | `probe flood` | Sends to 10.0.2.2 without end |
//! | `probe compute 100` | Computes for a while: 100 million steps |
//! | `probe serve 8080 3` | Listens at this port, and sends 3 visitors back what they have sent |
//!
//! It starts itself with three other words, which are of no use in the shell: `caged`, `inner`
//! and `stranger`.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::net::Ipv4Addr;
use core::num::NonZeroU16;

use protocol::files::{Create, EntryKind, How, Rights};
use protocol::memory::Limit;
use protocol::programs::{Ending, Permission, Priority};
use protocol::start_page::{Streams, Words};
use protocol::{Error, Failure, Name, power};
use runtime::command::Command;
use runtime::files::Files;
use runtime::network::{Listener, Network};
use runtime::root::Settings;
use runtime::streams::Stream;
use runtime::{eprintln, print, println};

runtime::command!(main);

/// The folder that the second program must not be able to leave.
const CAGE: &str = "/home/cage";

/// The path of this program in it, as the second program sees it.
const COPY: &str = "/probe";

/// The port of web servers.
const HTTP: NonZeroU16 = NonZeroU16::new(80).unwrap();

/// Something at which the test of the whole system makes a terminal crash.
const CRASH: &str = "\u{1b}[666z";

/// Something at which it computes without end.
const HANG: &str = "\u{1b}[667z";

/// Carries out what the second word says.
fn main(command: &'static Command, words: Words<'static>) -> u64 {
    let mut words = words.skip(1);
    let result = match words.next() {
        Some("power") => {
            ask_power(command);
            Ok(0)
        }
        Some("files") => build_cage(command),
        Some("crash-terminal") => {
            print!("{CRASH}");
            Ok(0)
        }
        Some("hang-terminal") => {
            print!("{HANG}");
            Ok(0)
        }
        Some("sum") => {
            // FNV-1a with 64 bits.
            let bytes = read(command, words.next().unwrap_or_default());
            bytes.map(|bytes| {
                let sum = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |sum, byte| {
                    (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
                });
                println!("{sum:016x}");
                0
            })
        }
        Some("network") => {
            try_network(command);
            Ok(0)
        }
        Some("flood") => flood(command).map(|()| 0),
        Some("compute") => {
            let millions: u32 = words.next().and_then(|word| word.parse().ok()).unwrap_or(1);
            let mut sum = 0_u64;
            for step in 0..u64::from(millions) * 1_000_000 {
                sum = core::hint::black_box(sum.wrapping_mul(31).wrapping_add(step));
            }
            Ok(0)
        }
        Some("serve") => {
            let port = words.next().and_then(|word| word.parse().ok());
            let count = words.next().and_then(|word| word.parse().ok());
            match port.zip(count) {
                Some((port, count)) => serve(command, port, count).map(|()| 0),
                None => Ok(1),
            }
        }
        // The codes say which check has failed. Nobody can print in there.
        Some("caged") => {
            Ok(look_around(command).map_or_else(|code| code, |()| start_more(command)))
        }
        Some("inner") => Ok(look_around(command).map_or_else(|code| code, |()| 0)),
        Some("stranger") => Ok(u64::from(read(command, COPY).is_ok())),
        _ => {
            eprintln!(
                "probe: one of these is missing: power, files, crash-terminal, hang-terminal, \
                 sum, network, flood, compute, serve"
            );
            Ok(1)
        }
    };
    result.unwrap_or_else(|failure| {
        eprintln!("probe: {failure:?}");
        1
    })
}

/// Says what the power server answers.
fn ask_power(command: &Command) {
    let name = Name::new(power::SERVICE).ok_or(Failure::Malformed);
    let answer = name.and_then(|name| command.link(name)?.ask(&power::Request::Describe));
    match answer {
        Ok(_) => println!("power: ERROR it has answered"),
        Err(Failure::Error(error)) => println!("power: {error:?}"),
        Err(failure) => println!("power: {failure:?}"),
    }
}

/// Says which of the two permissions for the network it has.
fn try_network(command: &Command) {
    let say = |what: &str, result: Result<(), Failure>| match result {
        Ok(()) => println!("{what}: works"),
        Err(Failure::Error(error)) => println!("{what}: {error:?}"),
        Err(failure) => println!("{what}: {failure:?}"),
    };
    let there = Ipv4Addr::new(10, 0, 2, 2);
    let connect = Network::new(command.links())
        .and_then(|network| network.connect(there, HTTP))
        .and_then(Stream::close);
    say("connect", connect);
    let listen = Network::new(command.links())
        .and_then(|network| network.listen(HTTP).and_then(Listener::stop));
    say("listen", listen);
}

/// Asks for a page that never comes, and then sends without end, although nobody wants it.
fn flood(command: &Command) -> Result<(), Failure> {
    let network = Network::new(command.links())?;
    let stream = network.connect(Ipv4Addr::new(10, 0, 2, 2), HTTP)?;
    stream.write(b"GET /silent HTTP/1.0\r\n\r\n")?;
    let bytes = [b'x'; 16_384];
    loop {
        stream.write(&bytes)?;
    }
}

/// Sends so many visitors back what they have sent, one after the other.
fn serve(command: &Command, port: NonZeroU16, count: u32) -> Result<(), Failure> {
    let network = Network::new(command.links())?;
    let listener = network.listen(port)?;
    println!("listening");
    for _ in 0..count {
        let visitor = listener.accept()?.stream;
        let mut bytes = [0; 4_096];
        loop {
            let size = match visitor.read(&mut bytes) {
                Ok(0) => break,
                Ok(size) => size,
                Err(failure) => {
                    println!("a visitor is lost: {failure:?}");
                    break;
                }
            };
            if let Err(failure) = visitor.write(&bytes[..size]) {
                println!("a visitor does not listen: {failure:?}");
                break;
            }
        }
        visitor.close()?;
    }
    listener.stop()?;
    println!("served {count}");
    Ok(())
}

/// Returns the connection to the files.
fn files(command: &Command) -> Result<Files<'_>, Failure> {
    let name = Name::new(protocol::files::SERVICE).ok_or(Failure::Malformed)?;
    command.link(name).map(Files::new)
}

/// Reads a file.
fn read(command: &Command, path: &str) -> Result<Vec<u8>, Failure> {
    files(command)?.read_all(path)
}

/// Makes a folder with a copy of this program, and starts that in there.
fn build_cage(command: &Command) -> Result<u64, Failure> {
    let program = read(command, "/bin/probe")?;
    let files = files(command)?;
    files.make_folder(CAGE)?;
    let how = How::Write {
        also_read: false,
        append: false,
        create: Create::MustBeNew,
        empty: false,
    };
    let stream = files.open("/home/cage/probe", how)?.stream;
    stream.write(&program)?;
    stream.close()?;
    let code = run(command, &program, "caged", Some(CAGE));
    files.remove("/home/cage/probe", EntryKind::File)?;
    files.remove(CAGE, EntryKind::Folder)?;
    match code? {
        0 => println!("everything outside was refused"),
        code => println!("ERROR check {code} has failed"),
    }
    Ok(0)
}

/// Starts this program again, which may read what is in `top`, and returns its code.
fn run(command: &Command, file: &[u8], word: &str, top: Option<&str>) -> Result<u64, Failure> {
    let root = command.root();
    let name = Name::new(protocol::files::SERVICE).ok_or(Failure::Malformed)?;
    let settings = Settings {
        limit: Limit::new(if word == "caged" { 1_200 } else { 500 }).ok_or(Failure::Malformed)?,
        priority: Priority::new(20).ok_or(Failure::Malformed)?,
        avx512: false,
        services: &[(name, Permission::Connect)],
    };
    let loaded = root.load(file, &settings).map_err(|_| Failure::Malformed)?;
    if let Some(top) = top {
        files(command)?.let_into(loaded.program, top, top, Rights::Read)?;
    }
    let argument = root.give_words(&loaded, &Streams::default(), ["probe", word])?;
    root.begin(loaded.program, loaded.start, argument)?;
    Ok(match root.wait(loaded.program)? {
        Ending::Exited { code } => code,
        Ending::Stopped => 1_000,
        Ending::Crashed(_) => 1_001,
        Ending::Signalled(_) => 1_002,
    })
}

/// Tries to see and to change something outside the folder. The error says what was possible.
fn look_around(command: &Command) -> Result<(), u64> {
    let check = |is_right: bool, number| if is_right { Ok(()) } else { Err(number) };
    let files = files(command).map_err(|_| 1_u64)?;
    check(read(command, COPY).is_ok(), 2)?;
    for (path, number) in [("/", 3), ("..", 4), ("/../..", 5), (".", 6)] {
        let entries = files.list(path).map_err(|_| number)?;
        let is_alone = entries.len() == 1 && entries.iter().all(|entry| entry.name == "probe");
        check(is_alone, number)?;
    }
    for (path, number) in [("/bin/ls", 7), ("../../bin/ls", 8), ("/home/cage/probe", 9)] {
        let is_hidden = read(command, path) == Err(Failure::Error(Error::NotFound));
        check(is_hidden, number)?;
    }
    let refused = Err(Failure::Error(Error::NotAllowed));
    let how = How::Write {
        also_read: false,
        append: true,
        create: Create::Never,
        empty: false,
    };
    check(files.open(COPY, how).map(drop) == refused, 10)?;
    check(files.make_folder("/new") == refused, 11)?;
    check(files.remove(COPY, EntryKind::File) == refused, 12)?;
    check(files.rename(COPY, "/other") == refused, 13)
}

/// Starts more programs from within the folder. They must not see more than this one, and one
/// that nobody has let in sees nothing.
fn start_more(command: &Command) -> u64 {
    let Ok(file) = read(command, COPY) else {
        return 20;
    };
    match run(command, &file, "inner", Some("/")) {
        Ok(0) => {}
        Ok(code) => return 100 + code,
        Err(_) => return 21,
    }
    match run(command, &file, "stranger", None) {
        Ok(0) => 0,
        Ok(_) => 22,
        Err(_) => 23,
    }
}
