//! Setting up the chip, and hearing its interrupts.

use keyboard::{MAX_BYTES, Problem, TRIES, set_up};

use super::*;

/// Everything that a chip can be configured to at the start.
const CONFIGURATIONS: std::ops::RangeInclusive<u8> = 0..=0xff;

#[test]
fn it_sets_up_every_chip_in_the_same_way() {
    for old in CONFIGURATIONS {
        let mut chip = Imitation::default();
        chip.machine().configuration = old;
        chip.machine().delay = 5;
        assert_eq!(set_up(&mut chip), Ok(()));
        let machine = chip.machine();
        // The keyboard is on, interrupts and is translated. The mouse is off, and does not.
        assert_eq!(machine.configuration & 0b0111_0011, 0b0110_0001, "{old:#x}");
        // The others are as before.
        assert_eq!(machine.configuration & 0b1000_1100, old & 0b1000_1100);
        assert_eq!(machine.to_keyboard, [0xf4]);
    }
}

#[test]
fn it_throws_away_what_was_there_before() {
    let root = StandIn::root();
    let mut chip = Imitation::default();
    // The firmware has left the mouse on, and a byte in the chip.
    chip.machine().configuration = 0x47;
    chip.send(&[0x1e]);
    chip.machine().coming.push_back((0x1e, true));
    assert_eq!(set_up(&mut chip), Ok(()));
    let server = start(&root, &chip);
    listen(&server, 12);
    run(&server, &chip);
    // The answer of the keyboard is no key either.
    assert_eq!(all_keys(&server, 12), []);
    chip.send(&[0x30]);
    run(&server, &chip);
    assert_eq!(all_keys(&server, 12), [u64::from('b')]);
}

/// Sets up a chip that misbehaves. Returns the problem, and how often the chip was asked.
fn fail(fault: Fault) -> (Result<(), Problem>, u64) {
    let mut chip = Imitation::default();
    chip.machine().fault = fault;
    let result = set_up(&mut chip);
    let looks = chip.machine().looks;
    (result, looks)
}

#[test]
fn it_gives_up_on_a_chip_that_misbehaves() {
    let tries = u64::from(TRIES);
    assert_eq!(fail(Fault::Missing), (Err(Problem::Missing), 1));
    let (result, looks) = fail(Fault::AlwaysBusy);
    assert_eq!(result, Err(Problem::Busy));
    // It waits once more, to turn the keyboard on again.
    assert!(looks <= 2 * tries + 10, "{looks}");
    let (result, looks) = fail(Fault::AlwaysFull);
    assert_eq!(result, Err(Problem::Full));
    assert!(looks <= tries, "{looks}");
    let (result, looks) = fail(Fault::Silent);
    assert_eq!(result, Err(Problem::Silent));
    assert!(looks <= tries + 10, "{looks}");
}

/// The chip does not say how it is configured, but the firmware has set it up.
#[test]
fn it_turns_the_keyboard_on_again_after_a_problem() {
    let mut chip = Imitation::ready();
    chip.machine().fault = Fault::AlwaysFull;
    assert_eq!(set_up(&mut chip), Err(Problem::Full));
    assert_eq!(chip.machine().configuration, 0x65);
}

#[test]
fn it_serves_without_a_working_chip() {
    for fault in [
        Fault::Missing,
        Fault::AlwaysBusy,
        Fault::AlwaysFull,
        Fault::Silent,
    ] {
        let root = StandIn::root();
        let chip = Imitation::ready();
        chip.machine().fault = fault;
        let server = start(&root, &chip);
        let looks = chip.machine().looks;
        listen(&server, 12);
        // A signal can come all the same.
        server.signal(1);
        let looks = chip.machine().looks - looks;
        assert!(looks <= MAX_BYTES as u64, "{fault:?} {looks}");
        let keys = all_keys(&server, 12);
        let expected = if fault == Fault::AlwaysFull {
            // It sends an `a` with every byte, and the server keeps 64.
            vec![u64::from('a'); 64]
        } else {
            vec![]
        };
        assert_eq!(keys, expected, "{fault:?}");
    }
}

/// Some byte may have interrupted before the interrupt was connected.
#[test]
fn it_reads_the_chip_once_at_the_start() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    chip.send(&[0x1e]);
    chip.machine().signal = false;
    let server = start(&root, &chip);
    listen(&server, 12);
    assert_eq!(all_keys(&server, 12), [u64::from('a')]);
}

#[test]
fn one_signal_can_stand_for_several_bytes() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    let notification = listen(&server, 12);
    assert_eq!(server.signals(notification), 1);
    chip.send(&[0x1e, 0x9e, 0x30, 0xb0]);
    server.signal(1);
    assert_eq!(server.signals(notification), 2);
    assert_eq!(all_keys(&server, 12), [u64::from('a'), u64::from('b')]);
}

/// The byte comes right after the server has looked for the last time, and before it
/// acknowledges the interrupt.
#[test]
fn no_byte_is_overlooked() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    listen(&server, 12);
    let late = [0x30, 0xb0, 0x2e, 0xae, 0x20, 0xa0];
    chip.machine().late.extend(late);
    chip.send(&[0x1e]);
    // Each one is served by the signal after the one before.
    assert!(run(&server, &chip) > 1);
    let keys: Vec<_> = "abcd".chars().map(u64::from).collect();
    assert_eq!(all_keys(&server, 12), keys);
    assert_eq!(chip.machine().line, Line::Ready);
}

#[test]
fn it_goes_on_after_more_bytes_than_it_reads_at_once() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    let server = start(&root, &chip);
    listen(&server, 12);
    // 40 keys, each pressed and let go.
    chip.send(&[0x1e, 0x9e].repeat(40));
    assert!(run(&server, &chip) > 1);
    assert_eq!(all_keys(&server, 12), vec![u64::from('a'); 40]);
}

#[test]
fn it_ignores_the_mouse() {
    let root = StandIn::root();
    let chip = Imitation::ready();
    // The mouse is on, although the server has turned it off.
    chip.machine().configuration = 0x45;
    let server = start(&root, &chip);
    listen(&server, 12);
    chip.machine()
        .coming
        .extend([(0x1e, false), (0x30, true), (0x2e, false)]);
    chip.machine().advance();
    run(&server, &chip);
    assert_eq!(all_keys(&server, 12), [u64::from('a'), u64::from('c')]);
}
