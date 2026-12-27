//! The same system with a network card, and [another computer](crate::far_end) at the other end of
//! the cable. Nothing here ever reaches a real network.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::Receiver;
use std::thread;
use std::time::{Duration, Instant};

use super::usb::wait_for_log;
use super::{COMMAND, PROMPT, Person, START, check};
use crate::Result;
use crate::disk::noise;
use crate::far_end::{FarEnd, HELLO, LARGE};
use crate::qemu::{self, Build, Cable, Image, Iommu, Machine};
use crate::run::work_dir;

/// A part of the test. It can also change what the other computer does.
type Part = fn(&mut Person, &FarEnd) -> Result;

/// How long it may take after the start, or after a crash, until there is a network. DHCP asks
/// again after some seconds if an answer gets lost.
const NETWORK: Duration = Duration::from_secs(15);

/// How long the large file may take, also if packets get lost.
const LONG: Duration = Duration::from_secs(60);

/// Reads a request until its empty line, and then sends a file.
const WEB_SERVER: &str = r#"end=$(printf '\r')
while IFS= read -r line && [ "$line" != "$end" ]; do :; done
cat "$1"
"#;

/// The file with the time that each part has taken.
const TIMES: &str = "network-times.log";

/// How many packets with nonsense a computer gets.
const HOSTILE: usize = 20_000;

/// The largest packet, with its 14 bytes of Ethernet.
const LARGEST: usize = 1_514;

/// What `net` prints with a network, apart from the last two lines.
const READY: [&str; 5] = [
    "state ready",
    "address 10.0.2.15",
    "router 10.0.2.2",
    "names 10.0.2.2",
    "card 52:54:00:12:34:56",
];

/// Uses Hyle on several computers with a network card.
///
/// # Errors
/// Says what was different from what a person expects, or what Hyle has sent that it must not.
pub fn test() -> Result<String> {
    // The times of the last run do not matter any more.
    let _ = fs::remove_file(work_dir()?.join(TIMES));
    let first: [(&str, Part); 11] = [
        ("the state", state),
        ("ping and names", names),
        ("pages", pages),
        ("a large file", large_file),
        ("who may do what", permissions),
        ("connections from outside", visitors),
        ("a program that sends without end", flood),
        ("packets that get lost", lost_packets),
        ("the cable", cable),
        ("hostile packets", hostile_packets),
        ("shutdown", |person, _| person.shut_down()),
    ];
    use_computer(Build::Release, Iommu::Amd, &first)?;

    let second: [(&str, Part); 4] = [
        ("the state", state),
        ("hostile packets", hostile_packets),
        ("the crash of net", |person, far| crash(person, far, "net")),
        ("the crash of the driver", |person, far| {
            crash(person, far, "virtio-net")
        }),
    ];
    use_computer(Build::Debug, Iommu::Intel, &second)?;

    // Without an IOMMU, only the reset of the card protects the RAM after a crash.
    let third: [(&str, Part); 6] = [
        ("the state", state),
        ("ping and names", names),
        ("pages", pages),
        ("a large file", large_file),
        ("the crash of net", |person, far| crash(person, far, "net")),
        ("the crash of the driver", |person, far| {
            crash(person, far, "virtio-net")
        }),
    ];
    use_computer(Build::Release, Iommu::None, &third)?;

    // The kernel lets nobody connect a device behind this IOMMU.
    let fourth: [(&str, Part); 1] = [("a card that stays blocked", blocked)];
    use_computer(Build::Release, Iommu::IntelWithoutSnoop, &fourth)?;
    with_the_network_of_qemu()?;
    without_a_card()?;
    let parts = first.len() + second.len() + third.len() + fourth.len() + 3;
    Ok(format!("7 computers, {parts} parts, nothing left the test"))
}

/// Turns on a computer with a network card, goes through parts of the test, and turns it off.
fn use_computer(build: Build, iommu: Iommu, parts: &[(&str, Part)]) -> Result {
    let folder = work_dir()?;
    let cable = Cable {
        far: &folder.join("cable-far.sock"),
        hyle: &folder.join("cable-hyle.sock"),
    };
    let far = FarEnd::start(cable.far, cable.hyle)?;
    let mut person = start(build, iommu, &qemu::cable_arguments(Some(cable), iommu))?;
    for (name, part) in parts {
        let start = Instant::now();
        part(&mut person, &far).map_err(|reason| {
            // The rest of the log is gone with the computer.
            let serial = person.machine.serial().unwrap_or_default();
            let _ = fs::write(folder.join("network-serial.log"), serial);
            format!("{iommu:?}: {name}: {reason}")
        })?;
        far.check().map_err(|reason| format!("{name}: {reason}"))?;
        write_time(&format!("{iommu:?}: {name}"), start.elapsed())?;
    }
    Ok(())
}

