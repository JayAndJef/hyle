//! The terminal, with somebody who types.

use unix::errno::Errno;
use unix::numbers::{device, file, request};
use unix::terminal::Settings;

use crate::memory::{address, place};
use crate::program::{BOTH, IN, OUT, Program, READ, Wish};
use crate::world::PROGRAM;

/// `ICANON`.
const BY_LINES: u32 = 2;
/// `ECHO`.
const SHOWS: u32 = 8;
/// `ISIG`.
const STOPS: u32 = 1;
/// The place of `VMIN`.
const LEAST: usize = 6;
/// The place of `VTIME`.
const TIME: usize = 5;

/// `tcgetattr`.
fn settings(p: &Program, terminal: u64) -> Settings {
    let mut settings = Settings {
        input: 0,
        output: 0,
        control: 0,
        local: 0,
        discipline: 0,
        keys: [0; 19],
    };
    let to = place(&mut settings);
    assert_eq!(p.ask(request::IOCTL, [terminal, device::TCGETS, to]), Ok(0));
    settings
}

/// `tcsetattr`.
fn set(p: &Program, terminal: u64, settings: &Settings) {
    let words = [terminal, device::TCSETS, address(settings)];
    assert_eq!(p.ask(request::IOCTL, words), Ok(0));
}

/// Starts a program with its terminal at descriptor 0.
fn world() -> &'static Program {
    let p = Program::at_terminal();
    assert_eq!(p.open("/dev/tty", BOTH), Ok(0));
    p
}

/// By lines, `read` gets a whole line, or the first part of it.
#[test]
fn a_line_comes_with_enter() {
    let p = world();
    p.after(5, || p.types("hel"));
    p.after(9, || p.types("lo\nmore"));
    assert_eq!(p.read(0, 4), Ok(b"hell".to_vec()));
    assert_eq!(p.read(0, 99), Ok(b"o\n".to_vec()));
    p.after(5, || p.types("\n"));
    assert_eq!(p.read(0, 99), Ok(b"more\n".to_vec()));
    assert_eq!(p.write(0, b"text\n"), Ok(5));
}

/// Reads without `ICANON`, with these values for `VMIN` and `VTIME`, while somebody types a, b and
/// c, one every so many thousandths of a second. Returns what `read` gets, and how long it takes.
fn read_keys(least: u8, time: u8, every: u64) -> (String, u64) {
    let p = world();
    let mut now = settings(p, 0);
    now.local &= !(BY_LINES | SHOWS);
    now.keys[LEAST] = least;
    now.keys[TIME] = time;
    set(p, 0, &now);
    assert_eq!(settings(p, 0), now);
    for (key, due) in [("a", every), ("b", 2 * every), ("c", 3 * every)] {
        p.after(due, move || p.types(key));
    }
    let before = p.now();
    let found = String::from_utf8(p.read(0, 9).unwrap()).unwrap();
    (found, (p.now() - before) / 1_000_000)
}

/// Without `ICANON`, `VMIN` and `VTIME` say when `read` comes back, as in POSIX.
#[test]
fn keys_come_as_the_settings_say() {
    for (least, time, every, expected, end) in [
        // One key is enough.
        (1, 0, 30, "a", 30),
        // Nothing within 100 ms after the first one, which may take any time.
        (3, 1, 200, "a", 300),
        // Whatever comes within 100 ms, or nothing.
        (0, 1, 30, "a", 30),
        (0, 1, 500, "", 100),
        // Whatever is there.
        (0, 0, 30, "", 0),
    ] {
        let (found, took) = read_keys(least, time, every);
        assert_eq!(found, expected, "at least {least}, time {time}");
        assert!(
            (end..end + 2).contains(&took),
            "at least {least}, time {time}: {took} ms"
        );
    }
}

/// `VMIN` of 3 waits for 3 keys, also if they come one by one.
#[test]
fn several_keys_come_one_by_one() {
    let (found, took) = read_keys(3, 0, 30);
    assert_eq!(found, "abc");
    assert!((90..92).contains(&took), "{took} ms");
}

/// The same with `VTIME`: with the third key it is done, and not only when the time is over.
#[test]
fn several_keys_are_enough_before_the_time_is_over() {
    let (found, took) = read_keys(3, 1, 30);
    assert_eq!(found, "abc");
    assert!((90..92).contains(&took), "{took} ms");
}

/// `O_NONBLOCK` and `poll` work as with a pipe.
#[test]
fn a_terminal_without_waiting() {
    let p = world();
    let other = p.open("/dev/tty", READ | file::NEVER_WAIT).unwrap();
    assert_eq!(p.read(other, 9), Err(Errno::EAGAIN));
    let mut wishes = [Wish::new(0, IN | OUT)];
    assert_eq!(p.poll(&mut wishes, -1), Ok(1));
    assert_eq!(wishes[0].found, OUT);
    let mut wishes = [Wish::new(0, IN)];
    assert_eq!(p.poll(&mut wishes, 20), Ok(0));
    p.after(5, || p.types("a\n"));
    assert_eq!(p.poll(&mut wishes, -1), Ok(1));
    assert_eq!(wishes[0].found, IN);
    assert_eq!(p.read(other, 9), Ok(b"a\n".to_vec()));
}

