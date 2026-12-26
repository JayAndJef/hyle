//! Tests of the lower layers from the inside, with a stick on paper. `tests/` has those of the
//! whole server.
#![expect(
    clippy::cast_possible_truncation,
    reason = "no number in the tests is that large"
)]

use alloc::vec;
use alloc::vec::Vec;

use proptest::prelude::*;

use crate::borders::Borders;
use crate::command::{Command, Span};
use crate::disk::{Disk, Failed};
use crate::line::{Done, Line, Lost, Order};
use crate::paper::{Misstep, Stick, Wrong};
use crate::sectors::Volume;
use crate::transport::{Broken, Data, Status, Transport};
use crate::trouble::Trouble;

/// Where the byte with the marks is.
const MARK: usize = 0x25;

/// The way to a stick on paper, which takes a millisecond for each order.
struct Wire {
    stick: Stick,
    now: u64,
    messages: usize,
}

impl Wire {
    /// Sectors of so many bytes, with other bytes in each. All but the first and the last ten can
    /// be written.
    fn new(sectors: usize, sector: usize) -> Self {
        let bytes: Vec<u8> = (0..sectors * sector).map(|i| (i / 7 % 251) as u8).collect();
        Self {
            stick: Stick::new(bytes, sector, 10..sectors as u64 - 10),
            now: 0,
            messages: 0,
        }
    }
}

impl Line for Wire {
    fn order(&mut self, order: Order<'_>) -> Result<Done, Lost> {
        self.now += 1;
        self.stick.order(order).ok_or(Lost::Gone)
    }

    fn pause(&mut self, milliseconds: u32) -> Result<(), Lost> {
        self.now += u64::from(milliseconds);
        Ok(())
    }

    fn take_messages(&mut self) -> Result<(), Lost> {
        self.messages += 1;
        Ok(())
    }

    fn now(&mut self) -> u64 {
        self.now
    }
}

#[test]
fn a_transport_has_three_parts() {
    let missteps = [
        (0, Misstep::Refuses, Err(Trouble::Stalls)),
        (0, Misstep::Short(30), Err(Trouble::LostStep)),
        (0, Misstep::Line, Err(Trouble::Line)),
        (1, Misstep::TooLong, Err(Trouble::NoAnswer)),
        // The status comes all the same. The stick has a reason for it.
        (1, Misstep::Refuses, Ok(Status::Failed)),
        (1, Misstep::Short(100), Ok(passed(100, 412))),
        (1, Misstep::ShortSecretly(100), Ok(passed(100, 0))),
        (2, Misstep::Refuses, Ok(passed(512, 0))),
        (2, Misstep::Status(Wrong::Missing(7)), Ok(passed(512, 7))),
        (2, Misstep::Status(Wrong::Code(1)), Ok(Status::Failed)),
        (2, Misstep::Status(Wrong::Code(2)), Err(Trouble::LostStep)),
        (2, Misstep::Status(Wrong::Code(3)), Err(Trouble::LostStep)),
        (2, Misstep::Status(Wrong::Code(255)), Err(Trouble::LostStep)),
        (2, Misstep::Status(Wrong::Number), Err(Trouble::WrongStatus)),
        (
            2,
            Misstep::Status(Wrong::Signature),
            Err(Trouble::WrongStatus),
        ),
        (
            2,
            Misstep::Status(Wrong::Length(0)),
            Err(Trouble::WrongStatus),
        ),
        (
            2,
            Misstep::Status(Wrong::Length(12)),
            Err(Trouble::WrongStatus),
        ),
    ];
    let read = Command::read(Span { first: 3, count: 1 }, 512).unwrap();
    for (order, misstep, expected) in missteps {
        let mut wire = Wire::new(30, 512);
        wire.stick.reasons.clear();
        wire.stick.missteps.insert(order, misstep);
        let mut room = [0; 512];
        let mut transport = Transport::default();
        let result = transport.carry_out(&mut wire, &read, &mut Data::In(&mut room));
        assert_eq!(result, expected.map_err(Broken::OutOfStep), "{misstep:?}");
    }
}