/// Notes how long a part has taken.
fn write_time(part: &str, time: Duration) -> Result {
    let mut options = OpenOptions::new();
    let file = options
        .append(true)
        .create(true)
        .open(work_dir()?.join(TIMES));
    file.and_then(|mut file| writeln!(file, "{:6.1} s  {part}", time.as_secs_f64()))
        .map_err(|e| format!("cannot write {TIMES}: {e}"))
}

/// Turns on a computer, and waits for the first prompt.
fn start(build: Build, iommu: Iommu, devices: &[String]) -> Result<Person> {
    let socket = work_dir()?.join("qemu.sock");
    let iso = qemu::build_iso(Image::SystemWithProbe, build)?;
    let devices: Vec<_> = devices.iter().map(String::as_str).collect();
    let machine = Machine::start_from_disc(&iso, &socket, iommu, &[], &devices)?;
    let mut person = Person::sit_down(machine, iommu, &[], &socket)?;
    person.wait_for("the first prompt", START, |rows| rows == [PROMPT])?;
    Ok(person)
}

/// Asks `net` again and again until its first line is this one, and returns all lines.
fn wait_for_state(person: &mut Person, line: &str, limit: Duration) -> Result<Vec<String>> {
    let start = Instant::now();
    loop {
        let rows = person.run("net")?;
        if rows.first().is_some_and(|row| row == line) {
            return Ok(rows);
        }
        if start.elapsed() > limit {
            let serial = person.machine.serial()?;
            return Err(format!(
                "not within {limit:?}: {line:?}, but {rows:?}. The log:\n{serial}"
            ));
        }
        thread::sleep(Duration::from_millis(200));
    }
}

/// Waits until there is a network. Only the numbers of bytes differ from one time to the next.
fn ready(person: &mut Person) -> Result {
    let rows = wait_for_state(person, READY[0], NETWORK)?;
    let counts = |row: &str, name: &str| {
        let count = row.strip_prefix(name)?.strip_prefix(' ')?;
        count.parse::<u64>().ok().filter(|count| *count > 0)
    };
    let is_right = matches!(
        &rows[..],
        [first @ .., received, sent]
            if first == READY
                && counts(received, "received").is_some()
                && counts(sent, "sent").is_some()
    );
    check(is_right, "net", &rows)
}

/// `net` shows what DHCP has said, and the network needs no help to begin.
fn state(person: &mut Person, far: &FarEnd) -> Result {
    ready(person)?;
    check(far.leases() == 1, "not one address was asked for", &[])
}

/// `ping` and `host`, with everything that a name server can say.
fn names(person: &mut Person, far: &FarEnd) -> Result {
    let start = "56 bytes from 10.0.2.2: ";
    for target in ["10.0.2.2", "Hyle.test"] {
        let rows = person.run(&format!("ping -c 2 {target}"))?;
        let is_right = rows.len() == 2 && rows.iter().all(|row| is_time(row, start));
        check(is_right, "ping", &rows)?;
    }
    person.expect(
        "ping -c 1 10.0.2.77 || echo failed",
        &["no answer from 10.0.2.77", "failed"],
    )?;
    person.expect("host alias.test", &["10.0.2.2"])?;
    person.expect(
        "host many.test",
        &["10.0.2.2", "10.0.2.3", "10.0.2.4", "10.0.2.5"],
    )?;
    far.take_names();
    person.expect(
        "host nobody.test || echo failed",
        &["host: nobody.test: there is no such name", "failed"],
    )?;
    check(
        far.take_names() == ["nobody.test"],
        "it has asked more than once",
        &[],
    )?;
    let rows = person.run_within("host silent.test || echo failed", 2 * NETWORK)?;
    let is_right = rows.last().is_some_and(|row| row == "failed");
    check(is_right, "a name server that is silent", &rows)?;
    // One name server, for 2 seconds each time, and 10 seconds together.
    let asked = far.take_names().len();
    check(asked == 5, &format!("it has asked {asked} times"), &rows)
}