/// "`tcsetattr` ignores other values and succeeds", and everything that has no effect is still
/// shown as it was set.
#[test]
fn settings_can_be_read_again() {
    let p = world();
    let first = settings(p, 0);
    assert_eq!(
        first.local & (BY_LINES | SHOWS | STOPS),
        BY_LINES | SHOWS | STOPS
    );
    // `VINTR`, `VQUIT`, `VERASE`, `VKILL`, `VEOF` and `VMIN`.
    assert_eq!(first.keys[..5], [3, 28, 127, 21, 4]);
    // `VSTART`, `VSTOP` and `VSUSP` are `_POSIX_VDISABLE`.
    assert_eq!(first.keys[8..11], [0; 3]);
    let mut new = first;
    new.keys[0] = 9;
    new.local ^= SHOWS | 0o100_000;
    new.input ^= 0o2_000;
    new.output ^= 1;
    set(p, 0, &new);
    let mut expected = new;
    expected.keys[0] = 3;
    assert_eq!(settings(p, 0), expected);
    set(p, 0, &first);
    assert_eq!(settings(p, 0), first);
}

/// The size is that of the screen, and nobody can change it. `stat` shows a device.
#[test]
fn what_the_terminal_is() {
    let p = world();
    let mut size = [0_u16; 4];
    let to = place(&mut size);
    assert_eq!(p.ask(request::IOCTL, [0, device::TIOCGWINSZ, to]), Ok(0));
    assert_eq!(size[..2], [10, 40]);
    let answer = p.ask(request::IOCTL, [0, device::TIOCSWINSZ, to]);
    assert_eq!(answer, Err(Errno::EPERM));
    let stat = p.stat_of(0).unwrap();
    assert_eq!(u64::from(stat.mode) & file::KIND, file::IS_DEVICE);
    assert_eq!((stat.device, stat.number, stat.size), (3, 1, 0));
    assert_eq!(stat.kind_of_device, 3 * 256 + 1);
    assert_eq!(p.stat("/dev/tty"), Ok(stat));
    assert_eq!(p.seek(0, 0, 1), Err(Errno::ESPIPE));
    // "Closes nothing at its server, so `/dev/tty` works at any time."
    p.close(0).unwrap();
    assert_eq!(p.open("/dev/tty", BOTH), Ok(0));
    assert_eq!(p.write(0, b"x"), Ok(1));
}

/// "If a program reads from the terminal while another group of its session is in front, that fails
/// with `EIO`." If that group has nobody of the session, "everybody in it can read".
#[test]
fn only_the_group_in_front_reads() {
    let p = world();
    let child = p.fork().unwrap();
    p.ask(request::SETPGID, [child.number, child.number])
        .unwrap();
    let front = |group: u64| {
        let group = u32::try_from(group).unwrap();
        assert_eq!(
            p.ask(request::IOCTL, [0, device::TIOCSPGRP, address(&group)]),
            Ok(0)
        );
        let mut found = 0_u32;
        let to = place(&mut found);
        assert_eq!(p.ask(request::IOCTL, [0, device::TIOCGPGRP, to]), Ok(0));
        assert_eq!(found, group);
    };
    let own = p.ask(request::GETPGID, [0]).unwrap();
    front(own);
    p.types("one\ntwo\n");
    assert_eq!(p.read(0, 9), Ok(b"one\n".to_vec()));
    front(child.number);
    assert_eq!(p.read(0, 9), Err(Errno::EIO));
    // Writing is free for everybody.
    assert_eq!(p.write(0, b"x"), Ok(1));
    // The child ends and is fetched, so nobody of the session is in front.
    child.exit(0);
    p.wait(-1, 0).unwrap();
    assert_eq!(p.read(0, 9), Ok(b"two\n".to_vec()));
}

/// The start of a session, where nobody has set a group yet.
#[test]
fn the_first_program_is_in_front() {
    let p = world();
    let mut found = 0_u32;
    let to = place(&mut found);
    assert_eq!(p.ask(request::IOCTL, [0, device::TIOCGSID, to]), Ok(0));
    assert_eq!(u64::from(found), PROGRAM);
    p.types("a\n");
    assert_eq!(p.read(0, 9), Ok(b"a\n".to_vec()));
}

/// `O_NONBLOCK` counts more than `VMIN`: what is there is enough.
#[test]
fn a_terminal_without_waiting_ignores_vmin() {
    let p = world();
    let mut now = settings(p, 0);
    now.local &= !(BY_LINES | SHOWS);
    now.keys[LEAST] = 3;
    set(p, 0, &now);
    let other = p.open("/dev/tty", READ | file::NEVER_WAIT).unwrap();
    assert_eq!(p.read(other, 9), Err(Errno::EAGAIN));
    p.types("a");
    assert_eq!(p.read(other, 9), Ok(b"a".to_vec()));
}