const fn passed(moved: usize, missing: u32) -> Status {
    Status::Passed { moved, missing }
}

#[test]
fn data_of_another_size_never_reaches_the_stick() {
    let mut wire = Wire::new(30, 512);
    let read = Command::read(Span { first: 3, count: 1 }, 512).unwrap();
    let mut transport = Transport::default();
    let mut room = [0; 100];
    for mut data in [Data::In(&mut room), Data::Out(&[0; 512]), Data::None] {
        let result = transport.carry_out(&mut wire, &read, &mut data);
        assert_eq!(result, Err(Broken::OutOfStep(Trouble::LostStep)));
        wire.order(Order::Reset).unwrap();
    }
}

#[test]
fn a_disk_writes_only_inside_of_the_borders() {
    let mut disk = Disk::begin(Wire::new(100, 512)).unwrap();
    let borders = Borders::of(10, 80, 512);
    let mut write = |first, count: u32| {
        let bytes = vec![9; count as usize * 512];
        disk.write(&borders, Span { first, count }, &bytes)
    };
    assert_eq!(write(10, 80), Ok(()));
    assert_eq!(write(89, 1), Ok(()));
    for (first, count) in [
        (9, 1),
        (9, 2),
        (90, 1),
        (89, 2),
        (10, 81),
        (10, 0),
        (u64::MAX, 1),
    ] {
        assert_eq!(write(first, count), Err(Failed::Command));
    }
    assert_eq!(disk.line().stick.count(0x2a), 2);
}

/// The bytes of a file system on 80 sectors, from sector 10 on.
///
/// The byte with the marks is where FAT16 has it, and is even at the start.
fn volume(sector: usize, sectors: usize) -> Volume<Wire> {
    let disk = Disk::begin(Wire::new(sectors + 20, sector)).unwrap();
    let borders = Borders::of(10, sectors as u64, sector as u32);
    let mut volume = Volume::new(disk, borders, MARK as u64).unwrap();
    volume.begin().unwrap();
    volume
}

#[test]
fn reading_in_a_row_needs_few_commands() {
    let mut volume = volume(512, 1_024);
    let mut byte = [0; 32];
    for place in (0..volume.size()).step_by(32) {
        assert_eq!(volume.read(place, &mut byte), Ok(32));
    }
    assert_eq!(volume.read(volume.size() - 5, &mut byte), Ok(5));
    assert_eq!(volume.read(volume.size(), &mut byte), Ok(0));
    assert_eq!(volume.read(u64::MAX, &mut byte), Ok(0));
    let stick = &volume.line().stick;
    // 4 KiB first, then 64 KiB each time.
    assert_eq!(stick.count(0x28), 9);
    // Each command has taken messages already.
    assert_eq!(volume.line().messages, 0);
    for sector in 0..600 {
        volume.read((sector % 2) * 512, &mut byte).unwrap();
    }
    assert_eq!(volume.line().messages, 2);
    for _ in 0..20_000 {
        volume.read(0, &mut byte).unwrap();
    }
    assert_eq!(volume.line().messages, 3);
}

#[test]
fn a_failure_stays() {
    let mut volume = volume(512, 100);
    let mut old = [0; 10];
    // So the first sector is in RAM too, and gets the new bytes there.
    volume.read(0, &mut old).unwrap();
    volume.write(0, &[1; 512]).unwrap();
    volume.line().stick.bad.insert(50 + 10);
    let mut room = [0; 10];
    assert_eq!(volume.read(50 * 512, &mut room), Err(Failed::Command));
    // The waiting write is lost with it.
    assert_eq!(volume.read(0, &mut room), Err(Failed::Command));
    assert_eq!(volume.write(0, &room), Err(Failed::Command));
    assert_eq!(volume.store(), Err(Failed::Command));
    // Only the mark was written before.
    assert_eq!(volume.line().stick.count(0x2a), 1);
    assert_eq!(volume.line().stick.unstored, 0);
    volume.forget_failure();
    assert_eq!(volume.read(0, &mut room), Ok(10));
    assert_eq!(room, old);
}