/// Returns whether a row is an answer to `ping` with a time of less than a second.
fn is_time(row: &str, start: &str) -> bool {
    let time = row.strip_prefix(start);
    let time = time.and_then(|time| time.strip_suffix(" ms"));
    let time = time.and_then(|time| time.parse::<f64>().ok());
    time.is_some_and(|time| time < 1_000.0)
}

/// `fetch`, with a web server that gives good and bad answers.
fn pages(person: &mut Person, _: &FarEnd) -> Result {
    for path in ["hello", "pieces", "open", "moved"] {
        person.expect(&format!("fetch 10.0.2.2/{path}"), &[HELLO])?;
    }
    person.expect("fetch http://hyle.test:80/hello", &[HELLO])?;
    for (path, message) in [
        ("none", "404 Not Found"),
        ("secret", "https is not possible yet"),
    ] {
        person.expect(
            &format!("fetch 10.0.2.2/{path} || echo failed"),
            &[&format!("fetch: {message}"), "failed"],
        )?;
    }
    // A broken connection leaves the old file as it is.
    person.expect("echo old > page", &[])?;
    for path in ["short", "broken", "round"] {
        let rows = person.run(&format!("fetch -o page 10.0.2.2/{path} || echo failed"))?;
        let is_right = rows.last().is_some_and(|row| row == "failed");
        check(is_right, path, &rows)?;
    }
    person.expect("cat page; ls", &["old", "page"])?;
    person.expect("rm page", &[])
}

/// Fetches a large file, and compares every byte.
fn large_file(person: &mut Person, _: &FarEnd) -> Result {
    fetch_large(person, LONG)
}

/// Does that with a limit for the time.
fn fetch_large(person: &mut Person, limit: Duration) -> Result {
    let rows = person.run_within("fetch -o large hyle.test/large", limit)?;
    check(rows.is_empty(), "fetch -o", &rows)?;
    let sum = format!("{:016x}", sum(&noise(LARGE)));
    person.expect("probe sum /home/large; rm large", &[&sum])
}

/// The same sum as in `probe`: FNV-1a with 64 bits.
fn sum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A program of the user has only what the line gives it.
fn permissions(person: &mut Person, _: &FarEnd) -> Result {
    for (allow, connect, listen) in [
        ("", "NotAllowed", "NotAllowed"),
        ("allow network ", "works", "NotAllowed"),
        ("allow listen ", "NotAllowed", "works"),
        ("allow network,listen ", "works", "works"),
        ("allow listen,network ", "works", "works"),
        // It counts for one command.
        ("allow network echo; ", "NotAllowed", "NotAllowed"),
    ] {
        let mut rows = vec![format!("connect: {connect}"), format!("listen: {listen}")];
        if allow.contains(';') {
            rows.insert(0, String::new());
        }
        let rows: Vec<_> = rows.iter().map(String::as_str).collect();
        person.expect(&format!("{allow}probe network"), &rows)?;
    }
    Ok(())
}

/// Others connect to a program in Hyle, first when nobody listens there.
fn visitors(person: &mut Person, far: &FarEnd) -> Result {
    let result = answer(&far.connect(8_080, b"anybody?"))?;
    check(
        result == Err("refused".to_owned()),
        "a port at which nobody listens",
        &[format!("{result:?}")],
    )?;
    person.control.press(&["ctrl", "l"])?;
    person.wait_for("an empty screen", COMMAND, |rows| rows == [PROMPT])?;
    person.type_line("allow listen probe serve 8080 5")?;
    person.control.press(&["ret"])?;
    person.wait_for("the program that listens", COMMAND, |rows| {
        rows.last().is_some_and(|row| row == "listening")
    })?;
    // One after the other, and three at the same time.
    let long = noise(300_000);
    for bytes in [&b"hello"[..], &long] {
        same(answer(&far.connect(8_080, bytes))?, bytes)?;
    }
    let texts = [&b"one"[..], &long[..70_000], b"three"];
    let waiting = texts.map(|text| far.connect(8_080, text));
    for (result, text) in waiting.iter().zip(texts) {
        same(answer(result)?, text)?;
    }
    person
        .wait_for(
            "the end of the program",
            COMMAND,
            |rows| matches!(rows, [.., served, prompt] if served == "served 5" && prompt == PROMPT),
        )
        .map(drop)
}

