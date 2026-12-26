//! `power_off`, `boot_disk` and `kernel_text`: what `init` learns from the kernel.

use std::vec;

use protocol::Argument;

use super::*;

const POWER: u64 = 0x2_0034;
const KERNEL_TEXT: u64 = 0x2_0035;
const DISK: u64 = 0x2_0037;

/// Sends a request with these words. It never changes anything.
fn reply(world: &mut World, program: u64, label: u64, words: [u64; 4]) -> Result<[u64; 4], Error> {
    let before = (world.subject.notes(), world.seen());
    let answer = world.send(program, label, words);
    let after = (world.subject.notes(), world.seen());
    assert!(before == after, "it changes something");
    match Error::decode(&answer) {
        Some(error) => Err(error),
        None => {
            assert_eq!(answer, Message::success(answer.words));
            Ok(answer.words)
        }
    }
}

/// Returns the bytes at a place, after a look at the words that hold none.
fn text_at(world: &mut World, place: u64) -> Vec<u8> {
    let answer = world.send(1, KERNEL_TEXT, [place, 0, 0, 0]);
    assert_eq!(answer, Message::success(answer.words), "place {place}");
    let [length, words @ ..] = answer.words;
    let bytes: Vec<u8> = words.into_iter().flat_map(u64::to_le_bytes).collect();
    let (text, rest) = bytes.split_at(usize::try_from(length).unwrap());
    assert!(rest.iter().all(|byte| *byte == 0), "place {place}");
    text.to_vec()
}