#[test]
fn nothing_can_be_written_behind_the_end() {
    let mut volume = volume(1_024, 100);
    for (place, count) in [(102_400, 1), (102_399, 2), (u64::MAX, 1), (u64::MAX - 1, 9)] {
        assert_eq!(volume.write(place, &vec![0; count]), Err(Failed::Command));
        volume.forget_failure();
    }
    assert_eq!(volume.write(102_399, &[5]), Ok(()));
    assert_eq!(volume.store(), Ok(()));
}

#[test]
fn the_mark_is_stored_before_everything_else() {
    let mut volume = volume(512, 100);
    let old = volume.line().stick.bytes[10 * 512 + MARK];
    assert_eq!(old & 1, 0);
    let mark = |volume: &mut Volume<Wire>| volume.line().stick.bytes[10 * 512 + MARK];
    // The library cannot write it.
    volume.write(MARK as u64, &[old | 1]).unwrap();
    volume.store().unwrap();
    assert_eq!(mark(&mut volume), old);

    volume.write(90 * 512, &[1; 512]).unwrap();
    // The change still waits, and the mark does not.
    assert_eq!(
        (mark(&mut volume), volume.line().stick.unstored),
        (old | 1, 0)
    );
    assert_eq!(volume.line().stick.count(0x2a), 1);
    volume.write(MARK as u64, &[old]).unwrap();
    volume.store().unwrap();
    assert_eq!(mark(&mut volume), old | 1);

    volume.mark_as_clean().unwrap();
    assert_eq!((mark(&mut volume), volume.line().stick.unstored), (old, 0));
    // The next change begins with the mark again.
    volume.write(0, &[1; 5]).unwrap();
    assert_eq!(mark(&mut volume), old | 1);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 200, failure_persistence: None, ..ProptestConfig::default()
    })]

    /// What is read is always what was written last, and the stick gets it in this order.
    #[test]
    fn the_cache_is_never_wrong(
        sector in prop::sample::select(vec![512_usize, 1_024, 2_048, 4_096]),
        accesses in prop::collection::vec(
            (any::<bool>(), 0..700_000_usize, prop_oneof![1..40_usize, 1..9_000_usize], any::<u8>()),
            1..80,
        ),
        aligned in any::<bool>(),
    ) {
        // More than fits into the cache.
        let mut volume = volume(sector, 700_000 / sector);
        let size = volume.size() as usize;
        let start = 10 * sector;
        let mut model = volume.line().stick.bytes[start..start + size].to_vec();
        for (is_write, place, count, byte) in accesses {
            let place = place.min(size - 1);
            let place = if aligned { place / 512 * 512 } else { place };
            let end = size.min(place + count);
            if is_write && (place, end) == (MARK, MARK + 1) {
                // The library cannot change this one.
                prop_assert_eq!(volume.write(place as u64, &[byte]), Ok(()));
            } else if is_write {
                if volume.line().stick.count(0x2a) == 0 {
                    model[MARK] |= 1;
                }
                model[place..end].fill(byte);
                prop_assert_eq!(volume.write(place as u64, &model[place..end]), Ok(()));
            } else {
                let mut room = vec![0; count];
                prop_assert_eq!(volume.read(place as u64, &mut room), Ok(end - place));
                prop_assert!(room[..end - place] == model[place..end]);
            }
        }
        prop_assert_eq!(volume.store(), Ok(()));
        prop_assert_eq!(volume.line().stick.unstored, 0);
        prop_assert!(volume.line().stick.bytes[start..start + size] == model);
    }
}