/// Waits for the answer to somebody who has connected.
fn answer(result: &Receiver<Result<Vec<u8>>>) -> Result<Result<Vec<u8>>> {
    result
        .recv_timeout(LONG)
        .map_err(|_| "the other computer has ended".to_owned())
}

/// Checks that somebody has got these bytes.
fn same(result: Result<Vec<u8>>, wanted: &[u8]) -> Result {
    let got = result.map_err(|e| format!("a visitor: {e}"))?;
    let text = [format!("{} of {} bytes", got.len(), wanted.len())];
    check(got == wanted, "a visitor has got something else", &text)
}

/// Of 100 packets, 3 get lost in each direction. Nobody notices, apart from the time.
fn lost_packets(person: &mut Person, far: &FarEnd) -> Result {
    far.lose(30);
    let result = fetch_large(person, 2 * LONG);
    far.lose(0);
    result
}

/// The cable is out for a moment, and then for longer.
fn cable(person: &mut Person, far: &FarEnd) -> Result {
    let leases = far.leases();
    let plug = |person: &mut Person, state: &str| {
        person
            .control
            .monitor(&format!("set_link card {state}"))
            .map(drop)
    };
    plug(person, "off")?;
    thread::sleep(Duration::from_secs(1));
    plug(person, "on")?;
    person.expect("fetch 10.0.2.2/hello", &[HELLO])?;
    check(far.leases() == leases, "a new address after a moment", &[])?;

    plug(person, "off")?;
    let rows = wait_for_state(person, "state no cable", NETWORK)?;
    check(rows.len() == 4, "net without a cable", &rows)?;
    person.expect(
        "fetch 10.0.2.2/hello || echo failed",
        &["fetch: 10.0.2.2: there is no network", "failed"],
    )?;
    plug(person, "on")?;
    ready(person)?;
    check(far.leases() == leases + 1, "no new address", &[])?;
    person.expect("fetch 10.0.2.2/hello", &[HELLO])
}

/// Sends thousands of packets with nonsense in them. All programs must stay the same.
fn hostile_packets(person: &mut Person, far: &FarEnd) -> Result {
    // Meanwhile, terminal 2 has a connection, and many of the packets claim to belong to it.
    let is_waiting = |rows: &[String]| rows.last().is_some_and(|row| row == PROMPT);
    person.switch("2")?;
    person.wait_for("terminal 2", COMMAND, is_waiting)?;
    let received = far.received();
    person.type_line("fetch 10.0.2.2/silent")?;
    person.control.press(&["ret"])?;
    let start = Instant::now();
    while far.received() == received {
        check(start.elapsed() < COMMAND, "fetch asks for nothing", &[])?;
        thread::sleep(Duration::from_millis(20));
    }
    person.switch("1")?;
    person.wait_for("terminal 1", COMMAND, is_waiting)?;
    let before = programs(person, "")?;
    let has_fetch = before.iter().any(|row| row.ends_with(" fetch"));
    check(has_fetch, "fetch does not run", &before)?;
    let answers = far.packets();
    far.send_raw(nonsense(HOSTILE, far.visitor()));
    let start = Instant::now();
    while far.waiting() > 0 {
        if start.elapsed() > LONG {
            let left = far.waiting();
            return Err(format!("{left} of {HOSTILE} packets are still not sent"));
        }
        // The keyboard and the screen go on all the time.
        person.expect("echo still here", &["still here"])?;
    }
    ready(person)?;
    person.expect("fetch 10.0.2.2/hello", &[HELLO])?;
    let after = programs(person, "")?;
    // The one in terminal 2 still waits too.
    check(
        after == before,
        "a program has ended or started again",
        &after,
    )?;
    person.switch("2")?;
    person.control.press(&["ctrl", "c"])?;
    person.wait_for("the end of fetch", COMMAND, is_waiting)?;
    person.switch("1")?;
    person.wait_for("terminal 1", COMMAND, is_waiting)?;
    // Otherwise `net` would have dropped nearly all of them at the first look.
    let answers = far.packets() - answers;
    check(
        answers > 500,
        &format!("only {answers} of the packets were good enough for an answer"),
        &[],
    )
}