fn world_with_text(text: &'static [u8]) -> World<'static> {
    World::on(Computer {
        kernel_text: text,
        ..COMPUTER
    })
}

/// These places of a text, and the way in which `init` reads it.
fn check_text(text: &'static [u8], places: impl Iterator<Item = usize>) {
    let mut world = world_with_text(text);
    // A look at everything after each of these many requests takes too long.
    world.is_checked = false;
    let before = (world.subject.notes(), world.seen());
    for place in places {
        let rest = text.iter().skip(place).take(24);
        let expected: Vec<u8> = rest.copied().collect();
        let place = u64::try_from(place).unwrap();
        assert_eq!(text_at(&mut world, place), expected, "place {place}");
    }
    let mut all = Vec::new();
    loop {
        let place = u64::try_from(all.len()).unwrap();
        if place == 2_048 {
            break;
        }
        let part = text_at(&mut world, place);
        if part.is_empty() {
            break;
        }
        all.extend(part);
    }
    assert!(all == text);
    let after = (world.subject.notes(), world.seen());
    assert!(before == after, "it changes something");
}

/// 2,048 different bytes in a row. That is all that the kernel can remember.
const FULL: &[u8] = &{
    let mut text = [0; 2_048];
    let mut index = 0;
    while index < text.len() {
        // Not only letters: the root program passes on whatever is there.
        text[index] = ((index + index / 251) % 251) as u8 + 1;
        index += 1;
    }
    text
};

#[test]
fn kernel_text_returns_each_part_of_the_text() {
    check_text(TEXT, (0..60).chain(960..1_060).chain([2_047, 2_048]));
    check_text(FULL, (0..60).chain(1_990..=2_048));
    check_text(b"", [0, 1, 24, 2_048].into_iter());
    for length in [1, 7, 8, 9, 16, 23, 24, 25, 47, 48, 49] {
        check_text(&FULL[..length], 0..60);
    }
}

#[test]
fn the_first_byte_is_the_lowest_of_word_2() {
    let mut world = world_with_text(b"hyle: kernel\nhyle: 1 processor\n");
    let first = reply(&mut world, 1, KERNEL_TEXT, [0; 4]);
    let word = |text: &[u8; 8]| u64::from_le_bytes(*text);
    let expected = [24, word(b"hyle: ke"), word(b"rnel\nhyl"), word(b"e: 1 pro")];
    assert_eq!(first, Ok(expected));
    // "cessor" and the end of the line.
    let second = reply(&mut world, 1, KERNEL_TEXT, [24, 0, 0, 0]);
    assert_eq!(second, Ok([7, 0x0a_726f_7373_6563, 0, 0]));
}

#[test]
fn kernel_text_has_its_errors_in_order() {
    let mut world = World::new();
    let child = world.spawn(1, &[]);
    let word_1 = Err(Error::InvalidArgument(Argument::Word1));
    for place in [2_049, 65_536, 1 << 32, u64::MAX] {
        for program in [1, child] {
            let answer = reply(&mut world, program, KERNEL_TEXT, [place, 0, 0, 0]);
            assert_eq!(answer, word_1, "{program} {place}");
        }
    }
    let unused = Err(Error::InvalidArgument(Argument::Unused));
    for words in [[2_049, 1, 0, 0], [0, 0, 1, 0], [0, 0, 0, 1]] {
        for program in [1, child] {
            assert_eq!(reply(&mut world, program, KERNEL_TEXT, words), unused);
        }
    }
    // Also if there is nothing at this place.
    for place in [0, 1_003, 2_048] {
        let answer = reply(&mut world, child, KERNEL_TEXT, [place, 0, 0, 0]);
        assert_eq!(answer, Err(Error::NotAllowed));
    }
}

#[test]
fn power_off_says_how_to_switch_off() {
    let mut world = World::new();
    let answer = reply(&mut world, 1, POWER, [0; 4]);
    assert_eq!(answer, Ok([0x7_1804, 0x5_1904, 0xf0_00b2, 0]));
    let expected = Answer::PowerOff(Some(POWER_OFF));
    assert_eq!(world.ok(1, Request::PowerOff), expected);

    // QEMU has neither a second port nor a number other than 0 for "off".
    let power_off = PowerOff {
        control_a: 0x604,
        kind_a: 0,
        control_b: 0,
        kind_b: 0,
        command: 0xb2,
        enable: 2,
    };
    let mut world = World::on(Computer {
        power_off: Some(power_off),
        ..COMPUTER
    });
    let answer = reply(&mut world, 1, POWER, [0; 4]);
    assert_eq!(answer, Ok([0x604, 0, 0x2_00b2, 0]));
}

#[test]
fn without_these_numbers_all_words_are_0() {
    let mut world = World::on(Computer {
        power_off: None,
        ..COMPUTER
    });
    assert_eq!(reply(&mut world, 1, POWER, [0; 4]), Ok([0; 4]));
    assert_eq!(world.ok(1, Request::PowerOff), Answer::PowerOff(None));
    // Others do not learn that there are none.
    let child = world.spawn(1, &[]);
    assert_eq!(world.refused(child, Request::PowerOff), Error::NotAllowed);
}

#[test]
fn boot_disk_passes_the_words_of_the_kernel_on() {
    for boot_disk in [BOOT_DISK, [0; 2], [0, 1], [u64::MAX, 0]] {
        let mut world = World::on(Computer {
            boot_disk,
            ..COMPUTER
        });
        let [first, second] = boot_disk;
        let answer = reply(&mut world, 1, DISK, [0; 4]);
        assert_eq!(answer, Ok([first, second, 0, 0]));
        let answer = world.ok(1, Request::BootDisk);
        assert_eq!(answer, Answer::BootDisk { id: boot_disk });
    }
}

#[test]
fn only_init_learns_these_things() {
    let mut world = World::new();
    let child = world.child(1);
    // No other permission helps.
    world.ok(1, allow_inspect(child));
    world.ok(1, give_device(child));
    world.ok(1, give_ports(child, 0xcf9, 1));
    world.ok(1, give_more_ports(child, 0x1804, 2));
    world.ok(1, begin(child));
    let text = Request::KernelText { place: 0 };
    for request in [Request::PowerOff, Request::BootDisk, text] {
        assert_eq!(world.refused(child, request), Error::NotAllowed);
    }
    for words in [[1, 0, 0, 0], [0, 0, 0, 1]] {
        for label in [POWER, DISK] {
            let answer = reply(&mut world, child, label, words);
            let expected = Error::InvalidArgument(Argument::Unused);
            assert_eq!(answer, Err(expected));
        }
    }
}

/// `init` asks again after a crash of the log server, long after the start.
#[test]
fn the_answers_stay_the_same() {
    let mut world = World::new();
    let first = vec![text_at(&mut world, 0), text_at(&mut world, 990)];
    for _ in 0..3 {
        let child = world.spawn(1, &[]);
        world.ok(1, stop(child));
        let again = vec![text_at(&mut world, 0), text_at(&mut world, 990)];
        assert_eq!(again, first);
        let answer = world.ok(1, Request::PowerOff);
        assert_eq!(answer, Answer::PowerOff(Some(POWER_OFF)));
        let answer = world.ok(1, Request::BootDisk);
        assert_eq!(answer, Answer::BootDisk { id: BOOT_DISK });
    }
}