/// Returns the numbers and names of all programs that run, apart from tools and the one with this name.
fn programs(person: &mut Person, other: &str) -> Result<Vec<String>> {
    let rows = person.run("ps")?;
    let ends = rows.iter().filter_map(|row| {
        let mut words = row.split_whitespace();
        let number = words.next()?;
        let name = words.next_back()?;
        (number.parse::<u32>().is_ok() && name != other && name != "ps")
            .then(|| format!("{number} {name}"))
    });
    let programs: Vec<_> = ends.collect();
    check(programs.len() > 15, "ps", &rows)?;
    Ok(programs)
}

/// One program sends as much as it can. The others get their time, and the network too.
fn flood(person: &mut Person, far: &FarEnd) -> Result {
    let time = |person: &mut Person| -> Result<Duration> {
        let start = Instant::now();
        let rows = person.run_within("probe compute 300", LONG)?;
        check(rows.is_empty(), "probe compute", &rows)?;
        Ok(start.elapsed())
    };
    let alone = time(person)?;
    let is_waiting = |rows: &[String]| rows.last().is_some_and(|row| row == PROMPT);
    person.switch("2")?;
    person.wait_for("terminal 2", COMMAND, is_waiting)?;
    person.type_line("allow network probe flood")?;
    person.control.press(&["ret"])?;
    thread::sleep(Duration::from_secs(1));
    person.switch("1")?;
    person.wait_for("terminal 1", COMMAND, is_waiting)?;
    let received = far.received();
    let together = time(person)?;
    let meanwhile = far.received() - received;
    person.expect("fetch 10.0.2.2/hello", &[HELLO])?;
    // It has gone on until now.
    let received = far.received();
    thread::sleep(Duration::from_millis(500));
    check(far.received() > received, "the flood has ended", &[])?;
    write_time(
        &format!("computing, and {meanwhile} bytes meanwhile"),
        together,
    )?;
    write_time("the same alone", alone)?;
    check(
        meanwhile > 1 << 20,
        &format!("only {meanwhile} bytes were sent"),
        &[],
    )?;
    // Its share is the same. Only starting the program can take a little longer.
    let is_fair = together < alone.mul_f64(1.4) + Duration::from_millis(300);
    check(
        is_fair,
        &format!("{alone:?} alone, and {together:?} together"),
        &[],
    )?;
    person.switch("2")?;
    person.control.press(&["ctrl", "c"])?;
    person.wait_for("the end of the flood", COMMAND, is_waiting)?;
    person.switch("1")?;
    person.wait_for("terminal 1", COMMAND, is_waiting).map(drop)
}

/// Returns packets that begin like real ones, and go on with noise. Many are for this port.
fn nonsense(count: usize, visitor: u16) -> Vec<Vec<u8>> {
    let mut noise = noise(count * 64).into_iter();
    let mut next = || usize::from(noise.next().unwrap_or(0));
    let packets = std::iter::repeat_with(|| {
        let size = match next() % 8 {
            // QEMU takes an empty message for the end of the cable, and passes nothing on after it.
            0 => 1 + next() % 59,
            1 => LARGEST - next() % 4,
            _ => 60 + next() * 5,
        };
        let mut packet = vec![0; size.min(LARGEST)];
        for byte in packet.iter_mut().take(54) {
            *byte = next() as u8;
        }
        // The more of the start is right, the further it gets.
        let depth = next() % 7;
        let mut put = |place: usize, bytes: &[u8]| {
            if let Some(there) = packet.get_mut(place..place + bytes.len()) {
                there.copy_from_slice(bytes);
            }
        };
        if depth > 0 {
            put(0, &[0x52, 0x54, 0, 0x12, 0x34, 0x56]);
            put(12, &[8, 0]);
        }
        if depth == 6 && next() % 4 == 0 {
            // ARP: a question or an answer of somebody else in the same network.
            put(12, &[8, 6, 0, 1, 8, 0, 6, 4, 0, 1 + (next() % 2) as u8]);
            put(28, &[10, 0, 2, 20 + (next() % 200) as u8]);
            put(38, &[10, 0, 2, 15]);
            return packet;
        }
        if depth > 1 {
            put(14, &[0x45]);
            put(16, &((size.saturating_sub(14)) as u16).to_be_bytes());
            put(20, &[0, 0]);
            put(23, &[[1, 6, 17][next() % 3]]);
            put(26, &[10, 0, 2, 2]);
            put(30, &[10, 0, 2, 15]);
        }
        if depth > 2 {
            // The ports of DNS, DHCP and web servers.
            put(34, &[[0, 53], [0, 67], [0, 80]][next() % 3]);
            put(36, &[[0, 68], [31, 144], [192, 0]][next() % 3]);
            if next() % 2 == 0 {
                // From the web server to the connection that is open now.
                put(34, &[0, 80]);
                put(36, &visitor.to_be_bytes());
            }
        }
        if depth > 3 && size >= 34 {
            packet[24..26].fill(0);
            let sum = checksum(&packet[14..34], 0);
            packet[24..26].copy_from_slice(&sum.to_be_bytes());
        }
        if depth > 4 && size >= 62 {
            // The sum of what is inside. TCP and UDP also count the addresses, the protocol and the size.
            let (protocol, inside) = (packet[23], size - 34);
            let place = match protocol {
                1 => 36,
                6 => 50,
                _ => 40,
            };
            if protocol == 17 {
                packet[38..40].copy_from_slice(&(inside as u16).to_be_bytes());
            }
            packet[place..place + 2].fill(0);
            // Some ask for something that `net` answers: `ping`, and a new connection.
            match protocol {
                1 if depth == 6 => packet[34..36].copy_from_slice(&[8, 0]),
                6 if depth == 6 => packet[46..48].copy_from_slice(&[0x50, 2]),
                _ => {}
            }
            let addresses = [10, 0, 2, 2, 10, 0, 2, 15, 0, protocol];
            let start = match protocol {
                1 => 0,
                _ => u32::from(!checksum(&addresses, 0)) + inside as u32,
            };
            let sum = checksum(&packet[34..size], start);
            packet[place..place + 2].copy_from_slice(&sum.to_be_bytes());
        }
        packet
    });
    packets.take(count).collect()
}

/// Returns the checksum of the internet, which begins with this.
fn checksum(bytes: &[u8], start: u32) -> u16 {
    let word = |two: &[u8]| u32::from(two[0]) << 8 | u32::from(*two.get(1).unwrap_or(&0));
    let mut sum = start + bytes.chunks(2).map(word).sum::<u32>();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// Makes one of the two programs crash while `fetch` waits for a page. Only that is lost.
fn crash(person: &mut Person, far: &FarEnd, name: &str) -> Result {
    let leases = far.leases();
    let others = programs(person, name)?;
    person.control.press(&["ctrl", "l"])?;
    person.wait_for("an empty screen", COMMAND, |rows| rows == [PROMPT])?;
    person.type_line("fetch 10.0.2.2/silent || echo failed")?;
    let received = far.received();
    person.control.press(&["ret"])?;
    let start = Instant::now();
    while far.received() == received {
        check(start.elapsed() < COMMAND, "fetch asks for nothing", &[])?;
        thread::sleep(Duration::from_millis(20));
    }
    let mut packet = vec![0xff; 6];
    packet.extend([2, 0, 0, 0, 0, 1, 0x88, 0xb5]);
    packet.extend_from_slice(name.as_bytes());
    packet.extend_from_slice(b" crash");
    packet.resize(60, 0);
    far.send_raw([packet]);
    let start = Instant::now();
    while far.leases() == leases {
        if start.elapsed() > NETWORK {
            let serial = person.machine.serial()?;
            return Err(format!(
                "the network does not come back. The log:\n{serial}"
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    let has_crashed = person
        .machine
        .serial()?
        .contains(&format!("init: {name} has "));
    check(has_crashed, "the log does not say it", &[])?;
    person.wait_for("the end of fetch", COMMAND, |rows| {
        matches!(rows, [_, reason, failed, prompt]
            if reason.starts_with("fetch: ") && failed == "failed" && prompt == PROMPT)
    })?;
    let now = programs(person, name)?;
    check(now == others, "another program has changed", &now)?;
    ready(person)?;
    person.expect("fetch 10.0.2.2/hello", &[HELLO])
}

/// If the kernel refuses the card, not one packet leaves the computer, and the log says why.
fn blocked(person: &mut Person, far: &FarEnd) -> Result {
    wait_for_log(
        person,
        "virtio-net crashes too often, and is not started",
        1,
    )?;
    person.expect("net || echo failed", &["state no card", "failed"])?;
    person.expect(
        "fetch 10.0.2.2/hello || echo failed",
        &["fetch: 10.0.2.2: there is no network", "failed"],
    )?;
    check(far.packets() == 0, "a packet has left the computer", &[])
}

/// QEMU has a TCP of its own, which shares nothing with `smoltcp`. `restrict` keeps it from every real
/// network. Behind one address, it starts a program for each connection, and the web server is one.
fn with_the_network_of_qemu() -> Result {
    let folder = work_dir()?;
    let mut page = format!("HTTP/1.0 200 OK\r\nContent-Length: {LARGE}\r\n\r\n").into_bytes();
    page.extend(noise(LARGE));
    let write = |name: &str, bytes: &[u8]| {
        let path = folder.join(name);
        fs::write(&path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
    };
    write("web-page", &page)?;
    write("web-server.sh", WEB_SERVER.as_bytes())?;
    // The system says which port is free, and gives it back at once.
    let port = TcpListener::bind("127.0.0.1:0").and_then(|listener| listener.local_addr());
    let port = port.map_err(|e| format!("no port is free: {e}"))?.port();
    let server = format!(
        "sh {0}/web-server.sh {0}/web-page",
        folder.display().to_string().replace(',', ",,")
    );
    let network = format!(
        "user,restrict=on,guestfwd=tcp:10.0.2.100:80-cmd:{server},\
         hostfwd=tcp:127.0.0.1:{port}-10.0.2.15:8080"
    );
    let devices = qemu::card_arguments(&network, Iommu::Amd);
    let mut person = start(Build::Release, Iommu::Amd, &devices)?;
    let start = Instant::now();
    wait_for_state(&mut person, READY[0], NETWORK)?;
    let rows = person.run("ping -c 1 10.0.2.2")?;
    let is_right = matches!(&rows[..], [row] if is_time(row, "56 bytes from 10.0.2.2: "));
    check(is_right, "ping", &rows)?;
    let rows = person.run_within("fetch -o large 10.0.2.100/large", LONG)?;
    check(rows.is_empty(), "fetch -o", &rows)?;
    let sum = format!("{:016x}", sum(&noise(LARGE)));
    person.expect("probe sum /home/large; rm large", &[&sum])?;

    person.type_line("allow listen probe serve 8080 2")?;
    person.control.press(&["ret"])?;
    person.wait_for("the program that listens", COMMAND, |rows| {
        rows.last().is_some_and(|row| row == "listening")
    })?;
    let long = noise(300_000);
    for bytes in [&b"hello"[..], &long] {
        same(visit(port, bytes), bytes)?;
    }
    person.wait_for(
        "the end of the program",
        COMMAND,
        |rows| matches!(rows, [.., served, prompt] if served == "served 2" && prompt == PROMPT),
    )?;
    write_time("QEMU's own network", start.elapsed())
}

/// Connects to a port of this computer, which QEMU passes on to Hyle. Sends the bytes and the end,
/// and returns what comes until the end.
fn visit(port: u16, bytes: &[u8]) -> Result<Vec<u8>> {
    let fail = |e: io::Error| e.to_string();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(fail)?;
    stream.set_read_timeout(Some(LONG)).map_err(fail)?;
    stream.set_write_timeout(Some(LONG)).map_err(fail)?;
    let mut sender = stream.try_clone().map_err(fail)?;
    // The program sends everything back while it reads, so somebody has to read here meanwhile.
    thread::scope(|scope| {
        let sending = scope.spawn(move || {
            sender.write_all(bytes)?;
            sender.shutdown(Shutdown::Write)
        });
        let mut got = Vec::new();
        stream.read_to_end(&mut got).map_err(fail)?;
        let sent = sending.join().map_err(|_| "the sender has panicked")?;
        sent.map_err(fail)?;
        Ok(got)
    })
}

/// Without a card that Hyle knows, there is no server for the network, and the log says why. That is
/// so on every real computer today. Everything else is as always.
fn without_a_card() -> Result {
    let unknown = ["-nic", "user,restrict=on,model=e1000e"].map(str::to_owned);
    for (devices, reason) in [
        (
            qemu::cable_arguments(None, Iommu::Amd),
            "init: there is no network card",
        ),
        (
            unknown.into(),
            "init: there is no network, because Hyle has no driver for the network card 8086:10d3",
        ),
    ] {
        let mut person = start(Build::Release, Iommu::Amd, &devices)?;
        person.expect(
            "net || echo failed",
            &["net: there is no network here, and log says why", "failed"],
        )?;
        wait_for_log(&mut person, reason, 1)?;
        let serial = person.machine.serial()?;
        let is_quiet = !serial.contains("ERROR");
        check(is_quiet, "an error in the log", &[serial])?;
    }
    Ok(())
}
